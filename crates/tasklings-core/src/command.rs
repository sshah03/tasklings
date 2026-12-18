//! Shell commands, as far as Tasklings needs to understand them.
//!
//! One pattern grammar, read from spec text (`git push*`) and from Claude
//! Code Bash rules (`Bash(git push:*)`), shared by `compile` (what may be
//! pre-approved) and `guard` (what a run may do).
//!
//! And a tokenizer for the subset of shell that bash and zsh agree on. It is
//! not a shell: anything outside the subset makes the result opaque, and the
//! guard asks. Inside the subset it finds every simple command, including
//! those in `( )`, `{ }`, `$( )`, `<( )`, `bash -c '…'`, `eval '…'`,
//! `find -exec` and function bodies (`f() { … }`, called or not).

use std::collections::BTreeMap;
use std::fmt;

/// Commands that run the command after their own options, with the options
/// that take a value. `unwrap` peels them off; approving one approves
/// anything.
const WRAPPERS: &[(&str, &[&str])] = &[
    (
        "sudo",
        &["-u", "-g", "-C", "-D", "-h", "-p", "-r", "-t", "-U", "-T"],
    ),
    ("env", &["-u", "-C", "-P"]),
    ("nice", &["-n"]),
    ("timeout", &["-s", "-k", "--signal", "--kill-after"]),
    ("gtimeout", &["-s", "-k", "--signal", "--kill-after"]),
    ("xargs", &["-I", "-n", "-P", "-L", "-d", "-E", "-s", "-a"]),
    ("exec", &["-a"]),
    ("npx", &["-p", "--package"]),
    ("pnpx", &["-p", "--package"]),
    ("caffeinate", &["-t", "-w"]),
    ("stdbuf", &["-i", "-o", "-e"]),
    ("nohup", &[]),
    ("time", &[]),
    ("command", &[]),
    ("builtin", &[]),
    ("noglob", &[]),
    ("nocorrect", &[]),
];

/// Shells: `-c` runs its argument, and with no script they read commands
/// from their input.
const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh", "fish", "su"];

/// True for a program that runs some other command it is given: a wrapper,
/// a shell or `eval`.
pub fn runs_another_command(program: &str) -> bool {
    WRAPPERS.iter().any(|(name, _)| *name == program)
        || SHELLS.contains(&program)
        || program == "eval"
}

/// Why a command is outside the subset the tokenizer understands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported(pub String);

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn unsupported(why: impl Into<String>) -> Unsupported {
    Unsupported(why.into())
}

/// How deep `$( )`, `( )`, `bash -c` and the like may nest before the
/// tokenizer gives up and calls the command opaque. Real commands nest two or
/// three deep (`git commit -m "$(cat <<'EOF' … EOF)"` is two).
const MAX_DEPTH: usize = 8;

// ---------------------------------------------------------------- patterns

/// A command pattern: the words a command starts with, and whether more may
/// follow (a trailing `*`). With `open`, the last word also matches as a
/// prefix, so `git push*` covers `git push-all` too: a gate errs wide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    pub words: Vec<String>,
    pub open: bool,
}

impl Pattern {
    /// Reads a spec pattern. `None` for an empty one or a `*` before the end,
    /// which `spec::validate` already rejects.
    pub fn from_spec(text: &str) -> Option<Pattern> {
        let text = text.trim();
        let open = text.ends_with('*');
        let words: Vec<String> = text
            .trim_end_matches('*')
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        if words.is_empty() || words.iter().any(|w| w.contains('*')) {
            return None;
        }
        Some(Pattern { words, open })
    }

    /// The words joined by single spaces, without the `*`.
    pub fn text(&self) -> String {
        self.words.join(" ")
    }

    /// True when some command could match both this approved pattern and the
    /// gated one: either is a prefix of the other (`git pu` and `git push`,
    /// `rm -rfv` and `rm -rf`), or the approval names the same program
    /// followed by a flag (`git -C` can reach `git push`).
    pub fn overlaps(&self, gated: &Pattern) -> bool {
        let (approved, gated_text) = (self.text(), gated.text());
        if approved.starts_with(&gated_text) || gated_text.starts_with(&approved) {
            return true;
        }
        self.words[0] == gated.words[0] && self.words.get(1).is_some_and(|w| w.starts_with('-'))
    }

