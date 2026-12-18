//! Make text safe to store: redact likely secrets and cap length.
//!
//! The trace hook runs this on every string in every event, so it is linear
//! in the size of its input and the input is capped before scanning.

/// Characters kept per string field. Tool output can be huge; the trace only
/// needs enough to show what happened.
pub const STRING_LIMIT: usize = 4_000;

/// Redact secrets, then cut to `STRING_LIMIT` characters. The input is cut to
/// twice the limit first, so redaction time is bounded however big it is.
pub fn clean(text: &str) -> String {
    let head: String = text.chars().take(STRING_LIMIT * 2).collect();
    let total = text.chars().count();
    let redacted = redact(&head);
    let kept: String = redacted.chars().take(STRING_LIMIT).collect();
    let dropped = total.saturating_sub(kept.chars().count());
    if dropped == 0 {
        kept
    } else {
        format!("{kept}…[truncated {dropped} chars]")
    }
}

/// Replaces likely secrets with `[redacted:<kind>]`. Runs in linear time.
///
/// Catches private-key blocks, credentials in URLs, `name = value` and
/// `--flag value` pairs whose name means "secret", `Bearer` credentials,
/// tokens with well-known shapes, and long random-looking strings. It is a
/// safety net, not a guarantee; traces also stay on the user's machine.
pub fn redact(text: &str) -> String {
    let text = redact_private_keys(text);
    let text = redact_url_credentials(&text);
    redact_words(&text)
}

fn redact_private_keys(text: &str) -> String {
    const BEGIN: &str = "-----BEGIN ";
    const END: &str = "-----END ";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(BEGIN) {
        let header = &rest[start + BEGIN.len()..];
        let header_len = header.find("-----").unwrap_or(header.len());
        if !header[..header_len].contains("PRIVATE KEY") {
            let skip = start + BEGIN.len();
            out.push_str(&rest[..skip]);
            rest = &rest[skip..];
            continue;
        }
        out.push_str(&rest[..start]);
        out.push_str("[redacted:private-key]");
        let after_header = start + BEGIN.len() + header_len;
        rest = match rest[after_header..].find(END) {
            Some(end) => {
                let tail = &rest[after_header + end + END.len()..];
                match tail.find("-----") {
                    Some(close) => &tail[close + 5..],
                    None => "",
                }
            }
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// `scheme://user:password@host` → `scheme://user:[redacted:url]@host`.
fn redact_url_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let authority_start = i + 3;
        out.push_str(&rest[..authority_start]);
        let after = &rest[authority_start..];
        let authority_len = after
            .find(|c: char| c == '/' || c.is_whitespace() || matches!(c, '"' | '\'' | '`'))
            .unwrap_or(after.len());
        let authority = &after[..authority_len];
        match authority
            .rfind('@')
            .and_then(|at| authority[..at].find(':').map(|colon| (colon, at)))
        {
            Some((colon, at)) if at > colon + 1 => {
                out.push_str(&authority[..=colon]);
                out.push_str("[redacted:url]");
                out.push_str(&authority[at..]);
            }
            _ => out.push_str(authority),
        }
        rest = &after[authority_len..];
    }
    out.push_str(rest);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Word,
    Quoted,
    Space,
    Punct,
}

struct Token<'a> {
    kind: Kind,
    text: &'a str,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '+' | '.' | '/' | '@' | '%' | '~' | '$')
}

/// Splits text into words, quoted strings (to the closing quote or the end of
/// the line), whitespace and punctuation. A quote only opens a string when it
/// isn't inside a word, so apostrophes ("it's") stay part of prose.
fn tokenize(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut chars = text.char_indices().peekable();
    let mut prev: Option<char> = None;
    while let Some((start, c)) = chars.next() {
        let mut end = start + c.len_utf8();
        let kind = if c.is_whitespace() {
            while let Some(&(i, next)) = chars.peek() {
                if !next.is_whitespace() {
                    break;
                }
                end = i + next.len_utf8();
                chars.next();
            }
            Kind::Space
        } else if matches!(c, '"' | '\'') && !prev.is_some_and(is_word_char) {
            let mut escaped = false;
            for (i, next) in chars.by_ref() {
                end = i + next.len_utf8();
                if next == '\n' || (next == c && !escaped) {
                    break;
                }
                escaped = next == '\\' && !escaped;
            }
            Kind::Quoted
        } else if is_word_char(c) {
            while let Some(&(i, next)) = chars.peek() {
                if !is_word_char(next) {
                    break;
                }
                end = i + next.len_utf8();
                chars.next();
            }
            Kind::Word
        } else {
            Kind::Punct
        };
        let text = &text[start..end];
        prev = text.chars().last();
        tokens.push(Token { kind, text });
    }
    tokens
}

