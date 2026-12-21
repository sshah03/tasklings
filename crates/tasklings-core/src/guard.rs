//! What a run's agent may do, decided before each tool call.
//!
//! The guard is advisory: Claude Code lets a tool run when a hook times out,
//! and a script or `make` hides the commands inside it. What is enforced is
//! done by the runner itself (publishing, and `never.paths` inside the repo,
//! checked on the diff). So the guard says "deny" or "ask", never "allow",
//! and asks whenever it doesn't understand.
//!
//! Decoding the `PreToolUse` hook input lives here (pinned by
//! `fixtures/claude-<version>/pre-tool-use/`); the binary only reads files
//! and prints what `Decision::hook_output` returns.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::browser::{self, Kind};
use crate::command::{self, Match, Pattern, Simple, Word};
use crate::connector;
use crate::spec::{Actions, Taskling};

/// A snapshot of one run's rules, taken when the run starts, so editing the
/// taskling mid-run changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// The Tasklings home, absolute: off limits to the agent.
    pub home: String,
    /// The user's home, absolute, for `~` in `never.paths`.
    pub user_home: String,
    /// The run's worktree, or a folder run's folder, absolute; relative
    /// `never.paths` start here.
    pub root: String,
    /// A folder run's own output folder, absolute: writes anywhere else ask.
    /// Absent for a repository run, whose policy is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_root: Option<String>,
    /// Commands the agent must not run: denied.
    pub never_commands: Vec<String>,
    /// Path globs the agent must not write: denied.
    pub never_paths: Vec<String>,
    /// Commands that need the user first: Claude Code's permission prompt.
    pub ask_before: Vec<String>,
    /// Started by a schedule or a CI failure: nobody is there to answer, so
    /// what a run would ask about for a tool it wasn't given is refused
    /// instead (the agent hears why and carries on).
    #[serde(default)]
    pub unattended: bool,
    /// Sites the run's browser may go to (`tools.browser.sites`); empty
    /// when it has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browser_sites: Vec<String>,
    /// Whether clicks, typing and scripts in those pages pass or ask.
    #[serde(default)]
    pub browser_actions: Actions,
    /// The connector tools the run may read with (`tools.connectors`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connectors: Vec<String>,
}

impl Policy {
    /// The `never.paths` glob that denies every write a folder run of
    /// `name` makes in `dir`, if one does: it writes in a new folder there,
    /// `<name>-<YYYY-MM-DD-HHMM>`, and couldn't write anything.
    pub fn never_covers(&self, dir: &str, name: &str) -> Option<&str> {
        // A file name no glob picks out by itself: one that matches it
        // matches any file there.
        let any = format!(
            "{}/{name}-0000-00-00-0000/tasklings-any-file",
            dir.trim_end_matches('/')
        );
        self.never_paths
            .iter()
            .find(|glob| path_matches(self, glob, &any))
            .map(String::as_str)
    }

    pub fn for_run(
        t: &Taskling,
        home: &str,
        user_home: &str,
        root: &str,
        unattended: bool,
    ) -> Policy {
        Policy {
            home: home.to_owned(),
            user_home: user_home.to_owned(),
            root: root.to_owned(),
            never_commands: t.never.commands.clone(),
            never_paths: t.never.paths.clone(),
            ask_before: t
                .checkpoints
                .iter()
                .flat_map(|c| c.before.clone())
                .collect(),
            unattended,
            write_root: None,
            browser_sites: t.tools.browser.sites.clone(),
            browser_actions: t.tools.browser.actions,
            connectors: t.tools.connectors.clone(),
        }
    }
}

/// Commands only the runner performs, after the user approves the commit.
/// (`gh pr new` is `gh pr create`.) The `gh` shim and `pushInsteadOf` in
/// the run's environment stop the ones this list misses.
const PUBLISHING: &[&str] = &[
    "git push*",
    "git subtree push*",
    "git send-pack*",
    "jj git push*",
    "gh pr create*",
    "gh pr new*",
    "gh pr merge*",
    "gh pr close*",
];

/// The `gh` commands a run may use: they only read (the run's `gh` shim is
/// generated from this). A word alone is a command with no subcommand; one
/// ending in ` *` takes any (`api` is limited to GET by the shim itself).
pub const GH_READS: &[&str] = &[
    "auth status",
    "status",
    "run list",
    "run view",
    "run watch",
    "run download",
    "pr list",
    "pr view",
    "pr diff",
    "pr checks",
    "pr status",
    "issue list",
    "issue view",
    "issue status",
    "repo view",
    "repo list",
    "release list",
    "release view",
    "release download",
    "workflow list",
    "workflow view",
    "search *",
    "label list",
    "cache list",
    "gist list",
    "gist view",
    "api *",
];

/// Whether `gh <one> <two>` is a read a run may do.
pub fn gh_reads(one: &str, two: &str) -> bool {
    GH_READS.iter().any(|read| match read.split_once(' ') {
        Some((first, "*")) => first == one,
        Some((first, second)) => first == one && second == two,
        None => *read == one,
    })
}

/// Whether a spec pattern names a publishing command, which in a run only
/// the runner performs.
pub fn publishes(pattern: &str) -> bool {
    Pattern::from_spec(pattern).is_some_and(|p| {
        PUBLISHING
            .iter()
            .filter_map(|text| Pattern::from_spec(text))
            .any(|publishing| p.overlaps(&publishing))
    })
}

