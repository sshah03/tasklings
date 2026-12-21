//! The taskling spec: the source of truth, stored as `taskling.toml`.
//!
//! Parsing the TOML happens in the binary; this module only defines the
//! shape (serde) and checks it (`validate`).

use std::fmt;

use serde::{Deserialize, Serialize};

/// Version of the `taskling.toml` format this code reads and writes.
pub const FORMAT: u32 = 1;

/// Limits from the Agent Skills specification, which exported skills must meet.
pub const NAME_MAX: usize = 64;
pub const DESCRIPTION_MAX: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Taskling {
    pub format: u32,
    /// Lowercase letters, digits and single hyphens; also the export folder name.
    pub name: String,
    /// Recipe version; bumped on every accepted change.
    pub version: u32,
    pub engine: Engine,
    /// The model its runs use, as Claude Code's `--model` takes it (`haiku`,
    /// or a full name); the user's own default when absent. Runs only: the
    /// exported skill runs in whatever session the user calls it from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub description: String,
    pub done_when: String,
    /// Steps in order. `{input}` placeholders refer to `inputs`.
    pub steps: Vec<String>,
    /// Things the distiller decided without asking the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumed: Vec<String>,
    pub trigger: Trigger,
    /// In argument order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<Input>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub never: Never,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkpoints: Vec<Checkpoint>,
    /// How a run publishes the work the user approves, as the user does it.
    #[serde(default, skip_serializing_if = "Publish::is_pr")]
    pub publish: Publish,
    /// Where a run works. Decided by code at hatch, from where the session
    /// ran; neither teaching nor an edit changes it.
    #[serde(default, skip_serializing_if = "Place::is_repo")]
    pub place: Place,
    #[serde(default)]
    pub tools: Tools,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<Look>,
}

impl Taskling {
    /// The recipe itself, as others get it: without what is only true where
    /// it was hatched (its version there, the turns its rules came from) and
    /// without its look, which each library keeps its own.
    pub fn shared(&self) -> Taskling {
        let mut t = self.clone();
        t.version = 1;
        t.look = None;
        for rule in &mut t.rules {
            rule.learned_from = None;
        }
        t
    }
}

/// The first character in `text` that a reader wouldn't see: controls, and
/// Unicode that is invisible or reorders the text around it. Someone else's
/// recipe could hide instructions in them.
pub fn hidden_char(text: &str) -> Option<char> {
    text.chars().find(|c| {
        (c.is_control() && !matches!(c, '\n' | '\t'))
            || matches!(c,
                '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}'
                | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}'
                | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E0FFF}')
    })
}

/// How a run publishes an approved commit, learned from how the user did it
/// in the session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Publish {
    /// Push the run's own branch and open a draft pull request into the
    /// branch it started from. The default: nothing lands without review.
    #[default]
    Pr,
    /// Fast-forward the branch the run started from, on the remote, with no
    /// pull request; stop and ask if that branch moved.
    Branch,
}

impl Publish {
    pub fn is_pr(&self) -> bool {
        *self == Publish::Pr
    }
}

/// Where a run works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    /// Its own git worktree of a repository the user picks; the result is a
    /// commit the user approves before it's published.
    #[default]
    Repo,
    /// A folder the user picks, with no git: the result is the files it
    /// writes there and its last message.
    Folder,
}