    /// Whether a simple command (after `unwrap`) is one this pattern names.
    /// Positional words must match in order, past the command's options; an
    /// option whose arity isn't known is read both ways (`--filter web add`
    /// and `-r test`). The pattern's flags must each appear somewhere
    /// (`rm -rf*` covers `rm -fr x` and `rm -r -f x`). An expansion where a
    /// word matters gives `Maybe`.
    pub fn matches(&self, command: &[Word]) -> Match {
        let found = self.matches_words(command);
        // `"$@"`, `$*` (and arrays' `[@]`) are any number of words: past
        // the program, a pattern that needs more words than are written
        // may still be what runs.
        if found == Match::No
            && let Some((program, args)) = command.split_first()
            && let Some(name) = program_name(program)
            && word_matches(&self.words[0], name, self.open && self.words.len() == 1)
            && args.iter().any(is_variadic)
        {
            return Match::Maybe;
        }
        found
    }

    fn matches_words(&self, command: &[Word]) -> Match {
        let Some((program, args)) = command.split_first() else {
            return Match::No;
        };
        let last = self.words.len() - 1;
        let Some(name) = program_name(program) else {
            return Match::Maybe;
        };
        if !word_matches(&self.words[0], name, self.open && last == 0) {
            return Match::No;
        }

        // Where in `args` the next positional word may stand, and how sure
        // the match is so far along that reading.
        let mut at: BTreeMap<usize, Match> = BTreeMap::from([(0, Match::Yes)]);
        for (index, want) in self.words.iter().enumerate().skip(1) {
            if want.starts_with('-') {
                continue;
            }
            let mut next = BTreeMap::new();
            for (position, sure) in positionals(name, args, &at) {
                let found = match &args[position] {
                    Word::Unknown(_) => Match::Maybe,
                    Word::Lit(got) if word_matches(want, got, self.open && index == last) => sure,
                    Word::Lit(_) => continue,
                };
                let entry = next.entry(position + 1).or_insert(Match::No);
                *entry = (*entry).max(found.min(sure));
            }
            if next.is_empty() {
                return Match::No;
            }
            at = next;
        }
        let mut verdict = at.values().copied().max().unwrap_or(Match::No);

        // The pattern's flags, anywhere before `--`. A short cluster counts
        // letter by letter: `-rf` is given by `-fr` and by `-r -f`.
        let given: Vec<&Word> = args
            .iter()
            .take_while(|w| !matches!(w, Word::Lit(s) if s == "--"))
            .collect();
        let shorts: String = given
            .iter()
            .filter_map(|w| match w {
                Word::Lit(s) if s.starts_with('-') && !s.starts_with("--") => Some(&s[1..]),
                _ => None,
            })
            .collect();
        let expansions = given.iter().any(|w| matches!(w, Word::Unknown(_)));
        for (index, want) in self.words.iter().enumerate().skip(1) {
            let prefix = self.open && index == last;
            let found = if let Some(long) = want.strip_prefix("--") {
                given.iter().any(|w| match w {
                    Word::Lit(got) => {
                        word_matches(want, got, prefix)
                            || got
                                .strip_prefix("--")
                                .and_then(|g| g.strip_prefix(long))
                                .is_some_and(|r| r.starts_with('='))
                    }
                    Word::Unknown(_) => false,
                })
            } else if let Some(letters) = want.strip_prefix('-') {
                letters.chars().all(|letter| shorts.contains(letter))
            } else {
                continue;
            };
            if !found {
                if !expansions {
                    return Match::No;
                }
                verdict = verdict.min(Match::Maybe);
            }
        }
        verdict
    }
}

/// From each position in `from`, skips options to where a positional word
/// may stand. An option of unknown arity may or may not take the next word;
/// an expansion may be an option or the word itself.
fn positionals(
    program: &str,
    args: &[Word],
    from: &BTreeMap<usize, Match>,
) -> BTreeMap<usize, Match> {
    let mut found = BTreeMap::new();
    let mut todo: Vec<(usize, Match)> = from.iter().map(|(p, m)| (*p, *m)).collect();
    let mut seen = std::collections::BTreeSet::new();
    while let Some((p, sure)) = todo.pop() {
        if !seen.insert((p, sure)) || p >= args.len() {
            continue;
        }
        match &args[p] {
            Word::Lit(w) if w == "--" => todo.push((p + 1, sure)),
            Word::Lit(w) if w.starts_with('-') && w.len() > 1 => match arity(program, w) {
                Some(true) => todo.push((p + 2, sure)),
                Some(false) => todo.push((p + 1, sure)),
                None => {
                    todo.push((p + 1, sure));
                    todo.push((p + 2, sure));
                }
            },
            Word::Lit(_) => {
                let entry = found.entry(p).or_insert(Match::No);
                *entry = (*entry).max(sure);
            }
            Word::Unknown(_) => {
                let entry = found.entry(p).or_insert(Match::No);
                *entry = (*entry).max(sure);
                todo.push((p + 1, Match::Maybe));
            }
        }
    }
    found
}