/// Commands that could redirect where the runner publishes.
const ALWAYS_ASK: &[&str] = &["git remote set-url*", "git remote add*"];

/// Commands that change software for the whole Mac, not the run's folder or
/// repository: a run that finds a tool missing reaches for them (one ran
/// `brew install node`), and auto mode lets them through. Always asked; with
/// nobody watching, refused. `sudo` itself is asked for in `simple_command`
/// (`unwrap` peels it off). `python3 -m pip install` is caught by `pip
/// install*` on its later words; a `-m pip` pattern would also catch
/// `-m unittest`, whose arity it can't know.
const SYSTEM_WIDE: &[&str] = &[
    "brew install*",
    "brew reinstall*",
    "brew upgrade*",
    "brew uninstall*",
    "brew remove*",
    "brew rm*",
    "brew untap*",
    "brew update*",
    "brew link*",
    "brew unlink*",
    "brew services start*",
    "brew services restart*",
    "brew services run*",
    "brew bundle*",
    "brew cleanup*",
    "brew autoremove*",
    "port install*",
    "port upgrade*",
    "port uninstall*",
    "mas install*",
    "mas upgrade*",
    "softwareupdate*",
    "installer*",
    "xcode-select --install*",
    "npm install -g*",
    "npm install --global*",
    "npm install --location=global*",
    "npm i -g*",
    "npm i --global*",
    "npm i --location=global*",
    "npm add -g*",
    "npm add --global*",
    "npm uninstall -g*",
    "npm uninstall --global*",
    "npm rm -g*",
    "npm remove -g*",
    "npm update -g*",
    "npm link*",
    "pnpm add -g*",
    "pnpm add --global*",
    "pnpm install -g*",
    "pnpm i -g*",
    "yarn global*",
    "bun add -g*",
    "bun add --global*",
    "bun install -g*",
    "bun i -g*",
    "deno install -g*",
    "deno install --global*",
    "pip install*",
    "pip3 install*",
    "pip uninstall*",
    "pip3 uninstall*",
    "pipx install*",
    "uv tool install*",
    "uv python install*",
    "conda install*",
    "conda create*",
    "mamba install*",
    "gem install*",
    "gem update*",
    "cargo install*",
    "go install*",
    "rustup install*",
    "rustup toolchain install*",
    "rustup default*",
    "rustup update*",
    "fnm install*",
    "fnm default*",
    "nvm install*",
    "nvm alias*",
    "volta install*",
    "corepack enable*",
    "asdf install*",
    "asdf global*",
    "mise install*",
    "mise use -g*",
    "mise use --global*",
    "pyenv install*",
    "pyenv global*",
];

/// Commands that change the directory later relative paths resolve from.
const CHANGES_DIRECTORY: &[&str] = &["cd", "pushd", "popd"];

/// Tools that write the file named in their input.
const WRITE_TOOLS: &[&str] = &["Write", "Edit", "MultiEdit", "NotebookEdit"];
/// Tools that read the file or folder named in their input.
const READ_TOOLS: &[&str] = &["Read", "Glob", "Grep", "LS", "NotebookRead"];

/// One tool call, as the `PreToolUse` hook describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub tool: String,
    pub input: Value,
    pub cwd: String,
    /// The tool is one of the user's claude.ai connectors', as Claude Code
    /// says it (not just named like one).
    pub connector: bool,
}

impl ToolCall {
    /// `None` when the input isn't a `PreToolUse` event: the caller asks.
    pub fn from_hook(event: &Value) -> Option<ToolCall> {
        if event["hook_event_name"] != "PreToolUse" {
            return None;
        }
        Some(ToolCall {
            tool: event["tool_name"].as_str()?.to_owned(),
            input: event.get("tool_input")?.clone(),
            cwd: event["cwd"].as_str()?.to_owned(),
            connector: event["mcp_server"]["source"] == connector::SOURCE,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Pass,
    Ask(String),
    Deny(String),
    /// An ask in a run nobody is watching: denied, and recorded in the
    /// run's trace (`trace::refused_line`) so the run isn't clean.
    Refused(String),
}

impl Decision {
    /// What the hook prints: nothing to pass (Claude Code's own rules
    /// decide), or a `permissionDecision`. Never "allow".
    pub fn hook_output(&self) -> Option<String> {
        let (decision, reason) = match self {
            Decision::Pass => return None,
            Decision::Ask(reason) => ("ask", reason),
            Decision::Deny(reason) | Decision::Refused(reason) => ("deny", reason),
        };
        Some(
            json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": decision,
                    "permissionDecisionReason": format!("Tasklings: {reason}"),
                }
            })
            .to_string(),
        )
    }

    /// Deny beats a refused ask beats ask beats pass; the first reason of
    /// the strongest wins.
    fn and(self, other: Decision) -> Decision {
        let rank = |d: &Decision| match d {
            Decision::Pass => 0,
            Decision::Ask(_) => 1,
            Decision::Refused(_) => 2,
            Decision::Deny(_) => 3,
        };
        if rank(&other) > rank(&self) {
            other
        } else {
            self
        }
    }
}

/// The one MCP tool every run has: its checkpoint, on Tasklings' own server.
/// Only this exact name passes, not anything that starts like it.
const CHECKPOINT_TOOL: &str = "mcp__tasklings__checkpoint";

