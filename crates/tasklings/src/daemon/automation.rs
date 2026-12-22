//! Automation (M2.3, M2.5): a taskling that runs on its own, once at a set
//! time, on a schedule, or when a required check fails on one of the user's
//! pull requests. A folder taskling runs at set times only, in the folder
//! the user picked, and its run ends when its agent finishes
//! (`runs::close_unwatched`). A run set for once is no longer armed after
//! it starts; one that couldn't start stays, to say why.
//!
//! Install state, never the recipe: `tasklings/<name>/automation.toml` says
//! when, in which repository, with which inputs, and holds the recipe
//! exactly as the user agreed to run it unattended. A trigger is only
//! another caller of `runs::start`, with the same launch, guard and
//! checkpoint (ARCHITECTURE, Invariants): an unattended run waits at its
//! checkpoint like any other. The daemon checks consent, the clean-run gate
//! (unless the user armed it anyway: `force`, recorded in the consent),
//! Pause and the caps when the user arms it and again just before every
//! start, and claims each slot or event in the fire ledger (and the day's
//! starts) before the run starts, so a crash loses a run rather than
//! starting it twice. Anything it can't read refuses a start: unattended
//! work fails closed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tasklings_core::schedule::{self, Day, Once, Schedule, Slot};
use tasklings_core::spec::{self, Engine, Taskling};

use super::main_loop::Event as LoopEvent;
use super::protocol::ErrorKind;
use super::runs::{self, StartedBy};
use super::state::State;
use super::tasklings;
use crate::gh::{self, MyPr, Required};
use crate::{git, store};

/// Clean runs before a taskling may run on its own (the spec).
pub const CLEAN_NEEDED: usize = 3;
/// At most one active run per taskling, manual ones included.
const ACTIVE_PER_TASKLING: usize = 1;
/// Automated starts a local day, across every taskling: each spends the
/// user's own login unattended.
const STARTS_PER_DAY: usize = 20;
/// Automated runs a taskling may leave unremoved: each holds a worktree and
/// a branch until the user removes it. A folder run holds neither (what it
/// wrote is the user's), so a daily one isn't stopped by it.
const UNREMOVED_PER_TASKLING: usize = 5;
/// Fire ledger lines shown on the page.
const FIRES_SHOWN: usize = 10;
/// Minutes between looks at the user's pull requests: one `gh pr list`, one
/// `gh pr checks` per pull request, and the list again, per repository.
const POLL_MINUTES: i64 = 5;
/// How long each of a look's `gh` calls may take.
const GH_CALL_LIMIT: Duration = Duration::from_secs(60);
/// Characters a branch name may use to become a run's input (anything else
/// there, from GitHub, never reaches a prompt).
const BRANCH_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._-/";
/// The longest branch name used as an input.
const BRANCH_MAX: usize = 100;

/// When a taskling runs on its own: one of these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// One run, at a local date and time after it was armed.
    Once(Once),
    Schedule(Schedule),
    /// A required check failed on one of the user's open pull requests in
    /// the repository (looked at every `POLL_MINUTES`).
    CiFailed {},
}

/// What the user asks for (`automation.set`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    version: u32,
    /// `spec::digest` of the recipe the user was shown (`taskling.get`).
    digest: String,
    /// Where it runs: `repo` for a repository taskling, `folder` for a
    /// folder one.
    #[serde(default)]
    repo: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    base: String,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
    when: When,
    /// What the user wants every one of these runs to know: why it runs, or
    /// what to do differently. Added to the run's prompt.
    #[serde(default)]
    note: String,
    /// The user chose to arm it before it has `CLEAN_NEEDED` clean runs
    /// Never inferred: absent is
    /// false, and the page sends it only from a form that warned, beside
    /// its button, that it's below the gate.
    #[serde(default)]
    force: bool,
}

/// On disk: what the user asked for, when they armed it, and the recipe
/// they agreed to, in one file written at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Automation {
    pub version: u32,
    /// A repository taskling's repository; empty for a folder taskling.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// A folder taskling's folder, canonical; empty for a repository one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    /// The branch a scheduled run starts from (a CI run starts from the
    /// pull request's).
    #[serde(default)]
    pub base: String,
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    pub when: When,
    /// Added to each run's prompt (`runs::Start::note`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// When it was armed: only later slots are due, so arming never starts a
    /// slot from before the user agreed. Required: a file without it is
    /// damaged, not "no limit".
    pub armed: Slot,
    /// This arming's identity (nanoseconds since 1970 when it was made): a
    /// look at pull requests made for an earlier arming, even one in the
    /// same minute, is dropped. Required, like `armed`.
    pub arming: u64,
    /// Armed anyway, before it had `CLEAN_NEEDED` clean runs: the start
    /// check skips the count (still reading it: records that can't be read
    /// refuse). Only ever true when the user forced it below the gate;
    /// absent (every file from before) means gated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forced: bool,
    /// The recipe exactly as the user agreed to run it unattended: any change
    /// since (an edit keeping the version included) makes it wait for them.
    pub recipe: Taskling,
}

/// One fire ledger line: a slot (schedules) or an event (a commit whose
/// required checks failed), and what came of it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fire {
    pub v: u32,
    pub ts_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<Slot>,
    /// `owner/repo@<commit>`: one start per commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// The pull request an event came from (for the page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    pub outcome: FireOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// A skip or failure the user has to fix before it can start again,
    /// not a routine wait: the app shows it until they've looked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_you: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FireOutcome {
    /// The user armed it: the ledger begins with this line.
    Armed,
    /// Taken, written before the start.
    Claimed,
    Started,
    /// Not started: paused, a cap, the recipe changed, too few clean runs,
    /// Tasklings' own push, the local branch elsewhere. An event skipped is
    /// tried again on a later look; a slot skipped is spent.
    Skipped,
    /// `run.start` refused it, or something failed after the claim.
    Failed,
    /// The user opened the taskling's page: what needed them before this
    /// line has been seen.
    Seen,
}