/// The name a command word runs, without its directory: `/usr/bin/git`
/// → `git`, and `~/.cargo/bin/cargo` or `"$VENV/bin/python"` too, when
/// only the directory is an expansion. `None` when the name itself is.
pub fn program_name(word: &Word) -> Option<&str> {
    let name = match word {
        Word::Lit(text) => return Some(text.rsplit('/').next().unwrap_or(text)),
        Word::Unknown(raw) => raw
            .rsplit('/')
            .next()
            .unwrap_or(raw)
            .trim_end_matches(['"', '\'']),
    };
    let plain = !name.is_empty()
        && !name.contains(['$', '`', '"', '\'', '*', '?', '[', '{', '~', '\\', '('])
        && raw_has_slash(word);
    plain.then_some(name)
}

fn raw_has_slash(word: &Word) -> bool {
    matches!(word, Word::Unknown(raw) if raw.contains('/'))
}

/// Ordered: `No < Maybe < Yes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Match {
    No,
    /// An expansion or an unknown option stands where it matters.
    Maybe,
    Yes,
}

/// An expansion that stands for any number of words.
fn is_variadic(word: &Word) -> bool {
    let Word::Unknown(raw) = word else {
        return false;
    };
    let bare = raw.trim_matches('"');
    ["$@", "$*", "${@}", "${*}"].contains(&bare) || bare.contains("[@]") || bare.contains("[*]")
}

/// The words before a function definition's `()` or body: a plain name,
/// optionally after `function`.
fn is_function_name(words: &[Word]) -> bool {
    let plain = |w: &Word| {
        matches!(w, Word::Lit(n) if !n.is_empty() && !n.starts_with('-')
            && n.chars().all(|c| c.is_ascii_alphanumeric() || "_-.:".contains(c)))
    };
    match words {
        [name] => plain(name),
        [Word::Lit(keyword), name] if keyword == "function" => plain(name),
        _ => false,
    }
}

fn word_matches(want: &str, got: &str, prefix: bool) -> bool {
    if prefix {
        got.starts_with(want)
    } else {
        got == want
    }
}

/// Whether an option before a subcommand takes the next word as its value
/// (`git -C dir push`, `gh -R owner/repo pr create`). For git every such
/// option is listed, so any other takes none (`git --no-pager log`). For gh
/// only the global ones are: a subcommand's own flags can come before its
/// verb (`gh pr --body x merge 5` is a merge), so an unlisted one is read
/// both ways. Otherwise `None` too. `--name=value` carries its own.
fn arity(program: &str, option: &str) -> Option<bool> {
    const VALUED: &[(&str, &[&str])] = &[
        (
            "git",
            &[
                "-C",
                "-c",
                "--git-dir",
                "--work-tree",
                "--namespace",
                "--config-env",
                "--exec-path",
            ],
        ),
        ("gh", &["-R", "--repo"]),
    ];
    let listed = |table: &[(&str, &[&str])]| {
        table
            .iter()
            .any(|(p, options)| *p == program && options.contains(&option))
    };
    if listed(VALUED) {
        Some(true)
    } else if program == "git" || option.contains('=') {
        Some(false)
    } else {
        None
    }
}

/// What a Claude Code Bash rule approves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rule {
    NotBash,
    /// Bare `Bash`, a wildcard before the end, a wrapper or a compound: could
    /// run anything.
    Anything,
    Prefix(Pattern),
}

/// `Bash(git status:*)` → commands starting with `git status`.
pub fn bash_rule(rule: &str) -> Rule {
    let rule = rule.trim();
    let (name, rest) = rule.split_at(rule.find('(').unwrap_or(rule.len()));
    if !name.eq_ignore_ascii_case("Bash") {
        return Rule::NotBash;
    }
    let Some(inner) = rest.strip_prefix('(').and_then(|r| r.strip_suffix(')')) else {
        return Rule::Anything;
    };
    let inner = inner.strip_suffix(":*").unwrap_or(inner);
    let inner = inner.trim_end_matches('*');
    // A compound pattern (`git status && git push`) approves what follows the
    // operator too.
    let compound = ["&", "|", ";", "`", "$(", ">", "<", "\n"]
        .iter()
        .any(|op| inner.contains(op));
    let words: Vec<String> = inner.split_whitespace().map(str::to_owned).collect();
    match words.first() {
        None => Rule::Anything,
        Some(first) if runs_another_command(first) => Rule::Anything,
        Some(_) if inner.contains('*') || compound => Rule::Anything,
        Some(_) => Rule::Prefix(Pattern { words, open: true }),
    }
}