/// What the guard says about one tool call. In a run nobody is watching
/// (a schedule or CI started it), anything it would ask about is refused
/// instead, so the run never waits on a prompt; that happens here, once.
pub fn decide(policy: &Policy, call: &ToolCall) -> Decision {
    unattended(policy, decide_call(policy, call))
}

/// `decision`, with an ask turned into a refusal when nobody can answer.
pub fn unattended(policy: &Policy, decision: Decision) -> Decision {
    match decision {
        Decision::Ask(why) if policy.unattended => Decision::Refused(format!(
            "{why}; this run started on its own and nobody can answer, so it's refused. Skip this step and say so when you finish"
        )),
        other => other,
    }
}

fn decide_call(policy: &Policy, call: &ToolCall) -> Decision {
    let tool = call.tool.as_str();
    if let Some(name) = tool.strip_prefix(browser::TOOLS) {
        return in_browser(policy, name, &call.input);
    }
    // A connector tool the recipe reads with.
    if call.connector && connector::reads(tool) && policy.connectors.iter().any(|t| t == tool) {
        return Decision::Pass;
    }
    // Any other MCP tool: another of a connector's, or a plugin's. Before the command check,
    // so a tool that happens to take a `command` isn't read as Bash.
    if tool.starts_with("mcp__") && tool != CHECKPOINT_TOOL {
        return Decision::Ask(format!("{tool} isn't one of this taskling's tools"));
    }
    // Bash, and any other tool that runs a command line.
    if let Some(command) = call.input["command"].as_str() {
        return bash(policy, &call.cwd, command);
    }
    if tool == "Bash" {
        return Decision::Ask("a Bash call without a command".into());
    }
    let path = ["file_path", "notebook_path", "path"]
        .iter()
        .find_map(|key| call.input[key].as_str());
    if WRITE_TOOLS.contains(&tool) {
        return match path {
            Some(path) => write(policy, &call.cwd, &Word::Lit(path.to_owned()), false),
            None => Decision::Ask(format!("a {tool} call without a path")),
        };
    }
    if READ_TOOLS.contains(&tool) {
        // Glob and Grep take a pattern relative to their path, or absolute.
        let base = resolve(&call.cwd, path.unwrap_or("."));
        let mut reads = vec![base.clone()];
        for key in ["pattern", "glob"] {
            if let Some(pattern) = call.input[key].as_str() {
                reads.push(resolve(&base, pattern));
            }
        }
        if reads.iter().any(|p| is_under(p, &policy.home)) {
            return Decision::Deny(own_files());
        }
        // Glob and Grep walk from their path, or from a pattern's fixed start.
        if tool == "Glob" || tool == "Grep" {
            let mut roots = vec![base.clone()];
            if tool == "Glob"
                && let Some(pattern) = call.input["pattern"].as_str()
            {
                roots.push(fixed_start(&resolve(&base, pattern)));
            }
            if let Some(dir) = roots.iter().find(|d| walks_private(policy, d)) {
                return Decision::Ask(walk_why(policy, dir));
            }
        }
    }
    Decision::Pass
}

/// Folders in the user's home that macOS guards: it asks the user before an
/// app reads them, and the app it names is Tasklings. Photos, iCloud Drive,
/// Mail, Messages, Contacts and Calendars are in `Pictures` and `Library`.
const PRIVATE_FOLDERS: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Library",
    "Movies",
    "Music",
    "Pictures",
];

/// Programs that read every file under the folders they're given. `grep`
/// does with `-r`/`-R`, `ls` with `-R`.
const WALKERS: &[&str] = &["find", "fd", "rg", "ag", "du", "tree"];
const GREPS: &[&str] = &["grep", "egrep", "fgrep"];

/// Whether a search from `dir` reaches into a folder macOS guards, or
/// another disk: it would read the user's photos, mail and iCloud files
/// wholesale, and macOS would ask on Tasklings' behalf. A search inside the
/// run's own folder is its business.
fn walks_private(policy: &Policy, dir: &str) -> bool {
    if is_under(dir, &policy.root) {
        return false;
    }
    is_under(dir, "/Volumes")
        || PRIVATE_FOLDERS
            .iter()
            .map(|f| format!("{}/{f}", policy.user_home))
            .chain(std::iter::once("/Volumes".to_owned()))
            .any(|private| is_under(&private, dir))
}

fn walk_why(policy: &Policy, dir: &str) -> String {
    let shown = match dir.strip_prefix(policy.user_home.as_str()) {
        Some("") => "your whole home folder".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => dir.to_owned(),
    };
    format!(
        "searches {shown}: macOS would ask you before it reads private folders (Photos, iCloud Drive, Documents, other disks…). Search the run's own folder, or a narrower one"
    )
}

/// A glob's directories before its first wildcard: where a walk starts.
fn fixed_start(pattern: &str) -> String {
    let mut fixed: Vec<&str> = Vec::new();
    for part in pattern.split('/') {
        if part.contains(['*', '?', '[', '{']) {
            break;
        }
        fixed.push(part);
    }
    match fixed.join("/") {
        dir if dir.is_empty() => "/".into(),
        dir => dir,
    }
}

/// Where a `cd` surely goes, when that's known: the shell's own `cd`
/// (written plainly: `env cd`, `nice cd` and `/usr/bin/cd` run a program
/// that moves nothing) to a path written out from `/`, `./`, `../` or `~/`
/// (a bare name may go wherever CDPATH says; `-` and `+N` go back through
/// the directory stack).
fn followable_cd(policy: &Policy, simple: &Simple) -> Option<String> {
    let [Word::Lit(cd), dir] = simple.words.as_slice() else {
        return None;
    };
    let path = known_path(policy, dir)?;
    let explicit = path.starts_with('/')
        || [".", ".."].contains(&path.as_str())
        || path.starts_with("./")
        || path.starts_with("../");
    (cd == "cd" && explicit).then_some(path)
}