/// Why an automated start didn't happen.
struct Skip {
    why: String,
    /// The user has to fix something before it can start (not a routine
    /// wait, like a run still going or a branch not pulled yet).
    needs_you: bool,
}

impl Skip {
    fn routine(why: impl Into<String>) -> Self {
        Skip {
            why: why.into(),
            needs_you: false,
        }
    }
    fn yours(why: impl Into<String>) -> Self {
        Skip {
            why: why.into(),
            needs_you: true,
        }
    }
}

/// One line of the installation's automated starts (the daily cap).
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Charge {
    v: u32,
    ts_ms: u64,
    /// The local day it was claimed on.
    day: Day,
    taskling: String,
}

/// Where a taskling's pull-request checks stand (the loop's, not on disk).
#[derive(Debug, Default)]
pub struct Poll {
    /// The minute it last looked (days × 1440 + minute).
    pub last: Option<i64>,
    pub running: bool,
    pub error: Option<String>,
}

fn failed(why: impl std::fmt::Display) -> ErrorKind {
    ErrorKind::Failed(why.to_string())
}

fn invalid(why: impl Into<String>) -> ErrorKind {
    ErrorKind::InvalidParams(why.into())
}

/// A taskling's automation, if it has one. A file that doesn't parse is an
/// error (reported, never treated as "none").
pub fn read(state: &State, name: &str) -> Result<Option<Automation>, ErrorKind> {
    let path = store::automation_path(&state.base, name);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(failed(format!("reading {}: {e}", path.display()))),
    };
    toml::from_str(&text).map(Some).map_err(|e| {
        failed(format!(
            "{} doesn't parse ({}); turn off its automation, or fix the file",
            path.display(),
            e.message()
        ))
    })
}

/// A taskling's fire ledger. Missing is empty; anything that can't be read
/// is an error.
fn fires(state: &State, name: &str) -> Result<Vec<Fire>, ErrorKind> {
    let path = store::fires_path(&state.base, name);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(format!("reading {}: {e}", path.display()))),
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| match serde_json::from_str::<Fire>(l) {
            Ok(fire) if fire.v == 1 => Ok(fire),
            Ok(fire) => Err(failed(format!(
                "{}: a line of format {}",
                path.display(),
                fire.v
            ))),
            Err(e) => Err(failed(format!(
                "{}: a line that doesn't parse ({e})",
                path.display()
            ))),
        })
        .collect()
}

/// The fire ledger of an armed taskling: it begins with its `armed` line, so
/// a missing or emptied ledger is a lost one (a spent slot or commit could
/// otherwise run again), which refuses starts.
fn armed_fires(state: &State, name: &str) -> Result<Vec<Fire>, ErrorKind> {
    let fires = fires(state, name)?;
    if !fires.iter().any(|f| f.outcome == FireOutcome::Armed) {
        return Err(failed(format!(
            "{} is missing or emptied; turn off its automation and set it up again",
            store::fires_path(&state.base, name).display()
        )));
    }
    Ok(fires)
}

/// Automated starts claimed on `day`, across every taskling (removed ones
/// too). The file is made when the first automation is armed: missing now
/// means lost, and a lost count refuses starts rather than granting more.
fn starts_on(state: &State, day: Day) -> Result<usize, ErrorKind> {
    let path = store::automation_starts_path(&state.base);
    let mut count = 0;
    for line in ledger_lines(&path, store::AUTOMATION_STARTS)? {
        let charge: Charge = serde_json::from_str(&line).map_err(|e| {
            failed(format!(
                "{}: a line that doesn't parse ({e})",
                path.display()
            ))
        })?;
        count += usize::from(charge.day == day);
    }
    Ok(count)
}

/// The lines of an installation-wide ledger after its header. Missing, or
/// without its header (emptied, replaced), it's lost: an error, never "no
/// lines yet".
fn ledger_lines(path: &Path, kind: &str) -> Result<Vec<String>, ErrorKind> {
    let text =
        fs::read_to_string(path).map_err(|e| failed(format!("reading {}: {e}", path.display())))?;
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    if lines.next() != Some(store::ledger_header(kind).as_str()) {
        return Err(failed(format!(
            "{} has lost its first line; nothing starts until it's restored",
            path.display()
        )));
    }
    Ok(lines.map(str::to_owned).collect())
}

/// Clean runs that count toward the gate (the page shows the same number).
pub fn clean_runs(state: &State, name: &str) -> Result<usize, ErrorKind> {
    let names = [name.to_owned()];
    let records = runs::records(state, &names)?
        .remove(name)
        .expect("asked for by name");
    Ok(records.iter().filter(|r| r.counts_clean()).count())
}

/// Now, as a slot: today's local date (days since 1970-01-01) and minute.
/// Tests set the clock with `TASKLINGS_CLOCK_FILE` (a file holding "day
/// minute"); one that can't be read is an error (the tick skips), never a
/// silent switch to the real clock.
pub fn now_slot() -> anyhow::Result<Slot> {
    if let Some(path) = std::env::var_os("TASKLINGS_CLOCK_FILE") {
        let text = fs::read_to_string(&path).map_err(|e| anyhow::anyhow!("the test clock: {e}"))?;
        let mut parts = text.split_whitespace();
        let day: i32 = parts
            .next()
            .and_then(|d| d.parse().ok())
            .ok_or_else(|| anyhow::anyhow!("the test clock has no day"))?;
        let minute: u16 = parts
            .next()
            .and_then(|m| m.parse().ok())
            .filter(|m| *m < 1440)
            .ok_or_else(|| anyhow::anyhow!("the test clock has no minute"))?;
        return Ok(Slot {
            day: Day(day),
            minute,
        });
    }
    let now = jiff::Zoned::now();
    let epoch = jiff::civil::date(1970, 1, 1);
    let days = now
        .date()
        .since((jiff::Unit::Day, epoch))
        .map_err(|e| anyhow::anyhow!("today's date: {e}"))?
        .get_days();
    Ok(Slot {
        day: Day(days),
        minute: (now.hour() as u16) * 60 + now.minute() as u16,
    })
}