// --------------------------------------------------------------- tokenizer

/// One word of a command, after quote removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Word {
    Lit(String),
    /// Contains an expansion (`$X`, `$(…)`, `~`): its value is known only at
    /// run time. Holds the raw text.
    Unknown(String),
}

/// One simple command: its words (assignments and redirects removed) and
/// the files it redirects output into.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Simple {
    pub words: Vec<Word>,
    pub writes: Vec<Word>,
    /// Run by the shell itself: not in a subshell, a pipeline or a
    /// substitution, and with no keyword (`if`, `!`, `do`…) before it. A
    /// `cd` here moves the commands after it.
    pub top: bool,
    /// `&&` follows it, so the next command runs only if this one
    /// succeeded (a `cd` then surely moved it).
    pub and_next: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Parsed {
    /// Every simple command found, nested ones included, in source order.
    pub commands: Vec<Simple>,
    /// Set when some part is outside the subset; `commands` then holds what
    /// was understood before it.
    pub opaque: Option<String>,
    /// A function was defined: its body is among `commands`, where it was
    /// written, though it runs where it's called.
    pub defines_function: bool,
    /// It has a loop, a condition, a group, a subshell or `[[ ]]`: the order
    /// its commands run in isn't the order they're written in.
    pub compound: bool,
}

pub fn parse(command: &str) -> Parsed {
    let mut p = Parser::new(command, 0);
    if let Err(why) = p.list(None) {
        p.out.opaque = Some(why.0);
    }
    // A body's relative paths are read where the function is called, but
    // checked where it's written: with a directory change in the same
    // command, where its writes land isn't known.
    let moves = |c: &Simple| matches!(c.words.first(), Some(Word::Lit(w)) if ["cd", "pushd", "popd"].contains(&w.as_str()));
    if p.out.opaque.is_none() && p.out.defines_function && p.out.commands.iter().any(moves) {
        p.out.opaque = Some("a function defined in a command that changes directory".into());
    }
    p.out
}

/// The command a simple command runs once wrappers are peeled off:
/// `sudo -u x env A=1 nice -n 5 git push` → `git push`. `Err` when a
/// wrapper's arguments can't be followed (`env -S …`).
pub fn unwrap(words: &[Word]) -> Result<&[Word], Unsupported> {
    let mut rest = words;
    while let Some((first, args)) = rest.split_first() {
        let Some(name) = program_name(first) else {
            break;
        };
        let Some((_, with_value)) = WRAPPERS.iter().find(|(w, _)| *w == name) else {
            break;
        };
        let mut i = 0;
        while let Some(Word::Lit(w)) = args.get(i) {
            if w == "--" {
                i += 1;
                break;
            }
            if !w.starts_with('-') || w.len() == 1 {
                break;
            }
            if name == "env" && (w == "-S" || w.starts_with("--split-string")) {
                return Err(unsupported(format!(
                    "`{name} {w}` hides the command it runs"
                )));
            }
            i += if with_value.contains(&w.as_str()) {
                2
            } else {
                1
            };
        }
        // `env A=1 cmd`, `sudo A=1 cmd`
        while let Some(Word::Lit(w)) = args.get(i) {
            if !is_assignment(w) {
                break;
            }
            i += 1;
        }
        if name == "timeout" || name == "gtimeout" {
            i += 1; // the duration
        }
        rest = args.get(i..).unwrap_or(&[]);
    }
    Ok(rest)
}