/// A word naming a path, when it can be known now: a literal, or the user's
/// home (`~`, `$HOME`) and something plain under it.
fn known_path(policy: &Policy, word: &Word) -> Option<String> {
    let raw = match word {
        Word::Lit(text) => return Some(text.clone()),
        Word::Unknown(raw) => raw.trim_matches('"'),
    };
    let rest = ["~", "$HOME", "${HOME}"]
        .iter()
        .find_map(|home| raw.strip_prefix(home))?;
    if rest.is_empty() {
        return Some(policy.user_home.clone());
    }
    let rest = rest.strip_prefix('/')?;
    (!rest.contains(['$', '`', '"', '\'', '*', '?', '[', '{', '\\']))
        .then(|| format!("{}/{rest}", policy.user_home))
}

/// A command that searches a folder macOS guards (`find ~`, `rg x ~/`,
/// `grep -r x /Users/me`): asks, as Glob and Grep do.
fn walks(policy: &Policy, cwd: &str, words: &[Word], moved: bool) -> Decision {
    let Some(program) = words.first().and_then(command::program_name) else {
        return Decision::Pass;
    };
    let flag = |letters: &[char]| {
        words[1..].iter().any(|w| {
            lit(w).is_some_and(|t| {
                t == "--recursive"
                    || t == "--dereference-recursive"
                    || (t.starts_with('-') && !t.starts_with("--") && t.contains(letters))
            })
        })
    };
    let walking = WALKERS.contains(&program)
        || (GREPS.contains(&program) && flag(&['r', 'R']))
        || (program == "ls" && flag(&['R']));
    if !walking {
        return Decision::Pass;
    }
    for word in &words[1..] {
        let Some(path) = known_path(policy, word) else {
            continue;
        };
        if path.starts_with('-') || (moved && !path.starts_with('/')) {
            continue;
        }
        let dir = resolve(cwd, &path);
        if walks_private(policy, &dir) {
            return Decision::Ask(walk_why(policy, &dir));
        }
    }
    Decision::Pass
}

/// A Claude in Chrome call. Reads pass; going somewhere passes on the
/// recipe's sites; an action passes only where the recipe allows them.
/// (Claude Code's own permission rules decide what passes: a run's settings
/// allow these tools only for a recipe with sites.)
fn in_browser(policy: &Policy, name: &str, input: &Value) -> Decision {
    if policy.browser_sites.is_empty() {
        return Decision::Ask("this taskling wasn't given your browser".into());
    }
    match browser::kind(name, input) {
        // As strict as its strictest step.
        Kind::Batch(Some(steps)) => steps
            .iter()
            .map(|step| browser_step(policy, "a step in this batch", step))
            .fold(Decision::Pass, Decision::and),
        Kind::Batch(None) => Decision::Ask(
            "a batch of browser steps that can't be read one by one (or holds another batch)"
                .into(),
        ),
        one => browser_step(policy, name, &one),
    }
}

/// One browser step: a call, or a step in a batch (`name` says which).
fn browser_step(policy: &Policy, name: &str, kind: &Kind) -> Decision {
    match kind {
        Kind::Read => Decision::Pass,
        Kind::Go(Some(site)) if browser::on(&policy.browser_sites, site) => Decision::Pass,
        Kind::Go(Some(site)) => Decision::Ask(format!(
            "going to {site}, which isn't one of this taskling's sites ({})",
            policy.browser_sites.join(", ")
        )),
        Kind::Go(None) => Decision::Ask("going to an address without a site".into()),
        Kind::Act if policy.browser_actions == Actions::Allow => Decision::Pass,
        Kind::Act => Decision::Ask(format!(
            "{name} acts in your browser, and this taskling asks first"
        )),
        Kind::Batch(_) => unreachable!("a batch's steps are never batches"),
    }
}

fn own_files() -> String {
    "Tasklings' own files are off limits inside a run".into()
}

/// Whether `text` names the Tasklings home: its absolute path, or (when it
/// is inside the user's home) `~/.tasklings`, `$HOME/.tasklings` or a bare
/// `.tasklings` path component. Before any parsing, so an opaque command
/// can't hide it.
fn mentions_home(policy: &Policy, text: &str) -> bool {
    let mut names = vec![policy.home.clone()];
    if let Some(rest) = policy
        .home
        .strip_prefix(policy.user_home.as_str())
        .and_then(|r| r.strip_prefix('/'))
    {
        names.push(rest.to_owned());
    }
    names.iter().any(|name| mentions_path(text, name))
}

/// `name` in `text` as a whole path: nothing of a longer name around it.
fn mentions_path(text: &str, name: &str) -> bool {
    let ends_name =
        |c: Option<char>| c.is_none_or(|c| c == '/' || !(c.is_alphanumeric() || "._-".contains(c)));
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        (name.starts_with('/') || ends_name(before)) && ends_name(after)
    })
}