/// Index of the next token after `i` that isn't whitespace.
fn next_solid(tokens: &[Token<'_>], i: usize) -> Option<usize> {
    (i + 1..tokens.len()).find(|&j| tokens[j].kind != Kind::Space)
}

fn unquote(text: &str) -> &str {
    let text = text.strip_prefix(['"', '\'']).unwrap_or(text);
    text.strip_suffix(['"', '\'']).unwrap_or(text)
}

fn redact_words(text: &str) -> String {
    let tokens = tokenize(text);
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        if let Some((value_start, value_end)) = secret_value(&tokens, i) {
            for t in &tokens[i..value_start] {
                out.push_str(t.text);
            }
            out.push_str("[redacted:assignment]");
            i = value_end + 1;
            continue;
        }
        match token.kind {
            Kind::Word => match word_secret(token.text, previous_word(&tokens, i)) {
                Some(kind) => out.push_str(&format!("[redacted:{kind}]")),
                None => out.push_str(token.text),
            },
            // Quoted text that isn't a value of a secret name still gets the
            // token-shape checks on its words.
            Kind::Quoted if token.text.len() > 2 => {
                let (open, inner) = token.text.split_at(1);
                let (inner, close) = match inner.strip_suffix(open) {
                    Some(inner) => (inner, open),
                    None => (inner, ""),
                };
                out.push_str(open);
                out.push_str(&redact_words(inner));
                out.push_str(close);
            }
            _ => out.push_str(token.text),
        }
        i += 1;
    }
    out
}

fn previous_word<'a>(tokens: &[Token<'a>], i: usize) -> Option<&'a str> {
    tokens[..i]
        .iter()
        .rev()
        .find(|t| t.kind != Kind::Space)
        .filter(|t| t.kind == Kind::Word)
        .map(|t| t.text)
}