fn minutes(slot: Slot) -> i64 {
    i64::from(slot.day.0) * 1440 + i64::from(slot.minute)
}

/// What would stop this taskling running at all, checked when arming: the
/// same things `run.start` refuses, found now rather than at 9:00 with
/// nobody there.
fn preflight(
    state: &State,
    name: &str,
    current: &Taskling,
    wanted: &Wanted,
) -> Result<(), ErrorKind> {
    if tasklings::paused(state, name) {
        return Err(invalid(format!("{name} is paused; resume it first")));
    }
    if current.engine == Engine::Codex {
        return Err(invalid(format!(
            "{name} is for Codex; runs use Claude Code"
        )));
    }
    // Nobody would be there to answer for a page it acts in, or to see it
    // using their signed-in Chrome: attended only, until unattended reads.
    if !current.tools.browser.sites.is_empty() {
        return Err(invalid(format!(
            "{name} uses your browser, so for now it runs only when you start it"
        )));
    }
    // What it reads there is private and was written by others: someone
    // should be watching what the agent does with it.
    if !current.tools.connectors.is_empty() {
        return Err(invalid(format!(
            "{name} reads from your connectors, so for now it runs only when you start it"
        )));
    }
    let root = match current.place {
        spec::Place::Folder => {
            // Where its runs start, and what Claude Code asks to trust.
            PathBuf::from(&wanted.folder)
        }
        spec::Place::Repo => {
            let repo = Path::new(&wanted.repo);
            if !repo.is_absolute() || git::run(repo, &["rev-parse", "--show-toplevel"]).is_err() {
                return Err(invalid(format!("{} isn't a git repository", wanted.repo)));
            }
            runs::repository_root(repo).map_err(|e| failed(format!("{e:#}")))?
        }
    };
    if current.place == spec::Place::Repo && !matches!(wanted.when, When::CiFailed {}) {
        let repo = Path::new(&wanted.repo);
        let branch = format!("refs/heads/{}", wanted.base.trim());
        if wanted.base.trim().is_empty()
            || git::run(repo, &["show-ref", "--verify", "--quiet", &branch]).is_err()
        {
            return Err(invalid(format!(
                "{} isn't a local branch of {}",
                wanted.base, wanted.repo
            )));
        }
    }
    let settings = store::claude_user_settings_path(&state.home);
    if runs::user_settings(&settings)
        .map_err(|e| failed(format!("{e:#}")))?
        .hooks_disabled
    {
        return Err(invalid(format!(
            "your Claude Code settings ({}) set disableAllHooks; runs won't start until it's removed",
            settings.display()
        )));
    }
    if let Some(why) =
        runs::unattended_blocker(state, &root).map_err(|e| failed(format!("{e:#}")))?
    {
        return Err(invalid(why));
    }
    for input in wanted.inputs.keys() {
        if !current.inputs.iter().any(|i| &i.name == input) {
            return Err(invalid(format!("{name} has no input called {input}")));
        }
    }
    if let Some(input) = open_input(current, &wanted.when, &wanted.inputs) {
        return Err(invalid(format!(
            "{input} is different each time; give it a value to automate {name}"
        )));
    }
    Ok(())
}

/// An input that's different each time with nowhere to read it from: a run
/// nobody is watching couldn't ask, so it needs a value. A CI run fills in
/// `branch` and `pr` itself. Blank counts as missing throughout.
fn open_input<'a>(
    recipe: &'a Taskling,
    when: &When,
    given: &BTreeMap<String, String>,
) -> Option<&'a str> {
    let set = |v: Option<&String>| v.is_some_and(|v| !v.trim().is_empty());
    let filled_by_event =
        |input: &str| matches!(when, When::CiFailed {}) && matches!(input, "branch" | "pr");
    recipe
        .inputs
        .iter()
        .find(|i| {
            i.default.trim().is_empty()
                && !set(i.from.as_ref())
                && !set(given.get(&i.name))
                && !filled_by_event(&i.name)
        })
        .map(|i| i.name.as_str())
}