fn bash(policy: &Policy, cwd: &str, command: &str) -> Decision {
    if mentions_home(policy, command) {
        return Decision::Deny(own_files());
    }
    let parsed = command::parse(command);
    let mut decision = Decision::Pass;
    // Where relative paths resolve: the hook's `cwd`, or the folder a
    // leading `cd` went to (`cd out && curl -o page.html …`). `moved`:
    // somewhere not known, so relative writes ask.
    let mut here = cwd.to_owned();
    let mut moved = false;
    // Only `cd`s so far, each followed: the next one can be followed too.
    let mut leading = true;
    // A `cd` was followed: true only while each command is joined by `&&`
    // (after `;`, `||`, `&` or a newline, the `cd` may have failed, or run
    // in the background).
    let mut followed = false;
    let plain = !parsed.compound && !parsed.defines_function && parsed.opaque.is_none();
    for simple in &parsed.commands {
        decision = decision.and(simple_command(policy, &here, simple, moved));
        let words = command::unwrap(&simple.words).unwrap_or_default();
        let program = words.first().and_then(command::program_name);
        if program.is_some_and(|p| CHANGES_DIRECTORY.contains(&p)) {
            match followable_cd(policy, simple) {
                Some(dir) if plain && leading && simple.top && simple.and_next && !moved => {
                    here = resolve(&here, &dir);
                    followed = true;
                }
                _ => {
                    moved = true;
                    leading = false;
                }
            }
        } else {
            leading = false;
            if followed && !simple.and_next {
                // Any command, nested or piped too: asking more is safe.
                moved = true;
            }
        }
    }
    if let Some(why) = parsed.opaque {
        decision = decision.and(Decision::Ask(format!("can't check this command ({why})")));
    }
    decision
}

/// `moved`: an earlier command changed directory, so relative paths no
/// longer resolve against the hook's `cwd`.
fn simple_command(policy: &Policy, cwd: &str, simple: &Simple, moved: bool) -> Decision {
    let mut decision = Decision::Pass;
    for target in &simple.writes {
        decision = decision.and(write(policy, cwd, target, moved));
    }
    let words = match command::unwrap(&simple.words) {
        Ok(words) => words,
        Err(why) => return decision.and(Decision::Ask(why.0)),
    };
    // A folder run also checks what common commands write by name.
    if policy.write_root.is_some() {
        for target in written_by(words) {
            decision = decision.and(write(policy, cwd, &target, moved));
        }
    }
    let Some(first) = words.first() else {
        return decision;
    };
    if command::program_name(first) == Some("tasklings") {
        return Decision::Deny("the agent can't run tasklings itself".into());
    }
    let publishing = check(words, PUBLISHING.iter().copied(), |_| {
        Decision::Deny(match policy.write_root {
            Some(_) => "this run works in a folder and publishes nothing; leave the work in its folder".into(),
            None => "Tasklings pushes and opens the pull request itself, after the user approves: commit your work, then call the checkpoint tool".into(),
        })
    });
    let remotes = check(words, ALWAYS_ASK.iter().copied(), |text| {
        Decision::Ask(format!("`{text}` changes where Tasklings publishes"))
    });
    let system = check(words, SYSTEM_WIDE.iter().copied(), |text| {
        Decision::Ask(format!(
            "`{text}` changes software for the whole Mac, not just this run"
        ))
    })
    .and(match simple.words.first().and_then(command::program_name) {
        Some("sudo") => Decision::Ask("`sudo` runs as the Mac's administrator".into()),
        _ => Decision::Pass,
    })
    // `pip3.12 install`: a pattern names one program.
    .and(match words.iter().map(lit).collect::<Vec<_>>().as_slice() {
        [Some(pip), Some("install" | "uninstall"), ..]
            if command::program_name(&words[0]).is_some_and(|p| {
                p.strip_prefix("pip").is_some_and(|v| {
                    !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.')
                })
            }) && !pip.is_empty() =>
        {
            Decision::Ask(format!(
                "`{pip} install` changes software for the whole Mac, not just this run"
            ))
        }
        _ => Decision::Pass,
    });
    let never = check(
        words,
        policy.never_commands.iter().map(String::as_str),
        |text| Decision::Deny(format!("this taskling never runs `{text}`")),
    );
    let before = check(
        words,
        policy.ask_before.iter().map(String::as_str),
        |text| Decision::Ask(format!("this taskling checks in before `{text}`")),
    );
    decision
        .and(publishing)
        .and(remotes)
        .and(system)
        .and(never)
        .and(before)
        .and(walks(policy, cwd, words, moved))
}

/// A word's text, when it's known now.
fn lit(word: &Word) -> Option<&str> {
    match word {
        Word::Lit(text) => Some(text.as_str()),
        Word::Unknown(_) => None,
    }
}

/// git's subcommand: the first word that isn't an option or the value of one
/// of git's own valued options (`-C <dir>`, `-c <name=value>`).
fn git_subcommand(args: &[Word]) -> Option<&str> {
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let text = lit(word)?;
        match text {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" => {
                words.next();
            }
            _ if text.starts_with('-') => {}
            _ => return Some(text),
        }
    }
    None
}