/// If token `i` names a secret and is followed by its value — `name=value`,
/// `"name": "value"`, `--name value`, `Name: Bearer value` — the token range of
/// the value to redact.
///
/// Shell and env syntax (`NAME=value` with nothing around the `=`, and
/// `--flag value`) is unambiguous, so the whole value goes, whatever it looks
/// like. After `:` or a spaced `=`, the value must look like a credential, so
/// prose and code such as `token: string` survive.
fn secret_value(tokens: &[Token<'_>], i: usize) -> Option<(usize, usize)> {
    let token = &tokens[i];
    let name = match token.kind {
        Kind::Word => token.text,
        Kind::Quoted => unquote(token.text),
        _ => return None,
    };
    let flag = name.strip_prefix("--").or_else(|| name.strip_prefix('-'));
    if token.kind == Kind::Word {
        let spaced = tokens.get(i + 1).is_some_and(|t| t.kind == Kind::Space);
        if matches!(name, "-u" | "--user") && spaced {
            return user_password(tokens, next_solid(tokens, i)?);
        }
        // `-uadmin:pw` and `--user=admin:pw`.
        if name.starts_with("-u") || name == "--user" {
            return user_password(tokens, i);
        }
    }
    if !is_secret_name(flag.unwrap_or(name)) {
        return None;
    }

    let mut j = next_solid(tokens, i)?;
    let strict = match tokens[j].text {
        // `password == expected` is a comparison, not a value.
        "=" if tokens.get(j + 1).is_some_and(|t| t.text == "=") => return None,
        "=" => {
            let tight = j == i + 1 && tokens.get(j + 1).is_some_and(|t| t.kind != Kind::Space);
            j = next_solid(tokens, j)?;
            tight || flag.is_some()
        }
        ":" => {
            j = next_solid(tokens, j)?;
            false
        }
        // `--password value`: a flag's value follows after whitespace.
        _ if flag.is_some() && i + 1 < j => true,
        _ => return None,
    };
    if strict {
        return whole_value(tokens, j);
    }
    let value = &tokens[j];
    let mut end = j;
    match value.kind {
        Kind::Quoted if unquote(value.text).len() >= 4 => {}
        Kind::Word if is_scheme(value.text) => {
            end = next_solid(tokens, j).filter(|&k| tokens[k].kind == Kind::Word)?;
            if tokens[end].text.starts_with('$') {
                return None;
            }
        }
        Kind::Word if looks_like_credential(value.text) => {}
        _ => return None,
    }
    if value.text.starts_with('$') || unquote(value.text).starts_with('$') {
        return None;
    }
    // Base64 padding (`dXNl==`) splits off as `=` tokens; it belongs to the value.
    while tokens.get(end + 1).is_some_and(|t| t.text == "=") {
        end += 1;
    }
    Some((j, end))
}

/// Token `j` to the next whitespace or `,` `)` `;` (or just `j` if it's
/// quoted), unless the value is a `$VARIABLE` reference. Stopping at those
/// keeps code like `connect(password=pw, host=h)` readable.
fn whole_value(tokens: &[Token<'_>], j: usize) -> Option<(usize, usize)> {
    let value = &tokens[j];
    if unquote(value.text).starts_with('$') || (value.kind == Kind::Quoted && value.text.len() <= 2)
    {
        return None;
    }
    let mut end = j;
    if value.kind != Kind::Quoted {
        while tokens.get(end + 1).is_some_and(|t| {
            !matches!(t.kind, Kind::Space | Kind::Quoted) && !matches!(t.text, "," | ")" | ";")
        }) {
            end += 1;
        }
    }
    Some((j, end))
}

/// `curl -u user:password`: the part after the colon. `user` is the token
/// holding the user name (`admin`, `"admin:pw"`, `-uadmin`, or `--user` before
/// `=admin`).
fn user_password(tokens: &[Token<'_>], user: usize) -> Option<(usize, usize)> {
    let mut user = user;
    if tokens[user].kind == Kind::Quoted {
        // `"admin:pw"` is one token; redact it whole if it has a colon.
        let inner = unquote(tokens[user].text);
        return (inner.contains(':') && !inner.contains('$')).then_some((user, user));
    }
    if tokens[user].text == "--user" {
        if tokens.get(user + 1)?.text != "=" {
            return None;
        }
        user += 2;
    }
    let colon = user + 1;
    if tokens.get(user)?.kind != Kind::Word || tokens.get(colon)?.text != ":" {
        return None;
    }
    let password = colon + 1;
    if tokens.get(password)?.kind == Kind::Space {
        return None;
    }
    whole_value(tokens, password)
}

fn is_scheme(word: &str) -> bool {
    ["bearer", "basic", "token", "digest"]
        .iter()
        .any(|s| word.eq_ignore_ascii_case(s))
}

/// An unquoted value that could be a secret, as opposed to a type name or an
/// English word (`token: string`, `secret: rotation`).
fn looks_like_credential(word: &str) -> bool {
    word.len() >= 6
        && !word.starts_with('$')
        && word
            .chars()
            .any(|c| c.is_ascii_digit() || !c.is_ascii_alphabetic())
}

/// Name segments that mark a value as secret on their own.
const SECRET_SEGMENTS: &[&str] = &[
    "PASSWORD",
    "PASSWD",
    "PWD",
    "PASSPHRASE",
    "SECRET",
    "TOKEN",
    "CREDENTIAL",
    "CREDENTIALS",
    "AUTHORIZATION",
    "AUTH",
    "APIKEY",
    "COOKIE",
];

/// Adjacent segment pairs that mark a value as secret.
const SECRET_PAIRS: &[(&str, &str)] = &[
    ("API", "KEY"),
    ("ACCESS", "KEY"),
    ("PRIVATE", "KEY"),
    ("SIGNING", "KEY"),
];

/// True when a name like `api_key`, `X-Api-Key`, `accessToken` or
/// `DB_PASSWORD` means its value is secret. Matching whole segments keeps
/// `max_tokens`, `tokenizer` and `Author` out.
pub fn is_secret_name(name: &str) -> bool {
    let segments = name_segments(name);
    segments
        .iter()
        .any(|s| SECRET_SEGMENTS.contains(&s.as_str()))
        || segments
            .windows(2)
            .any(|w| SECRET_PAIRS.contains(&(w[0].as_str(), w[1].as_str())))
}

/// `accessToken` → `[ACCESS, TOKEN]`, `x-api-key` → `[X, API, KEY]`.
fn name_segments(name: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            if !current.is_empty() {
                segments.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower && !current.is_empty() {
            segments.push(std::mem::take(&mut current));
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        current.push(c.to_ascii_uppercase());
    }
    if !current.is_empty() {
        segments.push(current);
    }
    segments
}

/// A word that is a secret by its shape alone.
fn word_secret(word: &str, previous: Option<&str>) -> Option<&'static str> {
    let word = word.trim_end_matches(['.', ',']);
    if token_shape(word) {
        return Some("token");
    }
    if previous.is_some_and(|p| p.eq_ignore_ascii_case("bearer"))
        && word.len() >= 16
        && !word.starts_with('$')
    {
        return Some("bearer");
    }
    if high_entropy(word) {
        return Some("high-entropy");
    }
    None
}

/// Prefix, minimum length after the prefix, and allowed characters.
const TOKEN_SHAPES: &[(&str, usize, &str)] = &[
    ("sk-ant-", 20, "-_"),
    ("sk-proj-", 20, "-_"),
    ("sk-", 32, "-_"),
    ("sk_live_", 16, ""),
    ("sk_test_", 16, ""),
    ("rk_live_", 16, ""),
    ("ghp_", 30, ""),
    ("gho_", 30, ""),
    ("ghu_", 30, ""),
    ("ghs_", 30, ""),
    ("ghr_", 30, ""),
    ("github_pat_", 30, "_"),
    ("glpat-", 20, "-_"),
    ("xoxb-", 10, "-"),
    ("xoxp-", 10, "-"),
    ("xoxa-", 10, "-"),
    ("xoxe-", 10, "-."),
    ("xoxr-", 10, "-"),
    ("AIza", 30, "-_"),
    ("npm_", 36, ""),
    ("pypi-", 50, "-_"),
];

fn token_shape(word: &str) -> bool {
    // AWS access key IDs: exactly AKIA/ASIA + 16 uppercase letters or digits.
    if word.len() == 20
        && (word.starts_with("AKIA") || word.starts_with("ASIA"))
        && word[4..]
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return true;
    }
    TOKEN_SHAPES.iter().any(|(prefix, min, extra)| {
        word.strip_prefix(prefix).is_some_and(|rest| {
            rest.len() >= *min
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
        })
    })
}

/// Long random-looking strings are probably keys. Hex can't reach 4.5 bits per
/// character, so git SHAs and UUIDs stay; paths and URLs are skipped; requiring
/// digits keeps long camelCase identifiers out.
const ENTROPY_MIN_LEN: usize = 32;
const ENTROPY_MIN_BITS: f64 = 4.5;

/// Anthropic object IDs are random by design but not secret.
const ID_PREFIXES: &[&str] = &["toolu_", "srvtoolu_", "msg_", "req_"];

fn high_entropy(word: &str) -> bool {
    word.len() >= ENTROPY_MIN_LEN
        && !word.starts_with(['/', '~', '.', '$'])
        && !ID_PREFIXES.iter().any(|p| word.starts_with(p))
        && !word.contains("://")
        && word.chars().filter(char::is_ascii_digit).count() >= 2
        && word.chars().filter(char::is_ascii_alphabetic).count() >= 8
        && entropy_bits(word) >= ENTROPY_MIN_BITS
}

/// Shannon entropy in bits per character.
fn entropy_bits(word: &str) -> f64 {
    let mut counts = [0u32; 128];
    let mut total = 0u32;
    for b in word.bytes().filter(u8::is_ascii) {
        counts[b as usize] += 1;
        total += 1;
    }
    if total == 0 {
        return 0.0;
    }
    let total = f64::from(total);
    counts
        .iter()
        .filter(|&&n| n > 0)
        .map(|&n| {
            let p = f64::from(n) / total;
            -p * p.log2()
        })
        .sum()
}