/// Puts a taskling on a schedule or CI events (or changes it). `version` and
/// `digest` name the recipe on the user's screen: the one they agree to run
/// unattended (an edit while the form was open is caught).
pub fn set(state: &mut State, name: &str, wanted: Value) -> Result<Value, ErrorKind> {
    let current = tasklings::load(state, name)?;
    let mut wanted: Wanted =
        serde_json::from_value(wanted).map_err(|e| invalid(format!("automation: {e}")))?;
    match current.place {
        spec::Place::Folder => {
            if matches!(wanted.when, When::CiFailed {}) {
                return Err(invalid(format!(
                    "{name} works in a folder, so it runs at set times, not on CI failures"
                )));
            }
            if !wanted.repo.trim().is_empty() {
                return Err(invalid(format!(
                    "{name} works in a folder: give `folder`, not `repo`"
                )));
            }
            wanted.folder = runs::user_folder(state, &current, wanted.folder.trim())?
                .display()
                .to_string();
        }
        spec::Place::Repo if !wanted.folder.trim().is_empty() => {
            return Err(invalid(format!(
                "{name} works in a git repository: give `repo`, not `folder`"
            )));
        }
        spec::Place::Repo if wanted.repo.trim().is_empty() => {
            return Err(invalid("give the repository to run in"));
        }
        spec::Place::Repo => {
            wanted.repo = super::sessions::typed_path(&state.home, &wanted.repo)
                .display()
                .to_string();
        }
    }
    if wanted.version != current.version || wanted.digest != spec::digest(&current) {
        return Err(invalid(format!(
            "{name} changed since you opened it (it's version {} now); review it again before automating it",
            current.version
        )));
    }
    let clean = clean_runs(state, name)?;
    if clean < CLEAN_NEEDED && !wanted.force {
        return Err(invalid(format!(
            "{name} has {clean} of {CLEAN_NEEDED} recommended clean runs; confirm to automate it anyway"
        )));
    }
    let forced = wanted.force && clean < CLEAN_NEEDED;
    let now = now_slot().map_err(failed)?;
    match &wanted.when {
        When::Schedule(schedule) => {
            let problems = schedule::problems(schedule);
            if !problems.is_empty() {
                return Err(invalid(problems.join("; ")));
            }
        }
        When::Once(once) => match once.slot() {
            None => {
                return Err(invalid(format!(
                    "{} at {} isn't a date and time like 2026-12-17 at 07:00",
                    once.date, once.at
                )));
            }
            // Only later slots are due (`armed`): a time already gone would
            // never start.
            Some(slot) if slot <= now => {
                return Err(invalid("pick a time later than now".to_owned()));
            }
            Some(_) => {}
        },
        When::CiFailed {} => {}
    }
    preflight(state, name, &current, &wanted)?;
    let automation = Automation {
        version: wanted.version,
        repo: wanted.repo,
        folder: wanted.folder,
        base: match wanted.when {
            When::Schedule(_) | When::Once(_) => wanted.base.trim().to_owned(),
            When::CiFailed {} => String::new(),
        },
        // A blank value is no value: the recipe's default applies (and
        // `open_input` already treats it as missing).
        inputs: wanted
            .inputs
            .into_iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .collect(),
        when: wanted.when,
        note: wanted.note.trim().to_owned(),
        armed: now,
        forced,
        arming: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64),
        recipe: current,
    };
    // The day's count exists from the first arming on: lost later refuses
    // starts instead of starting the count again.
    for (path, kind) in [
        (
            store::automation_starts_path(&state.base),
            store::AUTOMATION_STARTS,
        ),
        (store::pushes_path(&state.base), store::PUSHES),
    ] {
        store::create_ledger(&path, kind).map_err(|e| failed(format!("{e:#}")))?;
    }
    // The arming line, then the automation (one write, the recipe in it): a
    // crash part way leaves nothing armed.
    record(
        state,
        name,
        line(
            Some(now),
            None,
            FireOutcome::Armed,
            None,
            forced.then(|| {
                format!("automated with {clean} of {CLEAN_NEEDED} recommended clean runs")
            }),
        ),
    )?;
    let text = toml::to_string_pretty(&automation).expect("automation serializes");
    store::write_atomic(&store::automation_path(&state.base, name), &text)
        .map_err(|e| failed(e.to_string()))?;
    // A look under way belongs to the old arming: `polled` drops its result.
    if let Some(poll) = state.polls.get_mut(name) {
        poll.last = None;
        poll.error = None;
    }
    Ok(status(state, name))
}

/// Stops a taskling running on its own. Its fire ledger stays: the record
/// of what ran.
pub fn clear(state: &mut State, name: &str) -> Result<Value, ErrorKind> {
    // Only the name: stopping must work even when the recipe doesn't load.
    tasklings::checked_name(name)?;
    let path = store::automation_path(&state.base, name);
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(failed(format!("removing {}: {e}", path.display()))),
    }
    if let Some(poll) = state.polls.get_mut(name) {
        poll.last = None;
        poll.error = None;
    }
    Ok(json!({ "cleared": true }))
}

/// What the user has to fix before it can start on its own again: the
/// newest skip or failure that needs them, until they've opened its page
/// or a later start went through; also automation records that can't be
/// read. `None` when it isn't armed.
pub fn needs_you(state: &State, name: &str) -> Option<String> {
    match read(state, name) {
        Ok(None) => return None,
        Ok(Some(_)) => {}
        Err(err) => return Some(err.to_string()),
    }
    let fires = match armed_fires(state, name) {
        Ok(fires) => fires,
        Err(err) => return Some(err.to_string()),
    };
    for fire in fires.iter().rev() {
        match fire.outcome {
            FireOutcome::Seen | FireOutcome::Started | FireOutcome::Armed => return None,
            _ if fire.needs_you => {
                return Some(
                    fire.why
                        .clone()
                        .unwrap_or_else(|| "it couldn't start".into()),
                );
            }
            _ => {}
        }
    }
    None
}

/// The user has looked at the taskling's page: what needed them is seen.
/// Records it only when something did, and only in a ledger it can read
/// (a damaged one keeps saying so until it's stopped and set again).
pub fn seen(state: &State, name: &str) -> Result<Value, ErrorKind> {
    tasklings::load(state, name)?;
    if needs_you(state, name).is_some() && armed_fires(state, name).is_ok() {
        record(state, name, line(None, None, FireOutcome::Seen, None, None))?;
    }
    Ok(status(state, name))
}