/// The files a common command writes, by name: checked in a folder run like
/// a redirect. A closed list; other commands' writes aren't seen (the page
/// says so). A directory something writes into stands as `<dir>/x`. An
/// operand that might be an option's value is counted as written: asking
/// too often is safe.
fn written_by(words: &[Word]) -> Vec<Word> {
    let Some(program) = words.first().and_then(command::program_name) else {
        return Vec::new();
    };
    let args = &words[1..];
    // An option and its value, as `-o x`, `-ox` (short) or `--output=x`.
    let valued = |shorts: &[char], longs: &[&str]| -> Vec<Word> {
        let mut found = Vec::new();
        for (i, word) in args.iter().enumerate() {
            let Some(text) = lit(word) else { continue };
            if text == "--" {
                break;
            }
            if let Some(long) = text.strip_prefix("--") {
                for name in longs {
                    if long == *name {
                        found.extend(args.get(i + 1).cloned());
                    } else if let Some(value) = long.strip_prefix(&format!("{name}=")) {
                        found.push(Word::Lit(value.to_owned()));
                    }
                }
            } else if let Some(cluster) = text.strip_prefix('-')
                && let Some(at) = cluster.find(|c| shorts.contains(&c))
            {
                let rest = &cluster[at + 1..];
                if rest.is_empty() {
                    found.extend(args.get(i + 1).cloned());
                } else {
                    found.push(Word::Lit(rest.to_owned()));
                }
            }
        }
        found
    };
    // Operands: words that aren't options (everything after `--`).
    let operands = || -> Vec<Word> {
        let mut found = Vec::new();
        let mut ended = false;
        for word in args {
            match lit(word) {
                Some("--") if !ended => ended = true,
                Some(text) if !ended && text.starts_with('-') && text != "-" => {}
                Some("") => {}
                _ => found.push(word.clone()),
            }
        }
        found
    };
    let has = |shorts: &[char], longs: &[&str]| {
        args.iter().filter_map(lit).any(|t| {
            t.strip_prefix("--").map_or_else(
                || {
                    t.strip_prefix('-')
                        .is_some_and(|c| c.chars().any(|c| shorts.contains(&c)))
                },
                |long| {
                    longs
                        .iter()
                        .any(|l| long == *l || long.starts_with(&format!("{l}=")))
                },
            )
        })
    };
    let inside = |dir: Word| match dir {
        Word::Lit(d) => Word::Lit(format!("{d}/x")),
        Word::Unknown(d) => Word::Unknown(format!("{d}/x")),
    };
    let here = || Word::Lit("./x".into());
    // Standard output, not a file.
    let not_stdout = |w: &Word| lit(w) != Some("-");
    // Files it changes that no operand names (`xargs rm`, whose names come
    // on its input once `xargs` is peeled): where isn't known, so it asks.
    let named_or_unknown = |found: Vec<Word>| {
        if found.is_empty() {
            vec![Word::Unknown("files named on its input".into())]
        } else {
            found
        }
    };
    let mut written: Vec<Word> = match program {
        // Each named file is changed or made.
        "rm" | "rmdir" | "unlink" | "mv" | "truncate" | "shred" | "trash" => {
            named_or_unknown(operands())
        }
        // They replace the file they name, unless they only write to standard
        // output, list or test.
        "gzip" | "gunzip" | "bzip2" | "bunzip2" | "xz" | "unxz" | "zstd" => {
            if has(&['c', 'l', 't'], &["stdout", "to-stdout", "list", "test"]) {
                Vec::new()
            } else {
                named_or_unknown(operands())
            }
        }
        "touch" | "mkdir" | "tee" => operands(),
        // The mode or owner is among the operands: counting it as a file only
        // asks more.
        "chmod" | "chown" | "chgrp" => named_or_unknown(operands()),
        "sort" => valued(&['o'], &["output"]),
        // `-delete` deletes what it finds under its starting folders (the
        // operands before its expression; `.` when none), and `-fprint` and
        // the like write their file. (`-exec` is read as the command it runs.)
        "find" => {
            let mut files: Vec<Word> = args
                .windows(2)
                .filter(|pair| {
                    lit(&pair[0])
                        .is_some_and(|t| matches!(t, "-fprint" | "-fprint0" | "-fprintf" | "-fls"))
                })
                .map(|pair| pair[1].clone())
                .collect();
            if args.iter().filter_map(lit).any(|t| t == "-delete") {
                let starts: Vec<Word> = args
                    .iter()
                    .take_while(|w| {
                        lit(w).is_none_or(|t| !t.starts_with('-') && !matches!(t, "(" | "!"))
                    })
                    .cloned()
                    .collect();
                if starts.is_empty() {
                    files.push(here());
                } else {
                    files.extend(starts.into_iter().map(inside));
                }
            }
            files
        }
        // Deletes files in its working tree (wherever `-C` points: asking
        // about here is the safe side of not knowing).
        "git"
            if git_subcommand(args).is_some_and(|sub| {
                matches!(
                    sub,
                    "clean" | "rm" | "mv" | "checkout" | "restore" | "reset" | "stash"
                )
            }) =>
        {
            vec![here()]
        }
        // The last operand, or `-t <dir>`.
        // `--remove-source-files` deletes what it copied.
        "rsync" if has(&[], &["remove-source-files"]) => named_or_unknown(operands()),
        "cp" | "ln" | "install" | "rsync" => {
            let target = valued(&['t'], &["target-directory"]);
            if target.is_empty() {
                let all = operands();
                if has(&['d'], &["directory"]) && program == "install" {
                    all
                } else {
                    all.into_iter().rev().take(1).collect()
                }
            } else {
                target.into_iter().map(inside).collect()
            }
        }
        "curl" => {
            let mut files = valued(&['o', 'c', 'D'], &["output", "cookie-jar", "dump-header"]);
            if has(&['O'], &["remote-name", "remote-name-all"]) {
                let dir = valued(&[], &["output-dir"]);
                files.push(dir.into_iter().next().map_or_else(here, inside));
            }
            files
        }
        "wget" => {
            let named = valued(&['O'], &["output-document"]);
            if named.is_empty() {
                let dir = valued(&['P'], &["directory-prefix"]);
                vec![dir.into_iter().next().map_or_else(here, inside)]
            } else {
                named
            }
        }
        "sed" if has(&['i'], &["in-place"]) => {
            let files = operands();
            if has(&['e', 'f'], &["expression", "file"]) {
                files
            } else {
                files.into_iter().skip(1).collect()
            }
        }
        "dd" => args
            .iter()
            .filter_map(|w| match w {
                Word::Lit(t) => t.strip_prefix("of=").map(|f| Word::Lit(f.to_owned())),
                Word::Unknown(t) => t.strip_prefix("of=").map(|f| Word::Unknown(f.to_owned())),
            })
            .collect(),
        "tar" => {
            let first = args.first().and_then(lit).unwrap_or("");
            let bare = |c: char| !first.starts_with('-') && first.contains(c);
            if bare('x') || has(&['x'], &["extract", "get"]) {
                let dir = valued(&['C'], &["directory"]);
                vec![dir.into_iter().next().map_or_else(here, inside)]
            } else if bare('c') || has(&['c', 'r', 'u'], &["create", "append", "update"]) {
                let file = valued(&['f'], &["file"]);
                if file.is_empty() && bare('f') {
                    args.get(1).cloned().into_iter().collect()
                } else {
                    file
                }
            } else {
                Vec::new()
            }
        }
        // Testing, listing, or printing to standard output writes nothing.
        "unzip" if has(&['t', 'l', 'v', 'p', 'Z', 'z'], &[]) => Vec::new(),
        "unzip" => {
            let dir = valued(&['d'], &[]);
            vec![dir.into_iter().next().map_or_else(here, inside)]
        }
        // The archive (the first operand); `-m` deletes the files it adds.
        "zip" => {
            let all = operands();
            if has(&['m'], &["move"]) {
                named_or_unknown(all)
            } else {
                all.into_iter().take(1).collect()
            }
        }
        _ => Vec::new(),
    };
    written.retain(not_stdout);
    written
}