impl Place {
    pub fn is_repo(&self) -> bool {
        *self == Place::Repo
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Claude,
    Codex,
    Either,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trigger {
    pub kind: TriggerKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TriggerKind {
    Manual,
    Schedule,
    Event,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub name: String,
    pub default: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learned_from: Option<LearnedFrom>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearnedFrom {
    pub turn: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Never {
    /// Shell command patterns; a trailing `*` matches any rest of the command.
    #[serde(default)]
    pub commands: Vec<String>,
    /// Path globs that must not be edited.
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    /// Shell command patterns that need approval first.
    pub before: Vec<String>,
    pub show: Show,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Show {
    Diff,
    Summary,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tools {
    /// Claude Code permission rules, e.g. `Bash(git status:*)`, `Read`.
    #[serde(default)]
    pub allow: Vec<String>,
    /// The user's Chrome, through Claude in Chrome: absent unless the
    /// recipe's session used it.
    #[serde(default, skip_serializing_if = "Browser::is_unused")]
    pub browser: Browser,
    /// Tools of the user's claude.ai connectors its runs may read with, by
    /// exact name (see `connector`); any other asks. Empty: a run starts
    /// without connectors.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connectors: Vec<String>,
}

/// What a run may do in the user's Chrome (see `browser`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Browser {
    /// Sites its pages may be on (`x.com` covers `mobile.x.com`): going
    /// anywhere else asks. Empty: a run gets no browser.
    #[serde(default)]
    pub sites: Vec<String>,
    /// Clicks, typing and scripts in those pages: asked about each time
    /// unless allowed.
    #[serde(default)]
    pub actions: Actions,
}

impl Browser {
    pub fn is_unused(&self) -> bool {
        self.sites.is_empty() && self.actions == Actions::Ask
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Actions {
    #[default]
    Ask,
    Allow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Look {
    pub species: String,
    pub body: String,
    pub shell: String,
    pub pattern: String,
    pub eyes: String,
}

/// Something wrong with a spec that parsed but can't be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Format {
        found: u32,
    },
    /// Versions start at 1.
    VersionZero,
    NameEmpty,
    NameTooLong {
        len: usize,
    },
    NameChars,
    NameHyphens,
    DescriptionEmpty,
    DescriptionTooLong {
        len: usize,
    },
    NoSteps,
    InputName(String),
    DuplicateInput(String),
    /// A step's `{…}` that's an input's name with a slip in it.
    MalformedPlaceholder {
        step: usize,
        written: String,
        name: String,
    },
    UnknownPlaceholder {
        step: usize,
        name: String,
    },
    EmptyPattern {
        field: &'static str,
    },
    /// A `*` anywhere but the end; patterns only support a trailing wildcard.
    InnerWildcard {
        field: &'static str,
        pattern: String,
    },
    /// `*` alone: it names no command, so it would gate nothing.
    NoCommand {
        field: &'static str,
        pattern: String,
    },
    /// Backticks would break the code spans patterns are rendered in.
    Backtick {
        field: &'static str,
    },
    /// Single-line fields are rendered into Markdown; a newline could inject
    /// a heading or a rule.
    Newline {
        field: &'static str,
    },
    EmptyCheckpoint,
    /// Text Claude Code acts on when the skill loads: `` !`cmd` `` runs a
    /// command, and `$ARGUMENTS`, `$0`…`$9` and `${CLAUDE_…}` are replaced.
    SkillSyntax {
        field: &'static str,
        found: &'static str,
    },
    /// A look field that isn't one of the known values.
    Look {
        field: &'static str,
    },
    /// A browser site that isn't a plain host (`x.com`), as `browser::host`
    /// would write it.
    BrowserSite(String),
    /// Actions allowed with no site to do them on.
    BrowserActionsWithoutSites,
    /// Not a connector tool that only reads, by its name.
    Connector(String),
    /// Not something that can be a model's name.
    Model(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Format { found } => {
                write!(
                    f,
                    "format is {found}, but this version reads format {FORMAT}"
                )
            }
            Problem::VersionZero => write!(f, "version is 0; versions start at 1"),
            Problem::NameEmpty => write!(f, "name is empty"),
            Problem::NameTooLong { len } => {
                write!(f, "name is {len} characters; the limit is {NAME_MAX}")
            }
            Problem::NameChars => {
                write!(f, "name may only use lowercase letters, digits and hyphens")
            }
            Problem::NameHyphens => write!(
                f,
                "name can't start or end with a hyphen or contain two in a row"
            ),
            Problem::DescriptionEmpty => write!(f, "description is empty"),
            Problem::DescriptionTooLong { len } => write!(
                f,
                "description is {len} characters; the limit is {DESCRIPTION_MAX}"
            ),
            Problem::NoSteps => write!(f, "there are no steps"),
            Problem::InputName(name) => write!(
                f,
                "input `{name}` may only use lowercase letters, digits and underscores"
            ),
            Problem::DuplicateInput(name) => write!(f, "input `{name}` is defined twice"),
            Problem::MalformedPlaceholder {
                step,
                written,
                name,
            } => {
                write!(
                    f,
                    "step {step} has `{{{written}}}`: write `{{{name}}}` for the input"
                )
            }
            Problem::UnknownPlaceholder { step, name } => {
                write!(f, "step {step} uses `{{{name}}}`, which isn't an input")
            }
            Problem::EmptyPattern { field } => write!(f, "{field} contains an empty pattern"),
            Problem::InnerWildcard { field, pattern } => write!(
                f,
                "{field} pattern `{pattern}` has a `*` before the end; only a trailing `*` is supported"
            ),
            Problem::NoCommand { field, pattern } => write!(
                f,
                "{field} pattern `{pattern}` names no command; start it with the program, like `git push*`"
            ),
            Problem::Backtick { field } => write!(f, "{field} contains a backtick"),
            Problem::Newline { field } => write!(f, "{field} contains a line break"),
            Problem::EmptyCheckpoint => write!(f, "a checkpoint has no `before` commands"),
            Problem::SkillSyntax { field, found } => write!(
                f,
                "{field} contains {found}, which Claude Code would expand when the skill loads"
            ),
            Problem::Look { field } => write!(f, "look.{field} isn't one of the known values"),
            Problem::BrowserSite(site) => write!(
                f,
                "tools.browser.sites: `{site}` isn't a site like `x.com` (no https://, path or www.)"
            ),
            Problem::Connector(tool) => write!(
                f,
                "tools.connectors: `{tool}` isn't a claude.ai connector tool that only reads"
            ),
            Problem::Model(model) => write!(
                f,
                "model: `{model}` isn't a model name like `haiku` or `claude-haiku-5-5`"
            ),
            Problem::BrowserActionsWithoutSites => write!(
                f,
                "tools.browser.actions is allow, but there are no sites to act on"
            ),
        }
    }
}

/// Every problem with `t`, in field order. Empty means it's usable.
pub fn validate(t: &Taskling) -> Vec<Problem> {
    let mut problems = Vec::new();

    if t.format != FORMAT {
        problems.push(Problem::Format { found: t.format });
    }
    if t.version == 0 {
        problems.push(Problem::VersionZero);
    }

    problems.extend(name_problems(&t.name));
    if let Some(model) = &t.model
        && !model_name(model)
    {
        problems.push(Problem::Model(model.clone()));
    }

    let description_len = t.description.chars().count();
    if t.description.trim().is_empty() {
        problems.push(Problem::DescriptionEmpty);
    } else if description_len > DESCRIPTION_MAX {
        problems.push(Problem::DescriptionTooLong {
            len: description_len,
        });
    }

    if t.steps.is_empty() {
        problems.push(Problem::NoSteps);
    }

    let mut seen: Vec<&str> = Vec::new();
    for input in &t.inputs {
        let valid = !input.name.is_empty()
            && input
                .name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !valid {
            problems.push(Problem::InputName(input.name.clone()));
        }
        if seen.contains(&input.name.as_str()) {
            problems.push(Problem::DuplicateInput(input.name.clone()));
        }
        seen.push(&input.name);
    }

    for (i, step) in t.steps.iter().enumerate() {
        for name in placeholders(step) {
            if !seen.contains(&name) {
                problems.push(Problem::UnknownPlaceholder {
                    step: i + 1,
                    name: name.to_owned(),
                });
            }
        }
        for (written, name) in malformed_placeholders(step, &seen) {
            problems.push(Problem::MalformedPlaceholder {
                step: i + 1,
                written: written.to_owned(),
                name: name.to_owned(),
            });
        }
    }

    let single_line: [(&'static str, Vec<&String>); 6] = [
        ("description", vec![&t.description]),
        ("done_when", vec![&t.done_when]),
        ("steps", t.steps.iter().collect()),
        ("assumed", t.assumed.iter().collect()),
        ("rules", t.rules.iter().map(|r| &r.text).collect()),
        (
            "inputs",
            t.inputs
                .iter()
                .flat_map(|i| [&i.default].into_iter().chain(&i.from))
                .collect(),
        ),
    ];
    for (field, values) in single_line {
        if values.iter().any(|v| v.contains(['\n', '\r'])) {
            problems.push(Problem::Newline { field });
        }
        if let Some(found) = values.iter().find_map(|v| skill_syntax(v)) {
            problems.push(Problem::SkillSyntax { field, found });
        }
    }

    let checkpoint_patterns: Vec<String> = t
        .checkpoints
        .iter()
        .flat_map(|c| c.before.clone())
        .collect();
    let pattern_fields: [(&'static str, &[String]); 3] = [
        ("never.commands", &t.never.commands),
        ("never.paths", &t.never.paths),
        ("checkpoints.before", &checkpoint_patterns),
    ];
    for (field, patterns) in pattern_fields {
        if patterns.iter().any(|p| p.trim().is_empty()) {
            problems.push(Problem::EmptyPattern { field });
        }
        if patterns.iter().any(|p| p.contains('`')) {
            problems.push(Problem::Backtick { field });
        }
        if patterns.iter().any(|p| p.contains(['\n', '\r'])) {
            problems.push(Problem::Newline { field });
        }
        if let Some(found) = patterns.iter().find_map(|p| skill_syntax(p)) {
            problems.push(Problem::SkillSyntax { field, found });
        }
        // Path globs may use `*` and `**` anywhere; commands only at the end.
        if field != "never.paths" {
            for pattern in patterns {
                let words = pattern.trim_end().trim_end_matches('*');
                if words.contains('*') {
                    problems.push(Problem::InnerWildcard {
                        field,
                        pattern: pattern.clone(),
                    });
                } else if words.trim().is_empty() && !pattern.trim().is_empty() {
                    problems.push(Problem::NoCommand {
                        field,
                        pattern: pattern.clone(),
                    });
                }
            }
        }
    }
    if t.checkpoints.iter().any(|c| c.before.is_empty()) {
        problems.push(Problem::EmptyCheckpoint);
    }
    for site in &t.tools.browser.sites {
        if crate::browser::host(site).as_deref() != Some(site.as_str()) {
            problems.push(Problem::BrowserSite(site.clone()));
        }
    }
    if t.tools.browser.sites.is_empty() && t.tools.browser.actions == Actions::Allow {
        problems.push(Problem::BrowserActionsWithoutSites);
    }
    for tool in &t.tools.connectors {
        if !crate::connector::reads(tool) {
            problems.push(Problem::Connector(tool.clone()));
        }
    }
    if let Some(look) = &t.look {
        let fields: [(&'static str, bool); 5] = [
            ("species", SPECIES.contains(&look.species.as_str())),
            ("body", is_hex_color(&look.body)),
            ("shell", is_hex_color(&look.shell)),
            ("pattern", PATTERNS.contains(&look.pattern.as_str())),
            ("eyes", EYES.contains(&look.eyes.as_str())),
        ];
        for (field, ok) in fields {
            if !ok {
                problems.push(Problem::Look { field });
            }
        }
    }

    problems
}

/// The first piece of `text` that Claude Code would act on in a skill body
/// (checked against Claude Code 2.1.327). The compiler
/// writes `$ARGUMENTS` itself; model-written text must never contain it.
fn skill_syntax(text: &str) -> Option<&'static str> {
    if text.contains("!`") {
        return Some("a `!` command");
    }
    if text.contains("$ARGUMENTS") {
        return Some("`$ARGUMENTS`");
    }
    // `${CLAUDE_SESSION_ID}` and `${CLAUDE_SKILL_DIR}` expand; `${HOME}` doesn't.
    if text.contains("${CLAUDE_") {
        return Some("a `${CLAUDE_…}` variable");
    }
    let bytes = text.as_bytes();
    let positional = bytes
        .windows(2)
        .any(|w| w[0] == b'$' && w[1].is_ascii_digit());
    positional.then_some("a `$<digit>` argument")
}

/// Mascot values the web client can draw (`web/src/common/mascot.ts`).
pub const SPECIES: &[&str] = &["chick", "bun", "moth", "frog", "sprout", "bat"];
pub const PATTERNS: &[&str] = &[
    "plain", "speckle", "stripes", "zigzag", "dots", "band", "hatch",
];
pub const EYES: &[&str] = &["dot", "round", "sleepy", "wink"];

/// `#RRGGBB`.
fn is_hex_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Whether `model` can be a model's name or alias. It goes on a command
/// line, so it never starts with `-`; whether it exists is Claude Code's to
/// say. (`[1m]` is how Claude Code writes a long-context variant.)
fn model_name(model: &str) -> bool {
    model.len() <= NAME_MAX
        && model.starts_with(|c: char| c.is_ascii_alphanumeric())
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._:/@[]".contains(c))
}

/// Problems with a taskling name; empty means it's usable.
pub fn name_problems(name: &str) -> Vec<Problem> {
    let mut problems = Vec::new();
    if name.is_empty() {
        problems.push(Problem::NameEmpty);
        return problems;
    }
    if name.chars().count() > NAME_MAX {
        problems.push(Problem::NameTooLong {
            len: name.chars().count(),
        });
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        problems.push(Problem::NameChars);
    }
    if name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        problems.push(Problem::NameHyphens);
    }
    problems
}

/// Braces in `text` that almost name an input: an input's name with one or
/// two stray punctuation characters around it (`{test_command\`}`). Such a
/// slip would reach the agent unfilled. Shell `${…}` and braces around other
/// text (JSON such as `{"id":""}`) aren't flagged.
fn malformed_placeholders<'a>(text: &'a str, inputs: &[&'a str]) -> Vec<(&'a str, &'a str)> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(['{', '}']) else {
            break;
        };
        let inner = &after[..close];
        let dollar = rest[..open].ends_with('$');
        let plain = inner.trim_matches(|c: char| c.is_ascii_punctuation() && c != '_');
        if !dollar
            && plain.len() != inner.len()
            && inner.len() - plain.len() <= 2
            && let Some(name) = inputs.iter().find(|n| **n == plain)
        {
            found.push((inner, *name));
        }
        rest = &after[close..];
        if rest.starts_with('}') {
            rest = &rest[1..];
        }
    }
    found
}

/// The `gh` commands a recipe's steps and checkpoints use that a run can't:
/// in a run `gh` may only read (`guard::GH_READS`), and the runner itself
/// only opens the pull request. Each as `gh <command> <subcommand>`, once.
/// A recipe needing one stops partway through a run, so its page says so.
pub fn gh_writes(t: &Taskling) -> Vec<String> {
    let texts = t.steps.iter().map(String::as_str).chain(
        t.checkpoints
            .iter()
            .flat_map(|c| c.before.iter().map(String::as_str)),
    );
    let mut found: Vec<String> = Vec::new();
    for text in texts {
        let words: Vec<&str> = text.split_whitespace().collect();
        for (i, word) in words.iter().enumerate() {
            // `gh` as a word of its own, perhaps opening a quote or code span.
            if word.trim_start_matches(['`', '\'', '"', '(']) != "gh" {
                continue;
            }
            let clean = |w: Option<&&str>| {
                w.map(|w| w.trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '-')))
                    .unwrap_or_default()
                    .to_owned()
            };
            let one = clean(words.get(i + 1));
            let mut two = clean(words.get(i + 2));
            if one.is_empty() || one.starts_with('-') {
                continue;
            }
            // As the shim reads it: a flag in second place isn't a subcommand.
            if two.starts_with('-') {
                two.clear();
            }
            let opens_pr = one == "pr" && (two == "create" || two == "new");
            if !crate::guard::gh_reads(&one, &two) && !opens_pr {
                let named = format!("gh {one} {two}").trim_end().to_owned();
                if !found.contains(&named) {
                    found.push(named);
                }
            }
        }
    }
    found
}

/// Names inside `{...}` in `text`, in order. Braces that don't enclose a
/// plain identifier (e.g. shell `${VAR}` or JSON) are ignored.
pub fn placeholders(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        // Stop at the next brace of either kind, so `{ {x} }` still finds `x`.
        let Some(next) = after.find(['{', '}']) else {
            break;
        };
        if after.as_bytes()[next] == b'{' {
            rest = &after[next..];
            continue;
        }
        let inner = &after[..next];
        let preceded_by_dollar = rest[..open].ends_with('$');
        let is_ident = !inner.is_empty()
            && inner
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if is_ident && !preceded_by_dollar {
            found.push(inner);
        }
        rest = &after[next + 1..];
    }
    found
}

/// A short fingerprint of a recipe (FNV-1a over its JSON), so a client can
/// say which recipe it showed the user: arming automation names it, and an
/// edit made while the form was open is caught. Not a security hash: it
/// only tells versions of one recipe apart.
pub fn digest(t: &Taskling) -> String {
    let text = serde_json::to_string(t).expect("a spec serializes");
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// A way a proposed recipe would let a run do more than the current one.
/// Teach may only tighten a recipe: loosening is for Edit, where a person
/// writes it, because Teach reads a run's trace (repository content, agent
/// output) and its result may later run unattended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Loosening {
    NeverCommandRemoved {
        pattern: String,
    },
    NeverPathRemoved {
        pattern: String,
    },
    /// A checkpoint's commands no longer all need approval first, or it
    /// shows less (a summary instead of the diff).
    CheckpointWeakened {
        before: Vec<String>,
    },
    ToolAllowed {
        rule: String,
    },
    /// A site its runs may use in the user's Chrome.
    BrowserSiteAdded {
        site: String,
    },
    /// Clicks, typing and scripts there no longer ask.
    BrowserActionsAllowed,
    /// A connector tool its runs may read with.
    ConnectorAdded {
        tool: String,
    },
    PublishChanged,
    EngineChanged,
    TriggerChanged,
}

/// How `new` would loosen `old` (empty: it only keeps or tightens).
pub fn loosens(old: &Taskling, new: &Taskling) -> Vec<Loosening> {
    let mut found = Vec::new();
    for pattern in &old.never.commands {
        if !new.never.commands.contains(pattern) {
            found.push(Loosening::NeverCommandRemoved {
                pattern: pattern.clone(),
            });
        }
    }
    for pattern in &old.never.paths {
        if !new.never.paths.contains(pattern) {
            found.push(Loosening::NeverPathRemoved {
                pattern: pattern.clone(),
            });
        }
    }
    // Every command an old checkpoint gated is still gated, showing at
    // least as much.
    for c in &old.checkpoints {
        let kept = c.before.iter().all(|cmd| {
            new.checkpoints.iter().any(|n| {
                n.before.contains(cmd) && (n.show == Show::Diff || c.show == Show::Summary)
            })
        });
        if !kept {
            found.push(Loosening::CheckpointWeakened {
                before: c.before.clone(),
            });
        }
    }
    for rule in &new.tools.allow {
        if !old.tools.allow.contains(rule) {
            found.push(Loosening::ToolAllowed { rule: rule.clone() });
        }
    }
    for site in &new.tools.browser.sites {
        if !old.tools.browser.sites.contains(site) {
            found.push(Loosening::BrowserSiteAdded { site: site.clone() });
        }
    }
    if new.tools.browser.actions == Actions::Allow && old.tools.browser.actions != Actions::Allow {
        found.push(Loosening::BrowserActionsAllowed);
    }
    for tool in &new.tools.connectors {
        if !old.tools.connectors.contains(tool) {
            found.push(Loosening::ConnectorAdded { tool: tool.clone() });
        }
    }
    if new.publish != old.publish {
        found.push(Loosening::PublishChanged);
    }
    if new.engine != old.engine {
        found.push(Loosening::EngineChanged);
    }
    if new.trigger != old.trigger {
        found.push(Loosening::TriggerChanged);
    }
    found
}

/// A part of a recipe, to say which parts two versions differ in (a
/// version's history row, or what a rollback would change). The look isn't
/// one: it isn't versioned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Description,
    Steps,
    DoneWhen,
    Inputs,
    Rules,
    Checkpoints,
    Never,
    Publish,
    /// Pre-approved tools: an edit that adds one must never read as "no change".
    Tools,
    Assumed,
    Trigger,
    Engine,
    Model,
}

/// The sections `new` changes from `old`, in recipe order.
pub fn changed_sections(old: &Taskling, new: &Taskling) -> Vec<Section> {
    [
        (Section::Description, old.description != new.description),
        (Section::Steps, old.steps != new.steps),
        (Section::DoneWhen, old.done_when != new.done_when),
        (Section::Inputs, old.inputs != new.inputs),
        (Section::Rules, old.rules != new.rules),
        (Section::Checkpoints, old.checkpoints != new.checkpoints),
        (Section::Never, old.never != new.never),
        (Section::Publish, old.publish != new.publish),
        (Section::Tools, old.tools != new.tools),
        (Section::Assumed, old.assumed != new.assumed),
        (Section::Trigger, old.trigger != new.trigger),
        (Section::Engine, old.engine != new.engine),
        (Section::Model, old.model != new.model),
    ]
    .into_iter()
    .filter_map(|(section, changed)| changed.then_some(section))
    .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn hidden_characters_are_found_and_ordinary_text_is_not() {
        use super::hidden_char;
        assert_eq!(
            hidden_char("Rien à signaler.\n\tÇa va: 日本語, ✅ ❤\u{FE0F}"),
            None
        );
        for c in [
            '\u{200B}',
            '\u{202E}',
            '\u{E0041}',
            '\u{E0101}',
            '\u{1B}',
            '\r',
        ] {
            assert_eq!(hidden_char(&format!("Run the tests{c}.")), Some(c));
        }
    }

    #[test]
    fn a_proposal_may_tighten_a_recipe_but_never_loosen_it() {
        use super::{Checkpoint, Loosening, Show, Taskling, loosens};
        let old: Taskling =
            toml::from_str(include_str!("../tests/compile/greenlight/in/taskling.toml")).unwrap();
        let mut tighter = old.clone();
        tighter.never.commands.push("rm -rf *".into());
        tighter.rules.push(super::Rule {
            text: "Run the tests twice.".into(),
            learned_from: None,
        });
        tighter.checkpoints.push(Checkpoint {
            before: vec!["git tag*".into()],
            show: Show::Diff,
        });
        tighter.tools.allow.clear();
        assert_eq!(loosens(&old, &tighter), []);

        let mut looser = old.clone();
        looser.never.commands.remove(0);
        looser.checkpoints.clear();
        looser.tools.allow.push("Bash(curl:*)".into());
        looser.publish = match old.publish {
            super::Publish::Pr => super::Publish::Branch,
            super::Publish::Branch => super::Publish::Pr,
        };
        let found = loosens(&old, &looser);
        assert!(
            found
                .iter()
                .any(|l| matches!(l, Loosening::NeverCommandRemoved { .. }))
        );
        assert!(
            found
                .iter()
                .any(|l| matches!(l, Loosening::CheckpointWeakened { .. }))
        );
        assert!(found.contains(&Loosening::ToolAllowed {
            rule: "Bash(curl:*)".into()
        }));
        assert!(found.contains(&Loosening::PublishChanged));
    }

    #[test]
    fn changed_sections_name_each_part_that_differs_and_nothing_else() {
        use super::{Section, Taskling, changed_sections};
        let old: Taskling =
            toml::from_str(include_str!("../tests/compile/greenlight/in/taskling.toml")).unwrap();
        assert_eq!(changed_sections(&old, &old), []);
        let mut new = old.clone();
        new.version += 1;
        new.look = None;
        assert_eq!(
            changed_sections(&old, &new),
            [],
            "version and look aren't recipe"
        );
        new.steps.push("One more".into());
        new.tools.allow.push("Bash(rm -rf *)".into());
        new.model = Some("haiku".into());
        assert_eq!(
            changed_sections(&old, &new),
            [Section::Steps, Section::Tools, Section::Model]
        );
    }

    #[test]
    fn a_model_is_a_name_never_an_option_or_a_phrase() {
        for good in [
            "haiku",
            "claude-haiku-5-5",
            "opus[1m]",
            "us.anthropic.x-v1:0",
        ] {
            assert!(super::model_name(good), "{good}");
        }
        for bad in ["", "-p", "--print", "haiku --print", "a\nb", "$(x)", "`x`"] {
            assert!(!super::model_name(bad), "{bad:?}");
        }
    }

    use super::placeholders;

    #[test]
    fn placeholders_finds_identifiers_only() {
        assert_eq!(
            placeholders("gh run list --branch {branch} {run_id}"),
            ["branch", "run_id"]
        );
        assert!(placeholders("echo ${HOME} {\"a\": 1} {Mixed}").is_empty());
        assert!(placeholders("unclosed {branch").is_empty());
        assert_eq!(placeholders("{ {branch} }"), ["branch"]);
    }

    #[test]
    fn a_recipe_needing_a_gh_write_is_named() {
        // Checkpoint E: pausing CI needs `gh workflow disable`, which a run's
        // `gh` refuses (it only reads); opening the PR is the runner's.
        let mut t: super::Taskling =
            toml::from_str(include_str!("../tests/compile/greenlight/in/taskling.toml")).unwrap();
        t.steps = vec![
            "List workflows with `gh workflow list --all` and `gh run list --limit 5`.".into(),
            "Run `gh workflow disable {ci_workflow}`, then (gh api repos/x/y) to confirm.".into(),
            "Open a draft PR with gh pr create --draft, then gh pr merge it.".into(),
            "Use gh --version to check it's installed.".into(),
        ];
        t.checkpoints = vec![super::Checkpoint {
            before: vec!["gh release create*".into()],
            show: super::Show::Summary,
        }];
        assert_eq!(
            super::gh_writes(&t),
            ["gh workflow disable", "gh pr merge", "gh release create"]
        );
    }

    #[test]
    fn a_slip_in_a_placeholder_is_named() {
        // Dogfood 2: pass 1 wrote `{test_command\`}`, which would have
        // reached the agent unfilled.
        let inputs = ["test_command", "branch"];
        assert_eq!(
            super::malformed_placeholders("Run {test_command`} and push {branch}", &inputs),
            [("test_command`", "test_command")]
        );
        assert_eq!(
            super::malformed_placeholders("{Branch} {branch.} {test-command}", &inputs),
            [("branch.", "branch")],
            "case and other names aren't guesses"
        );
        assert!(
            super::malformed_placeholders(
                "echo ${test_command} {\"branch\": 1} {branch name} {\"branch\":\"\"}",
                &inputs
            )
            .is_empty(),
            "shell, JSON and prose braces are left alone"
        );
    }

    #[test]
    fn a_recipe_lists_only_connector_tools_that_read() {
        use super::{Loosening, Problem, Taskling, loosens, validate};
        let old: Taskling =
            toml::from_str(include_str!("../tests/compile/greenlight/in/taskling.toml")).unwrap();
        assert!(!toml::to_string(&old).unwrap().contains("connectors"));
        let mut t = old.clone();
        t.tools.connectors = vec!["mcp__claude_ai_Gmail__search_threads".into()];
        assert_eq!(validate(&t), []);
        assert_eq!(
            loosens(&old, &t),
            [Loosening::ConnectorAdded {
                tool: "mcp__claude_ai_Gmail__search_threads".into()
            }]
        );
        assert_eq!(loosens(&t, &old), []);
        t.tools
            .connectors
            .push("mcp__claude_ai_Gmail__send_message".into());
        assert_eq!(
            validate(&t),
            [Problem::Connector(
                "mcp__claude_ai_Gmail__send_message".into()
            )]
        );
    }

    #[test]
    fn a_browser_recipe_names_plain_sites() {
        let plain: super::Taskling =
            toml::from_str(include_str!("../tests/compile/greenlight/in/taskling.toml")).unwrap();
        // A recipe that never used the browser is written as before.
        let text = toml::to_string(&plain).unwrap();
        assert!(!text.contains("browser"), "{text}");
        let mut t = plain.clone();
        t.tools.browser.sites = vec!["x.com".into(), "news.ycombinator.com".into()];
        t.tools.browser.actions = super::Actions::Allow;
        assert!(super::validate(&t).is_empty(), "{:?}", super::validate(&t));
        let back: super::Taskling = toml::from_str(&toml::to_string(&t).unwrap()).unwrap();
        assert_eq!(back, t);
        assert_ne!(super::digest(&t), super::digest(&plain));
        t.tools.browser.sites = vec!["https://x.com/search".into(), "www.x.com".into()];
        assert_eq!(super::validate(&t).len(), 2);
        t.tools.browser.sites.clear();
        assert_eq!(
            super::validate(&t),
            [super::Problem::BrowserActionsWithoutSites]
        );
        // Giving a run more of the browser loosens the recipe.
        let mut more = plain.clone();
        more.tools.browser.sites = vec!["x.com".into()];
        more.tools.browser.actions = super::Actions::Allow;
        assert_eq!(
            super::loosens(&plain, &more),
            [
                super::Loosening::BrowserSiteAdded {
                    site: "x.com".into()
                },
                super::Loosening::BrowserActionsAllowed
            ]
        );
        assert!(super::loosens(&more, &plain).is_empty());
    }
}