/// What a taskling's page shows about it. Never fails: anything damaged is
/// shown, with the way out (stopping it).
pub fn status(state: &State, name: &str) -> Value {
    let mut out = json!({
        "clean_needed": CLEAN_NEEDED,
        "automation": null,
        "stale": false,
        "due_next": null,
        "poll_error": null,
        "fires": [],
        "error": null,
    });
    let automation = match read(state, name) {
        Ok(a) => a,
        Err(e) => {
            out["error"] = json!(e.to_string());
            return out;
        }
    };
    // The page shows the arming, not the agreed recipe again.
    out["automation"] = match &automation {
        Some(a) => {
            let mut v = json!(a);
            if let Some(fields) = v.as_object_mut() {
                fields.remove("recipe");
                // Internal: what a poll result is matched against.
                fields.remove("arming");
            }
            v
        }
        None => Value::Null,
    };
    let fires = match (&automation, fires(state, name)) {
        (_, Err(e)) => {
            out["error"] = json!(e.to_string());
            return out;
        }
        (Some(_), Ok(f)) if !f.iter().any(|f| f.outcome == FireOutcome::Armed) => {
            out["error"] = json!(format!(
                "{} is missing or emptied; turn off its automation and set it up again",
                store::fires_path(&state.base, name).display()
            ));
            return out;
        }
        (_, Ok(f)) => f,
    };
    let stale = match (&automation, tasklings::load(state, name)) {
        (None, _) => false,
        (Some(a), Ok(current)) => current != a.recipe,
        (Some(_), Err(_)) => true,
    };
    let last = fires.iter().filter_map(|f| f.slot).max();
    let due_next = match (&automation, now_slot()) {
        (
            Some(Automation {
                when: When::Schedule(s),
                ..
            }),
            Ok(now),
        ) => next_slot(s, now, last),
        (
            Some(Automation {
                when: When::Once(once),
                ..
            }),
            Ok(_),
        ) => once.slot().filter(|slot| last.is_none_or(|l| *slot > l)),
        _ => None,
    };
    // A claim with nothing after it: the daemon stopped between the claim
    // and recording the start (look at the runs list).
    let resolved = |f: &Fire| {
        fires.iter().any(|g| {
            g.outcome != FireOutcome::Claimed
                && g.slot == f.slot
                && g.event == f.event
                && g.ts_ms >= f.ts_ms
        })
    };
    let recent: Vec<Value> = fires
        .iter()
        .rev()
        .filter(|f| !matches!(f.outcome, FireOutcome::Armed | FireOutcome::Seen))
        .filter(|f| f.outcome != FireOutcome::Claimed || !resolved(f))
        .take(FIRES_SHOWN)
        .map(|f| {
            let mut v = json!(f);
            if f.outcome == FireOutcome::Claimed {
                v["why"] = json!("interrupted while starting; see the runs list");
            }
            v
        })
        .collect();
    out["stale"] = json!(stale);
    out["due_next"] = json!(due_next);
    out["poll_error"] = json!(state.polls.get(name).and_then(|p| p.error.clone()));
    out["fires"] = json!(recent);
    out
}

/// The next slot after now (for the page; not used to fire).
fn next_slot(schedule: &Schedule, now: Slot, last: Option<Slot>) -> Option<Slot> {
    let at = schedule::minute_of(&schedule.at)?;
    (0..8).find_map(|ahead| {
        let day = Day(now.day.0 + ahead);
        let slot = Slot { day, minute: at };
        (schedule.days.contains(&day.weekday()) && slot > now && last.is_none_or(|l| slot > l))
            .then_some(slot)
    })
}

/// Every minute, from the loop's tick: closes folder runs nobody is
/// watching that are through, starts the schedules that are due, and starts
/// a look at pull requests where one is due. Returns the runs it closed or
/// started, and whether anything changed (a run closed, a slot fired or was
/// skipped).
pub fn tick(state: &mut State) -> (Vec<String>, bool) {
    let now = match now_slot() {
        Ok(now) => now,
        Err(why) => {
            eprintln!("tasklings: automation: {why}");
            return (Vec::new(), false);
        }
    };
    if state.automation_checked == Some(now) {
        return (Vec::new(), false);
    }
    state.automation_checked = Some(now);
    // Before anything starts: a finished run no longer holds its slot.
    let closed = runs::close_unwatched(state);
    let names: Vec<String> = tasklings::installed_names(state)
        .into_iter()
        .filter(|n| store::automation_path(&state.base, n).is_file())
        .collect();
    let changed = !closed.is_empty();
    let (mut started, mut changed) = (closed, changed);
    for name in names {
        let automation = match read(state, &name) {
            Ok(Some(a)) => a,
            Ok(None) => continue,
            Err(err) => {
                eprintln!("tasklings: automation for {name}: {err}");
                continue;
            }
        };
        match &automation.when {
            When::Schedule(_) => {
                let (run, fired) = fire_if_due(state, &name, &automation, now);
                started.extend(run);
                changed |= fired;
            }
            When::Once(_) => {
                let (run, fired) = fire_if_due(state, &name, &automation, now);
                // Done once it started: the run is in the runs list. One
                // that didn't start stays armed, so its page says why.
                if run.is_some()
                    && let Err(err) = clear(state, &name)
                {
                    eprintln!("tasklings: automation for {name}: {err}");
                }
                started.extend(run);
                changed |= fired;
            }
            When::CiFailed {} => poll_if_due(state, &name, &automation, now),
        }
    }
    (started, changed)
}

fn record(state: &State, name: &str, fire: Fire) -> Result<(), ErrorKind> {
    let text = serde_json::to_string(&fire).expect("a fire serializes");
    if !store::append_fire(&state.base, name, &text).map_err(|e| failed(format!("{e:#}")))? {
        return Err(failed(format!("{name} is gone")));
    }
    Ok(())
}

fn line(
    slot: Option<Slot>,
    event: Option<&str>,
    outcome: FireOutcome,
    run: Option<String>,
    why: Option<String>,
) -> Fire {
    Fire {
        v: 1,
        ts_ms: runs::now_ms(),
        slot,
        event: event.map(str::to_owned),
        pr: None,
        outcome,
        run,
        why,
        needs_you: false,
    }
}