/// The strongest decision among the patterns `words` matches: `yes` for a
/// match, ask for a maybe. A pattern's program appearing later in the words
/// (`watch -n 5 git push`, `git submodule foreach git push`, a wrapper not
/// in the table) also asks. A pattern that doesn't read asks: the policy is
/// a snapshot nothing re-validated.
fn check<'a>(
    words: &[Word],
    patterns: impl Iterator<Item = &'a str>,
    yes: impl Fn(&str) -> Decision,
) -> Decision {
    let mut decision = Decision::Pass;
    for text in patterns {
        let Some(pattern) = Pattern::from_spec(text) else {
            decision = decision.and(Decision::Ask(format!(
                "the run's policy has a pattern it can't read: `{text}`"
            )));
            continue;
        };
        let found = match pattern.matches(words) {
            Match::No => (1..words.len())
                .filter(|&k| command::program_name(&words[k]) == Some(pattern.words[0].as_str()))
                .map(|k| pattern.matches(&words[k..]).min(Match::Maybe))
                .max()
                .unwrap_or(Match::No),
            found => found,
        };
        decision = decision.and(match found {
            Match::No => Decision::Pass,
            Match::Yes => yes(text),
            Match::Maybe => Decision::Ask(format!("this may be `{text}`")),
        });
    }
    decision
}

/// A write to `target` (a file tool's path or a redirect). `moved`: a `cd`
/// came first, so a relative path's directory isn't known.
fn write(policy: &Policy, cwd: &str, target: &Word, moved: bool) -> Decision {
    // Something to check every target against: an unknown one asks.
    let checked = !policy.never_paths.is_empty() || policy.write_root.is_some();
    let path = match target {
        Word::Lit(path) => path.clone(),
        // `~/x`: the user's home is known.
        Word::Unknown(raw) => match raw.strip_prefix("~/") {
            Some(rest) if !rest.contains(['$', '`', '"', '\'', '*', '?', '[', '{', '\\']) => {
                format!("{}/{rest}", policy.user_home)
            }
            _ if !checked => return Decision::Pass,
            _ if dynamic_name_inside(policy, cwd, raw, moved) => return Decision::Pass,
            _ => return Decision::Ask("writes to a path known only at run time".into()),
        },
    };
    if moved && !path.starts_with('/') && checked {
        return Decision::Ask(
            "writes to a path relative to a directory changed earlier in the command".into(),
        );
    }
    let path = resolve(cwd, &path);
    if is_under(&path, &policy.home) {
        return Decision::Deny(own_files());
    }
    for glob in &policy.never_paths {
        if path_matches(policy, glob, &path) {
            return Decision::Deny(format!("this taskling never edits `{glob}`"));
        }
    }
    if let Some(root) = &policy.write_root
        && !is_under(&path, root)
        && !is_terminal_file(&path)
    {
        return Decision::Ask(format!("writes outside this run's folder ({root})"));
    }
    Decision::Pass
}