/// The commands a `find` runs with `-exec`, `-execdir`, `-ok` or `-okdir`,
/// each up to its `;` or `+`.
fn find_exec(words: &[Word]) -> Vec<&[Word]> {
    let Ok(words) = unwrap(words) else {
        return Vec::new();
    };
    if words.first().and_then(program_name) != Some("find") {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut i = 1;
    while i < words.len() {
        if matches!(&words[i], Word::Lit(w) if ["-exec", "-execdir", "-ok", "-okdir"].contains(&w.as_str()))
        {
            let start = i + 1;
            let end = words[start..]
                .iter()
                .position(|w| matches!(w, Word::Lit(t) if t == ";" || t == "+"))
                .map_or(words.len(), |n| start + n);
            found.push(&words[start..end]);
            i = end;
        }
        i += 1;
    }
    found
}

fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

struct Parser {
    s: Vec<char>,
    i: usize,
    depth: usize,
    out: Parsed,
    /// Heredocs whose bodies start after the next newline: (delimiter,
    /// strip tabs, body may expand).
    heredocs: Vec<(String, bool, bool)>,
    /// The next command is on the right of a pipe.
    piped: bool,
}

type Step = Result<(), Unsupported>;

impl Parser {
    fn new(text: &str, depth: usize) -> Parser {
        Parser {
            s: text.chars().collect(),
            i: 0,
            depth,
            out: Parsed::default(),
            heredocs: Vec::new(),
            piped: false,
        }
    }

    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn at(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(k, c)| self.s.get(self.i + k) == Some(&c))
    }

    fn nest<T>(
        &mut self,
        inner: impl FnOnce(&mut Self) -> Result<T, Unsupported>,
    ) -> Result<T, Unsupported> {
        if self.depth >= MAX_DEPTH {
            return Err(unsupported(format!("nested more than {MAX_DEPTH} deep")));
        }
        self.depth += 1;
        let result = inner(self);
        self.depth -= 1;
        result
    }

    /// Commands separated by operators, until the end or `close`.
    fn list(&mut self, close: Option<char>) -> Step {
        let mut current = Simple::default();
        loop {
            self.blanks();
            let Some(c) = self.peek() else {
                self.finish(&mut current)?;
                return match close {
                    Some(close) => Err(unsupported(format!("no closing `{close}`"))),
                    None => Ok(()),
                };
            };
            if Some(c) == close {
                self.finish(&mut current)?;
                return Ok(());
            }
            match c {
                // Only ever reached at the start of a word: a comment.
                '#' => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.i += 1;
                    }
                }
                '\n' => {
                    self.i += 1;
                    self.finish(&mut current)?;
                    self.heredoc_bodies()?;
                }
                ';' | '&' | '|' => {
                    if self.at(";;") {
                        return Err(unsupported("`case` is outside the subset"));
                    }
                    if self.at("&>") {
                        self.redirect(&mut current)?;
                        continue;
                    }
                    current.and_next = self.at("&&");
                    let piped = c == '|' && !self.at("||");
                    self.i += if self.at("&&") || self.at("||") || self.at("|&") {
                        2
                    } else {
                        1
                    };
                    let before = self.out.commands.len();
                    self.finish(&mut current)?;
                    // Each side of a pipe runs in its own subshell.
                    if piped {
                        if self.out.commands.len() > before {
                            self.out.commands[before].top = false;
                        }
                        self.piped = true;
                    }
                }
                '(' if self.at("((") => {
                    return Err(unsupported("`((` arithmetic is outside the subset"));
                }
                // `name() { … }` (or `function name() …`): a function
                // definition. The name is dropped and the body that follows
                // is read like any commands: everything in it is found,
                // whether or not the function is ever called.
                '(' if self.at("()") && is_function_name(&current.words) => {
                    self.i += 2;
                    current.words.clear();
                    self.out.defines_function = true;
                    // A body must follow: a group, a subshell, the next line,
                    // or (zsh) a command. `f();` defines nothing readable.
                    self.blanks();
                    if matches!(self.peek(), None | Some(';' | '&' | '|' | ')')) {
                        return Err(unsupported("a function with no body"));
                    }
                }
                '(' if current.words.is_empty() => {
                    self.out.compound = true;
                    self.i += 1;
                    self.nest(|p| p.list(Some(')')))?;
                    self.i += 1;
                }
                '(' | ')' => return Err(unsupported(format!("unexpected `{c}`"))),
                '<' | '>' => self.redirect(&mut current)?,
                _ => {
                    // `2>file`: digits right before a redirect are its fd.
                    let start = self.i;
                    while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        self.i += 1;
                    }
                    if self.i > start && matches!(self.peek(), Some('<' | '>')) {
                        self.redirect(&mut current)?;
                        continue;
                    }
                    self.i = start;
                    let (word, _) = self.word()?;
                    current.words.push(word);
                }
            }
        }
    }

    fn blanks(&mut self) {
        loop {
            match self.peek() {
                Some(' ' | '\t') => self.i += 1,
                Some('\\') if self.s.get(self.i + 1) == Some(&'\n') => self.i += 2,
                _ => return,
            }
        }
    }

    /// Ends a simple command: drops keywords and assignments, follows
    /// `bash -c` and `eval`, and records it.
    fn finish(&mut self, current: &mut Simple) -> Step {
        let mut simple = std::mem::take(current);
        let mut plain = true;
        // Keywords in command position: they open or close a compound
        // command, or introduce the command after them.
        const KEYWORDS: &[&str] = &[
            "if", "then", "elif", "else", "fi", "do", "done", "while", "until", "{", "}", "!",
        ];
        // `function name { … }` (or the body on the next line): the
        // definition's words go, its body stays. Anything else after the
        // name (zsh's `function f g {`, flags) stays outside the subset.
        if simple.words.len() >= 2
            && is_function_name(&simple.words[..2])
            && simple
                .words
                .get(2)
                .is_none_or(|w| *w == Word::Lit("{".into()))
        {
            simple.words.drain(..2);
            self.out.defines_function = true;
        }
        loop {
            match simple.words.first() {
                Some(Word::Lit(w)) if KEYWORDS.contains(&w.as_str()) => {
                    simple.words.remove(0);
                    plain = false;
                    self.out.compound = true;
                }
                Some(Word::Lit(w)) if is_assignment(w) => {
                    simple.words.remove(0);
                }
                Some(Word::Unknown(w)) if is_assignment(w) => {
                    simple.words.remove(0);
                }
                _ => break,
            }
        }
        match simple.words.first() {
            None if simple.writes.is_empty() => return Ok(()),
            Some(Word::Lit(w)) if ["for", "select"].contains(&w.as_str()) => {
                self.out.compound = true;
                return Ok(());
            }
            Some(Word::Lit(w)) if ["case", "function", "coproc"].contains(&w.as_str()) => {
                // (`function` here: not followed by a plain name.)
                return Err(unsupported(format!("`{w}` is outside the subset")));
            }
            Some(Word::Lit(w)) if w == "[[" => {
                simple.writes.clear(); // `>` compares
                self.out.compound = true;
            }
            _ => {}
        }
        // The command after a pipe is in a subshell too.
        simple.top = self.depth == 0 && plain && !std::mem::take(&mut self.piped);
        // `bash -c '<literal>'` and `eval '<literal>'` run their text.
        let inner = Self::runs_text(&simple);
        // `find … -exec <command> ;` runs that command too.
        let execs: Vec<Vec<Word>> = find_exec(&simple.words)
            .into_iter()
            .map(<[Word]>::to_vec)
            .collect();
        self.out.commands.push(simple);
        for words in execs {
            self.nest(|p| {
                p.finish(&mut Simple {
                    words,
                    ..Simple::default()
                })
            })?;
        }
        let Some(text) = inner? else {
            return Ok(());
        };
        let (out, result) = self.nest(|p| {
            let mut sub = Parser::new(&text, p.depth);
            let result = sub.list(None);
            Ok((sub.out, result))
        })?;
        self.out.commands.extend(out.commands);
        self.out.defines_function |= out.defines_function;
        result?;
        match out.opaque {
            Some(why) => Err(Unsupported(why)),
            None => Ok(()),
        }
    }

    /// The text a shell's `-c` or `eval` runs, if it's one. A shell given
    /// no script reads commands from its input (`bash <<'EOF'`, `… | sh`),
    /// which isn't followed: opaque. A shell given a script file runs it
    /// unseen, like `make`: that's out of scope.
    fn runs_text(simple: &Simple) -> Result<Option<String>, Unsupported> {
        let words = unwrap(&simple.words)?;
        let Some((first, args)) = words.split_first() else {
            return Ok(None);
        };
        let Some(name) = program_name(first) else {
            return Ok(None);
        };
        let literal = |word: Option<&Word>, what: &str| match word {
            Some(Word::Lit(text)) => Ok(Some(text.clone())),
            Some(Word::Unknown(_)) => Err(unsupported(format!(
                "`{name} {what}` runs text known only at run time"
            ))),
            None => Err(unsupported(format!("`{name} {what}` without a command"))),
        };
        if name == "eval" {
            let mut text = Vec::new();
            for arg in args {
                match arg {
                    Word::Lit(t) => text.push(t.clone()),
                    Word::Unknown(_) => {
                        return Err(unsupported("`eval` runs text known only at run time"));
                    }
                }
            }
            return Ok(Some(text.join(" ")));
        }
        if name == "su" {
            let at = args
                .iter()
                .position(|w| matches!(w, Word::Lit(t) if t == "-c" || t == "--command"));
            return match at {
                Some(at) => literal(args.get(at + 1), "-c"),
                None => Err(unsupported("`su` runs a shell")),
            };
        }
        if !SHELLS.contains(&name) {
            return Ok(None);
        }
        // Options (`-euo pipefail`, `-l`, `--login`, `+x`), then `-c`'s
        // text or a script file.
        let (mut i, mut command, mut stdin) = (0, false, false);
        while let Some(Word::Lit(w)) = args.get(i) {
            if w == "--" {
                i += 1;
                break;
            }
            if ["--rcfile", "--init-file"].contains(&w.as_str()) {
                i += 2;
                continue;
            }
            if w.starts_with("--") {
                i += 1;
                continue;
            }
            if !(w.starts_with('-') || w.starts_with('+')) || w.len() == 1 {
                break;
            }
            command |= w.contains('c');
            stdin |= w.contains('s');
            // `-o name` / `-euo name`: the option's value follows.
            i += if w.ends_with('o') || w.ends_with('O') {
                2
            } else {
                1
            };
        }
        match args.get(i) {
            _ if command => literal(args.get(i), "-c"),
            Some(Word::Lit(file)) if !stdin && file != "-" => Ok(None),
            Some(Word::Unknown(_)) if !stdin => Ok(None),
            _ => Err(unsupported(format!(
                "`{name}` reads commands from its input"
            ))),
        }
    }

    /// At `<` or `>` (or `&>`): records an output target as a write.
    fn redirect(&mut self, current: &mut Simple) -> Step {
        // Process substitution: a command whose output or input is a file.
        if self.at("<(") || self.at(">(") {
            self.i += 2;
            self.nest(|p| p.list(Some(')')))?;
            self.i += 1;
            current.words.push(Word::Unknown("<(…)".into()));
            return Ok(());
        }
        const OPS: &[&str] = &[
            "&>>", "&>", "<<<", "<<-", "<<", ">>", ">|", ">&", "<&", "<>", ">", "<",
        ];
        let op = OPS
            .iter()
            .find(|op| self.at(op))
            .expect("called at a redirect");
        self.i += op.len();
        self.blanks();
        if matches!(self.peek(), None | Some('\n' | ';' | '&' | '|' | '(' | ')')) {
            return Err(unsupported(format!("`{op}` has no target")));
        }
        let (target, quoted) = self.word()?;
        match *op {
            "<<" | "<<-" => {
                let delimiter = match &target {
                    Word::Lit(d) | Word::Unknown(d) => d.clone(),
                };
                self.heredocs.push((delimiter, *op == "<<-", !quoted));
            }
            "<" | "<<<" => {}
            ">&" | "<&" if matches!(&target, Word::Lit(t) if t == "-" || t.chars().all(|c| c.is_ascii_digit())) =>
                {}
            "<&" => {}
            _ => current.writes.push(target),
        }
        Ok(())
    }

    /// Skips the bodies of heredocs opened on the line just ended.
    fn heredoc_bodies(&mut self) -> Step {
        for (delimiter, strip_tabs, expands) in std::mem::take(&mut self.heredocs) {
            loop {
                if self.i >= self.s.len() {
                    return Err(unsupported(format!("heredoc `{delimiter}` never ends")));
                }
                let start = self.i;
                while self.peek().is_some_and(|c| c != '\n') {
                    self.i += 1;
                }
                let line: String = self.s[start..self.i].iter().collect();
                self.i = (self.i + 1).min(self.s.len());
                let line = if strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    &line
                };
                if line == delimiter {
                    break;
                }
                if expands && (line.contains("$(") || line.contains('`')) {
                    return Err(unsupported("an unquoted heredoc runs commands"));
                }
            }
        }
        Ok(())
    }

    /// One word: quotes removed, expansions marked, `$( )` parsed. Also
    /// whether it had quotes: a quoted heredoc delimiter means a literal body.
    fn word(&mut self) -> Result<(Word, bool), Unsupported> {
        let mut text = String::new();
        let mut raw = String::new();
        let mut unknown = false;
        let mut quoted = false;
        // Unquoted `{` then `}`: brace expansion, `{push,pull}` → two words.
        let mut brace = false;
        // An unquoted glob: its words depend on the files present.
        let mut glob = false;
        let start = self.i;
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>' => break,
                '\'' => {
                    quoted = true;
                    self.i += 1;
                    loop {
                        match self.peek() {
                            None => return Err(unsupported("unterminated `'`")),
                            Some('\'') => break,
                            Some(c) => text.push(c),
                        }
                        self.i += 1;
                    }
                    self.i += 1;
                }
                '"' => {
                    quoted = true;
                    self.i += 1;
                    loop {
                        match self.peek() {
                            None => return Err(unsupported("unterminated `\"`")),
                            Some('"') => break,
                            Some('\\') => {
                                self.i += 1;
                                match self.peek() {
                                    Some('\n') => {}
                                    Some(c @ ('$' | '`' | '"' | '\\')) => text.push(c),
                                    Some(c) => {
                                        text.push('\\');
                                        text.push(c);
                                    }
                                    None => return Err(unsupported("unterminated `\"`")),
                                }
                                self.i += 1;
                            }
                            Some('$') => unknown |= self.dollar(&mut text)?,
                            Some('`') => {
                                return Err(unsupported("backticks are outside the subset"));
                            }
                            Some(c) => {
                                text.push(c);
                                self.i += 1;
                            }
                        }
                    }
                    self.i += 1;
                }
                '\\' => {
                    self.i += 1;
                    match self.peek() {
                        Some('\n') => {}
                        Some(c) => text.push(c),
                        None => return Err(unsupported("a trailing `\\`")),
                    }
                    self.i += 1;
                }
                '$' => unknown |= self.dollar(&mut text)?,
                '`' => return Err(unsupported("backticks are outside the subset")),
                '~' if self.i == start => {
                    unknown = true;
                    text.push(c);
                    self.i += 1;
                }
                '=' if !quoted
                    && is_assignment(&format!("{text}="))
                    && self.s.get(self.i + 1) == Some(&'(') =>
                {
                    return Err(unsupported("array assignments are outside the subset"));
                }
                _ => {
                    match c {
                        '{' => brace = true,
                        '}' if brace => unknown = true,
                        '*' | '?' | '[' => glob = true,
                        _ => {}
                    }
                    text.push(c);
                    self.i += 1;
                }
            }
        }
        // `[` and `[[` are commands, not globs.
        unknown |= glob && text != "[" && text != "[[";
        raw.extend(&self.s[start..self.i]);
        // zsh reads `{` and `}` as a group even touching a word: `{git push}`
        // runs `git push`. A word opening with `{` that never closes, or
        // closing with `}` that never opened, is outside the subset.
        if raw.len() > 1
            && ((raw.starts_with('{') && !raw.contains('}'))
                || (raw.ends_with('}') && !raw.contains('{')))
        {
            return Err(unsupported(
                "a `{` or `}` touching a word (zsh reads it as a group)",
            ));
        }
        let word = if unknown {
            Word::Unknown(raw)
        } else {
            Word::Lit(text)
        };
        Ok((word, quoted))
    }

    /// At `$`: an expansion. Parses `$( )` as commands. Returns whether the
    /// word's value is now unknown (a lone `$` isn't an expansion).
    fn dollar(&mut self, text: &mut String) -> Result<bool, Unsupported> {
        self.i += 1;
        match self.peek() {
            Some('(') if self.s.get(self.i + 1) == Some(&'(') => {
                // Arithmetic, which ends with `))`. When the outer pair
                // doesn't close together, shells read `$((…); …)` as a
                // command substitution instead: opaque.
                let mut depth = 0;
                while let Some(c) = self.peek() {
                    self.i += 1;
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 1 && self.peek() != Some(')') {
                                return Err(unsupported("`$((` that isn't arithmetic"));
                            }
                            if depth == 0 {
                                return Ok(true);
                            }
                        }
                        // `$(( $(wc -l < f) - 1 ))`: the substitution's
                        // commands are parsed and checked like any other.
                        // A nested `$((` is just more parentheses.
                        '$' if self.peek() == Some('(') && self.s.get(self.i + 1) != Some(&'(') => {
                            self.i += 1;
                            self.nest(|p| p.list(Some(')')))?;
                            self.i += 1;
                        }
                        '`' => {
                            return Err(unsupported(
                                "a command inside arithmetic is outside the subset",
                            ));
                        }
                        _ => {}
                    }
                }
                Err(unsupported("unterminated `$((`"))
            }
            Some('[') => Err(unsupported("`$[` is outside the subset")),
            Some('(') => {
                self.i += 1;
                self.nest(|p| p.list(Some(')')))?;
                self.i += 1;
                Ok(true)
            }
            Some('{') => {
                while let Some(c) = self.peek() {
                    self.i += 1;
                    if c == '}' {
                        return Ok(true);
                    }
                    if c == '$' || c == '`' {
                        return Err(unsupported(
                            "an expansion inside `${…}` is outside the subset",
                        ));
                    }
                }
                Err(unsupported("unterminated `${`"))
            }
            // `$'\r'`: quoting with backslash escapes. Its value isn't
            // decoded, so the word is unknown; only its end matters.
            Some('\'') => {
                self.i += 1;
                while let Some(c) = self.peek() {
                    self.i += 1;
                    match c {
                        '\\' => self.i += 1,
                        '\'' => return Ok(true),
                        _ => {}
                    }
                }
                Err(unsupported("unterminated `$'`"))
            }
            Some(c) if c.is_ascii_alphanumeric() || c == '_' => {
                let digit = c.is_ascii_digit();
                self.i += 1;
                if !digit {
                    while self
                        .peek()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        self.i += 1;
                    }
                }
                Ok(true)
            }
            Some('@' | '*' | '#' | '?' | '$' | '!' | '-') => {
                self.i += 1;
                Ok(true)
            }
            _ => {
                text.push('$');
                Ok(false)
            }
        }
    }
}