/// Why an automatic start isn't allowed now, if it isn't: the same checks
/// for schedules and events, just before each start. Anything that can't be
/// established refuses it.
fn refused(
    state: &State,
    name: &str,
    automation: &Automation,
    today: Day,
) -> Result<Option<Skip>, ErrorKind> {
    if tasklings::paused(state, name) {
        return Ok(Some(Skip::routine("paused")));
    }
    let current = tasklings::load(state, name)?;
    if current != automation.recipe {
        return Ok(Some(Skip::yours(format!(
            "the recipe changed after version {} was automated (it's version {} now); review it to go on",
            automation.version, current.version
        ))));
    }
    // Checked when it was armed too; an arming from before that check
    // existed is caught here.
    if let Some(input) = open_input(&current, &automation.when, &automation.inputs) {
        return Ok(Some(Skip::yours(format!(
            "{input} is different each time; give it a value to automate it"
        ))));
    }
    // Settings can change after arming; one that can't be read refuses.
    let root = match current.place {
        spec::Place::Folder => Ok(PathBuf::from(&automation.folder)),
        spec::Place::Repo => runs::repository_root(Path::new(&automation.repo)),
    };
    match root.and_then(|root| runs::unattended_blocker(state, &root)) {
        Ok(Some(why)) => return Ok(Some(Skip::yours(why))),
        Ok(None) => {}
        Err(err) => return Ok(Some(Skip::yours(format!("{err:#}")))),
    }
    // Read even when armed anyway: records that can't be read refuse.
    if clean_runs(state, name)? < CLEAN_NEEDED && !automation.forced {
        return Ok(Some(Skip::yours(format!(
            "fewer than {CLEAN_NEEDED} clean runs"
        ))));
    }
    let (active, automated) = runs::load_of(state, name)?;
    if active >= ACTIVE_PER_TASKLING {
        return Ok(Some(Skip::routine(
            "a run of it is still going or waiting for you",
        )));
    }
    if current.place == spec::Place::Repo && automated >= UNREMOVED_PER_TASKLING {
        return Ok(Some(Skip::yours(format!(
            "{automated} of its automated runs are still here; remove some"
        ))));
    }
    if starts_on(state, today)? >= STARTS_PER_DAY {
        return Ok(Some(Skip::yours(format!(
            "{STARTS_PER_DAY} automated runs today, across all tasklings"
        ))));
    }
    Ok(None)
}

/// What a start needs: where, from where, with what, and why.
struct Launch<'a> {
    base: &'a str,
    /// The exact commit to start from (CI events), checked by `runs::start`.
    at: Option<&'a str>,
    inputs: Vec<(String, String)>,
    started_by: StartedBy,
}

/// After the claim: the day's charge, then the start; how it went goes in
/// the ledger whatever happens (an error is a `Failed` line, never a slot
/// spent in silence). The run's ID, if it started.
fn start(
    state: &mut State,
    name: &str,
    automation: &Automation,
    launch: Launch,
    mark: &Fire,
    today: Day,
) -> Option<String> {
    let attempt = (|| -> Result<String, ErrorKind> {
        let charge = Charge {
            v: 1,
            ts_ms: runs::now_ms(),
            day: today,
            taskling: name.to_owned(),
        };
        store::append_start(
            &state.base,
            &serde_json::to_string(&charge).expect("a charge serializes"),
        )
        .map_err(|e| failed(format!("{e:#}")))?;
        let started = runs::start(
            state,
            name,
            runs::Start {
                repo: (!automation.repo.is_empty()).then_some(automation.repo.as_str()),
                folder: (!automation.folder.is_empty()).then_some(automation.folder.as_str()),
                base: (!automation.repo.is_empty()).then_some(launch.base),
                inputs: &launch.inputs,
                note: &automation.note,
                version: Some(automation.version),
                started_by: launch.started_by,
                at: launch.at,
            },
        )?;
        Ok(started["id"]
            .as_str()
            .expect("runs::start names the run")
            .to_owned())
    })();
    let mut done = mark.clone();
    done.ts_ms = runs::now_ms();
    let run = match attempt {
        Ok(id) => {
            done.outcome = FireOutcome::Started;
            done.run = Some(id);
            done.run.clone()
        }
        Err(err) => {
            done.outcome = FireOutcome::Failed;
            done.why = Some(err.to_string());
            done.needs_you = true;
            None
        }
    };
    if let Err(err) = record(state, name, done) {
        eprintln!("tasklings: automation for {name}: {err}");
    }
    run
}

/// Fires a schedule or a once if its slot is due: the run it started, and
/// whether a slot was handled at all. A slot is spent once claimed, started
/// or not.
fn fire_if_due(
    state: &mut State,
    name: &str,
    automation: &Automation,
    now: Slot,
) -> (Option<String>, bool) {
    let fires = match armed_fires(state, name) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("tasklings: automation for {name}: {err}; not starting anything");
            return (None, false);
        }
    };
    let last = fires
        .iter()
        .filter_map(|f| f.slot)
        .max()
        .max(Some(automation.armed));
    let due = match &automation.when {
        When::Schedule(schedule) => schedule::due(schedule, now, last),
        When::Once(once) => once
            .slot()
            .filter(|slot| *slot <= now && last.is_none_or(|l| *slot > l)),
        When::CiFailed {} => None,
    };
    let Some(slot) = due else {
        return (None, false);
    };
    // Claimed first: whatever happens next, this slot is spent.
    let claim = line(Some(slot), None, FireOutcome::Claimed, None, None);
    if let Err(err) = record(state, name, claim.clone()) {
        eprintln!("tasklings: automation for {name}: {err}; not starting anything");
        return (None, false);
    }
    let refusal = refused(state, name, automation, now.day);
    if !matches!(refusal, Ok(None)) {
        let skip = match refusal {
            Ok(Some(skip)) => skip,
            Err(err) => Skip::yours(err.to_string()),
            Ok(None) => unreachable!("matched above"),
        };
        let mut fire = line(Some(slot), None, FireOutcome::Skipped, None, Some(skip.why));
        fire.needs_you = skip.needs_you;
        if let Err(err) = record(state, name, fire) {
            eprintln!("tasklings: automation for {name}: {err}");
        }
        return (None, true);
    }
    let launch = Launch {
        base: &automation.base,
        at: None,
        inputs: automation
            .inputs
            .iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        started_by: StartedBy::Schedule,
    };
    (
        start(state, name, automation, launch, &claim, now.day),
        true,
    )
}