/// A folder run's write whose file name alone is known only at run time
/// (`walk-…/forecast-$(date +%F).json`): its directory is literal and inside
/// the run's own folder, and nothing after the last `/` is literal-free
/// enough to climb out. Only with no `never.paths`, which would need the
/// whole name to check.
fn dynamic_name_inside(policy: &Policy, cwd: &str, raw: &str, moved: bool) -> bool {
    let Some(root) = &policy.write_root else {
        return false;
    };
    if moved || !policy.never_paths.is_empty() {
        return false;
    }
    // Double quotes don't change a path's letters.
    let raw = raw.replace('"', "");
    let Some(first) = raw.find(['$', '`', '*', '?', '[', '{', '\\', '\'', '~']) else {
        return false;
    };
    let Some(slash) = raw.rfind('/') else {
        return false;
    };
    let (dir, name) = raw.split_at(slash);
    if slash > first || name.contains("..") {
        return false;
    }
    let dir = resolve(cwd, if dir.is_empty() { "/" } else { dir });
    is_under(&dir, root) && !is_under(&dir, &policy.home)
}

/// Write targets that are the terminal or nothing, not files: `2>/dev/null`.
const TERMINAL_FILES: &[&str] = &["/dev/null", "/dev/stdout", "/dev/stderr", "/dev/tty"];

/// Whether `path` is the terminal or nothing: a `TERMINAL_FILES` entry or
/// an open descriptor (`/dev/fd/2`).
fn is_terminal_file(path: &str) -> bool {
    TERMINAL_FILES.contains(&path)
        || path
            .strip_prefix("/dev/fd/")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The `never.paths` globs that a file changed by a commit matches. `path`
/// is relative to the run's root, as `git diff --name-only` prints it. The
/// runner refuses to offer such a commit for approval.
pub fn protected_by<'a>(policy: &'a Policy, path: &str) -> Vec<&'a str> {
    let absolute = format!("{}/{}", policy.root.trim_end_matches('/'), path);
    policy
        .never_paths
        .iter()
        .filter(|glob| path_matches(policy, glob, &absolute))
        .map(String::as_str)
        .collect()
}

fn path_matches(policy: &Policy, glob: &str, path: &str) -> bool {
    let glob = match glob.strip_prefix("~/") {
        Some(rest) => format!("{}/{rest}", policy.user_home),
        None => glob.to_owned(),
    };
    // Anchored to the worktree if written with a `/` at all (`./x` too);
    // a bare name matches at any depth.
    let anchored = glob.contains('/');
    let glob = written_plainly(&glob);
    if let Some(absolute) = glob.strip_prefix('/') {
        return glob_matches(absolute, path.trim_start_matches('/'));
    }
    // A glob that climbs out of the worktree (`../shared/**`) is a place
    // beside it: resolve it against the root, as the path was.
    if glob.split('/').any(|part| part == "..") {
        let absolute = resolve(&policy.root, &glob);
        return glob_matches(
            absolute.trim_start_matches('/'),
            path.trim_start_matches('/'),
        );
    }
    let Some(relative) = path
        .strip_prefix(&policy.root)
        .and_then(|r| r.strip_prefix('/'))
    else {
        return false;
    };
    if anchored {
        glob_matches(&glob, relative)
    } else {
        // A bare name matches at any depth, like `.gitignore`.
        relative
            .rsplit('/')
            .next()
            .is_some_and(|name| glob_matches(&glob, name))
    }
}

/// A glob as people write it, in the form paths are compared in: `.`
/// segments dropped (`./db/**` is `db/**`; candidate paths are normalized,
/// so a kept `.` would never match), and a trailing `/` meaning everything
/// in that folder (`config/` is `config/**`).
fn written_plainly(glob: &str) -> String {
    let absolute = glob.starts_with('/');
    let folder = glob.ends_with('/');
    let mut kept: Vec<&str> = glob
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if folder {
        kept.push("**");
    }
    let joined = kept.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// `*` and `?` within one path segment, `**` across any number of them.
/// Both levels are linear-time: a hook that times out lets the tool run.
fn glob_matches(glob: &str, path: &str) -> bool {
    let globs: Vec<Vec<char>> = glob
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().collect())
        .collect();
    let parts: Vec<Vec<char>> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().collect())
        .collect();
    // matched[i][j]: globs[i..] matches parts[j..].
    let (g, p) = (globs.len(), parts.len());
    let mut matched = vec![vec![false; p + 1]; g + 1];
    matched[g][p] = true;
    for i in (0..g).rev() {
        for j in (0..=p).rev() {
            matched[i][j] = if globs[i] == ['*', '*'] {
                matched[i + 1][j] || (j < p && matched[i][j + 1])
            } else {
                j < p && matched[i + 1][j + 1] && segment(&globs[i], &parts[j])
            };
        }
    }
    matched[0][0]
}

/// One segment against one name: `*` is any run of characters, `?` one.
fn segment(glob: &[char], name: &[char]) -> bool {
    let (mut g, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if g < glob.len() && (glob[g] == '?' || glob[g] == name[n]) {
            g += 1;
            n += 1;
        } else if g < glob.len() && glob[g] == '*' {
            star = Some((g, n));
            g += 1;
        } else if let Some((at, from)) = star {
            g = at + 1;
            n = from + 1;
            star = Some((at, from + 1));
        } else {
            return false;
        }
    }
    glob[g..].iter().all(|&c| c == '*')
}

/// `path` made absolute against `cwd`, with `.` and `..` resolved without
/// touching the file system.
fn resolve(cwd: &str, path: &str) -> String {
    let joined = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("{cwd}/{path}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

fn is_under(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    path == dir
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}