/// Resuming a paused taskling: the slot due now was missed while paused,
/// and is recorded as skipped, so Resume doesn't start it. An error keeps
/// it paused.
pub fn resumed(state: &State, name: &str) -> Result<(), ErrorKind> {
    let Some(automation) = read(state, name)? else {
        return Ok(());
    };
    let When::Schedule(schedule) = &automation.when else {
        return Ok(());
    };
    let fires = armed_fires(state, name)?;
    let now = now_slot().map_err(failed)?;
    let last = fires
        .iter()
        .filter_map(|f| f.slot)
        .max()
        .max(Some(automation.armed));
    if let Some(slot) = schedule::due(schedule, now, last) {
        record(
            state,
            name,
            line(Some(slot), None, FireOutcome::Claimed, None, None),
        )?;
        record(
            state,
            name,
            line(
                Some(slot),
                None,
                FireOutcome::Skipped,
                None,
                Some("paused".into()),
            ),
        )?;
    }
    Ok(())
}

/// Starts a look at the user's pull requests on a job thread, if one is due
/// (every `POLL_MINUTES`) and none is under way.
fn poll_if_due(state: &mut State, name: &str, automation: &Automation, now: Slot) {
    let poll = state.polls.entry(name.to_owned()).or_default();
    if poll.running
        // Local time going back (the autumn clock change) is due, not a
        // wait of an hour.
        || poll
            .last
            .is_some_and(|last| (0..POLL_MINUTES).contains(&(minutes(now) - last)))
    {
        return;
    }
    poll.running = true;
    poll.last = Some(minutes(now));
    let events = state.events.clone();
    let (taskling, repo, arming) = (
        name.to_owned(),
        PathBuf::from(&automation.repo),
        automation.arming,
    );
    std::thread::spawn(move || {
        let result = look(&repo).map_err(|e| format!("{e:#}"));
        let _ = events.blocking_send(LoopEvent::Polled {
            name: taskling,
            arming,
            result,
        });
    });
}

/// What a look found: the repository on GitHub, and each of the user's open
/// pull requests (not from forks) whose head didn't move while its checks
/// were read, with where its required checks stand, or why they couldn't be
/// read.
pub struct Looked {
    pub github: String,
    pub prs: Vec<(MyPr, Result<Required, String>)>,
}

/// The job: `gh pr list`, `gh pr checks` for each pull request, then the
/// list again: a pull request whose head moved in between is left for the
/// next look (its checks may be the new commit's).
fn look(repo: &Path) -> anyhow::Result<Looked> {
    let remote = runs::push_remote(repo, "")?
        .ok_or_else(|| anyhow::anyhow!("{} has no remote", repo.display()))?;
    let github = git::gh_repo(&remote.push_url)
        .or_else(|| {
            std::env::var("TASKLINGS_GH_REPO")
                .ok()
                .filter(|r| !r.is_empty())
        })
        .ok_or_else(|| anyhow::anyhow!("its remote isn't a GitHub repository"))?;
    let list = || -> anyhow::Result<Vec<MyPr>> {
        gh::my_prs(&gh::run(
            repo,
            Some(&github),
            &[
                "pr",
                "list",
                "--author",
                "@me",
                "--state",
                "open",
                "--limit",
                "100",
                "--json",
                gh::MY_PR_FIELDS,
            ],
            GH_CALL_LIMIT,
        )?)
    };
    let before = list()?;
    let mut checked = Vec::new();
    for pr in before.into_iter().filter(|p| !p.is_cross_repository) {
        // A fork's head isn't a branch here: nothing to run on (left out above).
        let number = pr.number.to_string();
        let required = gh::output(
            repo,
            Some(&github),
            &[
                "pr",
                "checks",
                &number,
                "--required",
                "--json",
                gh::CHECK_FIELDS,
            ],
            GH_CALL_LIMIT,
        )
        .and_then(|out| gh::required_checks(&out))
        .map_err(|e| format!("#{}: {e:#}", pr.number));
        checked.push((pr, required));
    }
    let after = list()?;
    let prs = checked
        .into_iter()
        .filter(|(pr, _)| {
            after
                .iter()
                .any(|a| a.number == pr.number && a.head_ref_oid == pr.head_ref_oid)
        })
        .collect();
    Ok(Looked { github, prs })
}

/// A look came back: starts a run for each pull request whose required
/// checks finished with a failure, once per commit. A look made for an
/// earlier arming (the user changed or cleared it meanwhile) is dropped.
pub fn polled(
    state: &mut State,
    name: &str,
    arming: u64,
    result: Result<Looked, String>,
) -> (Vec<String>, bool) {
    state.polls.entry(name.to_owned()).or_default().running = false;
    // A look made for an arming that's since been changed or stopped says
    // nothing about this one.
    let automation = match read(state, name) {
        Ok(Some(a)) if matches!(a.when, When::CiFailed {}) && a.arming == arming => a,
        _ => return (Vec::new(), false),
    };
    let poll = state.polls.entry(name.to_owned()).or_default();
    let looked = match result {
        Ok(looked) => {
            poll.error = None;
            looked
        }
        Err(why) => {
            let changed = poll.error.as_deref() != Some(&why);
            poll.error = Some(why);
            return (Vec::new(), changed);
        }
    };
    let Ok(now) = now_slot() else {
        return (Vec::new(), false);
    };
    let (mut started, mut changed) = (Vec::new(), false);
    let mut errors = Vec::new();
    for (pr, required) in looked.prs {
        match required {
            Ok(Required::Failed(_)) => {}
            Ok(_) => continue,
            Err(why) => {
                errors.push(why);
                continue;
            }
        };
        let key = format!("{}@{}", looked.github, pr.head_ref_oid);
        let (run, fired) = fire_event(state, name, &automation, &pr, &key, now.day);
        started.extend(run);
        changed |= fired;
    }
    // One pull request's checks failing to read doesn't stop the others;
    // it shows on the page.
    let poll = state.polls.entry(name.to_owned()).or_default();
    let error = (!errors.is_empty()).then(|| errors.join("; "));
    changed |= poll.error != error;
    poll.error = error;
    (started, changed)
}

/// Commits Tasklings approved to push, read strictly from the push ledger
/// (written before every push, kept through removals), plus those older run
/// records name.
fn own_pushes(state: &State) -> Result<BTreeSet<String>, ErrorKind> {
    let path = store::pushes_path(&state.base);
    let mut pushed = BTreeSet::new();
    for line in ledger_lines(&path, store::PUSHES)? {
        let v: Value = serde_json::from_str(&line).map_err(|e| {
            failed(format!(
                "{}: a line that doesn't parse ({e})",
                path.display()
            ))
        })?;
        let oid = v["oid"]
            .as_str()
            .ok_or_else(|| failed(format!("{}: a line without a commit", path.display())))?;
        pushed.insert(oid.to_owned());
    }
    Ok(pushed)
}

/// A branch name fit to start from and to pass on as an input: plain
/// characters, not too long (GitHub's text never reaches a prompt raw).
fn plain_branch(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= BRANCH_MAX
        && name.chars().all(|c| BRANCH_CHARS.contains(c))
        && !name.starts_with('-')
        && !name.contains("..")
}

/// One failed commit: started once. A start or a failure to start spends
/// it; a skip (not pulled yet, paused, a cap) is tried again on the next
/// look, its reason recorded once.
fn fire_event(
    state: &mut State,
    name: &str,
    automation: &Automation,
    pr: &MyPr,
    key: &str,
    today: Day,
) -> (Option<String>, bool) {
    let fires = match armed_fires(state, name) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("tasklings: automation for {name}: {err}; not starting anything");
            return (None, false);
        }
    };
    let mine: Vec<&Fire> = fires
        .iter()
        .filter(|f| f.event.as_deref() == Some(key))
        .collect();
    if mine.iter().any(|f| {
        matches!(
            f.outcome,
            FireOutcome::Started | FireOutcome::Failed | FireOutcome::Claimed
        )
    }) {
        return (None, false);
    }
    let last_skip = mine.last().and_then(|f| f.why.clone());
    let skip = |state: &State, skip: Skip| -> (Option<String>, bool) {
        if last_skip.as_deref() == Some(skip.why.as_str()) {
            return (None, false);
        }
        let mut fire = line(None, Some(key), FireOutcome::Skipped, None, Some(skip.why));
        fire.pr = Some(pr.number);
        fire.needs_you = skip.needs_you;
        if let Err(err) = record(state, name, fire) {
            eprintln!("tasklings: automation for {name}: {err}");
        }
        (None, true)
    };
    match own_pushes(state) {
        Ok(pushed) if pushed.contains(&pr.head_ref_oid) => {
            return skip(state, Skip::routine("Tasklings pushed this commit"));
        }
        Ok(_) => {}
        Err(err) => {
            return skip(
                state,
                Skip::yours(format!("couldn't tell whether Tasklings pushed it ({err})")),
            );
        }
    }
    if !plain_branch(&pr.head_ref_name) {
        return skip(
            state,
            Skip::yours("its branch name has characters Tasklings won't pass on"),
        );
    }
    // The run starts at exactly the commit that failed: the user's local
    // branch must be there (no fetching or moving their checkout unattended).
    let tip = git::run(
        Path::new(&automation.repo),
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{}", pr.head_ref_name),
        ],
    )
    .ok();
    if tip.as_deref() != Some(pr.head_ref_oid.as_str()) {
        return skip(
            state,
            Skip::routine(format!(
                "your local {} isn't at the commit that failed ({}); it runs once you pull it",
                pr.head_ref_name,
                &pr.head_ref_oid[..7]
            )),
        );
    }
    match refused(state, name, automation, today) {
        Ok(None) => {}
        Ok(Some(why)) => return skip(state, why),
        Err(err) => return skip(state, Skip::yours(err.to_string())),
    }
    let mut claim = line(None, Some(key), FireOutcome::Claimed, None, None);
    claim.pr = Some(pr.number);
    if let Err(err) = record(state, name, claim.clone()) {
        eprintln!("tasklings: automation for {name}: {err}; not starting anything");
        return (None, false);
    }
    // Inputs: the ones the user set, then the event's own, which win: the
    // pull request's number and its (checked) branch name are facts of this
    // event, filled in only where the recipe declares them. Check names stay
    // out (GitHub's text). Blanks, from an arming before they were dropped,
    // are no value.
    let declared: Vec<&str> = automation
        .recipe
        .inputs
        .iter()
        .map(|i| i.name.as_str())
        .collect();
    let mut inputs: BTreeMap<String, String> = automation
        .inputs
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (input, value) in [
        ("branch", pr.head_ref_name.clone()),
        ("pr", pr.number.to_string()),
    ] {
        if declared.contains(&input) {
            inputs.insert(input.to_owned(), value);
        }
    }
    let launch = Launch {
        base: &pr.head_ref_name,
        at: Some(&pr.head_ref_oid),
        inputs: inputs.into_iter().collect(),
        started_by: StartedBy::Event,
    };
    (start(state, name, automation, launch, &claim, today), true)
}
