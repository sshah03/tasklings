//! Teach: the user's corrections of a taskling (in one of its runs, or a
//! session they pick) become a suggested change to its recipe, shown as a
//! diff; nothing changes until they apply it. One distiller pass on a job
//! thread, like hatch passes. A suggestion may only tighten the recipe
//! (`spec::loosens`), and applies only to the exact recipe it was made from.

use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tasklings_core::distill::{self, Draft};
use tasklings_core::spec::{self, Taskling};
use tasklings_core::trace;

use super::main_loop::Event;
use super::protocol::ErrorKind;
use super::state::State;
use super::{hatches, runs, tasklings};
use crate::distill::{self as passes, Request, Source};
use crate::{launch, store};

/// The request, written first.
const REQUEST: &str = "teach.json";
/// The proposed recipe, once the pass has run and it passed the checks.
const PROPOSED: &str = "proposed.json";
/// Why a proposal was refused (it would loosen the recipe).
const REFUSED: &str = "refused.json";
/// The pass found nothing to change.
const UNCHANGED: &str = "unchanged.json";
/// Why the pass failed.
const ERROR: &str = "error.json";

/// What a suggestion was asked for: from which session and turns, and the
/// exact recipe it was made from (Apply refuses if the recipe differs at
/// all, hand edits included).
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    session: String,
    from: usize,
    to: usize,
    started_ms: u64,
    corrections: String,
    recipe: Taskling,
}

fn failed(why: impl std::fmt::Display) -> ErrorKind {
    ErrorKind::Failed(why.to_string())
}

fn invalid(why: impl Into<String>) -> ErrorKind {
    ErrorKind::InvalidParams(why.into())
}

fn write(path: &Path, value: &impl Serialize) -> anyhow::Result<()> {
    let text = serde_json::to_string_pretty(value).expect("JSON serializes") + "\n";
    store::write_atomic(path, &text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> anyhow::Result<T> {
    let text = fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}

/// Checks the name before any path is made from it.
fn checked(name: &str, id: &str) -> Result<(), ErrorKind> {
    if let Some(problem) = spec::name_problems(name).first() {
        return Err(invalid(problem.to_string()));
    }
    if !trace::is_plain_id(id) {
        return Err(invalid("`id` isn't a suggestion ID"));
    }
    Ok(())
}

/// What the user corrected in turns `from` to `to` of `session`, one per
/// line, for the pass: their send-backs (with the whole reason), interrupts,
/// declines and redirects; in one of the taskling's runs (here or removed),
/// every prompt they typed after the run's own (not a background result
/// Claude Code delivered as one). A refusal by Claude Code's
/// classifier or a rule isn't the user's, so it isn't listed.
fn corrections(
    state: &State,
    name: &str,
    text: &str,
    from: usize,
    to: usize,
    session: &str,
) -> Result<String, ErrorKind> {
    let read = trace::read(text);
    let mut lines: Vec<String> = trace::corrections(&read)
        .iter()
        .filter(|c| {
            let turn = match c {
                trace::Correction::Interrupted { turn, .. }
                | trace::Correction::Declined { turn, .. }
                | trace::Correction::Redirect { turn }
                | trace::Correction::SentBack { turn, .. } => *turn,
                trace::Correction::Denied { .. } => return false,
            };
            (from..=to).contains(&turn)
        })
        .map(|c| match c {
            trace::Correction::SentBack {
                turn,
                reason: Some(why),
            } => {
                format!("- after turn {turn}: you sent the work back, saying: {why}")
            }
            other => format!("- {}", trace::correction_line(other)),
        })
        .collect();
    let names = [name.to_owned()];
    let of_a_run = runs::records(state, &names)?
        .remove(name)
        .expect("asked for by name")
        .iter()
        .any(|r| r.session.as_deref() == Some(session));
    if of_a_run {
        for turn in read
            .turns
            .iter()
            .skip(1)
            .filter(|t| !t.notification && (from..=to).contains(&t.number))
        {
            if let Some(prompt) = &turn.prompt {
                let first: String = prompt
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(300)
                    .collect();
                lines.push(format!("- turn {}: you wrote: {first}", turn.number));
            }
        }
    }
    Ok(if lines.is_empty() {
        "(None recorded. Compare the session with the recipe and fold in what the user did differently.)".to_owned()
    } else {
        lines.join("\n")
    })
}

/// Starts a suggestion from `session` (turns `from` to `to`).
pub fn start(
    state: &mut State,
    name: &str,
    session: &str,
    from: Option<usize>,
    to: Option<usize>,
) -> Result<Value, ErrorKind> {
    let current = tasklings::load(state, name)?;
    if !trace::is_plain_id(session) {
        return Err(invalid("`session` isn't a session ID"));
    }
    // One snapshot of the exact file in the store for both inputs.
    let path = store::trace_path(&state.base, session);
    let text =
        fs::read_to_string(&path).map_err(|e| invalid(format!("no session {session} ({e})")))?;
    let mut source = Source::load(
        &state.base,
        &Request {
            which: path.to_string_lossy().into_owned(),
            description: Some(format!(
                "Fold the user's corrections into the recipe of {name}."
            )),
            from,
            to,
        },
    )
    .map_err(|e| invalid(format!("{e:#}")))?;
    let corrections = corrections(state, name, &text, source.from, source.to, session)?;
    let id = launch::new_session_id().map_err(|e| failed(format!("{e:#}")))?;
    let dir = store::suggestion_dir(&state.base, name, &id);
    store::create_private_dir(&dir).map_err(|e| failed(format!("{}: {e}", dir.display())))?;
    let asked = Asked {
        session: session.to_owned(),
        from: source.from,
        to: source.to,
        started_ms: runs::now_ms(),
        corrections: corrections.clone(),
        recipe: current.clone(),
    };
    write(&dir.join(REQUEST), &asked).map_err(|e| failed(format!("{e:#}")))?;
    source.save_in(&dir).map_err(|e| failed(format!("{e:#}")))?;
    state.teaching.insert(id.clone(), (name.to_owned(), None));
    let events = state.events.clone();
    let (job, taskling) = (id.clone(), name.to_owned());
    let started = events.clone();
    let started_id = id.clone();
    let pid_file = dir.join(hatches::PID_FILE);
    source.on_start = Some(Box::new(move |pid| {
        // On disk too, so the next daemon can stop it if this one dies.
        let _ = store::write_atomic(&pid_file, &pid.to_string());
        let _ = started.blocking_send(Event::TeachStarted {
            id: started_id.clone(),
            pid,
        });
    }));
    let quitting = state.quitting.clone();
    std::thread::spawn(move || {
        // (A panic ends the daemon: rule 8, the hook in `daemon::serve`.)
        let error = propose(&dir, &source, &current, &corrections)
            .err()
            .map(|e| format!("{e:#}"));
        let _ = fs::remove_file(dir.join(hatches::PID_FILE));
        if let Some(why) = &error {
            eprintln!("tasklings: teaching {taskling}: {why}");
            // Not into a folder removed meanwhile (the taskling was removed),
            // nor as this daemon quits: that reads as interrupted.
            if dir.is_dir() && !quitting.load(Ordering::SeqCst) {
                let _ = write(&dir.join(ERROR), &json!({ "message": why }));
            }
        }
        let _ = events.blocking_send(Event::Taught { id: job });
    });
    Ok(json!({ "id": id }))
}

/// Stops Teach passes a previous daemon left running (it panicked or was
/// killed); their suggestions then read as interrupted.
pub fn stop_orphans(base: &Path) {
    let Ok(tasklings) = fs::read_dir(store::tasklings_dir(base)) else {
        return;
    };
    for taskling in tasklings.filter_map(Result::ok) {
        let name = taskling.file_name().to_string_lossy().into_owned();
        // Only taskling folders (a stray `.DS_Store` isn't one).
        if !tasklings_core::spec::name_problems(&name).is_empty() {
            continue;
        }
        let Ok(suggestions) = fs::read_dir(store::suggestions_dir(base, &name)) else {
            continue;
        };
        for suggestion in suggestions.filter_map(Result::ok) {
            hatches::stop_orphan_pass(&suggestion.path().join(hatches::PID_FILE));
        }
    }
}

/// The job: the pass, then the checks; the outcome on disk, unless the
/// suggestion (or its taskling) was removed meanwhile.
fn propose(
    dir: &Path,
    source: &Source,
    current: &Taskling,
    corrections: &str,
) -> anyhow::Result<()> {
    let draft = passes::teach(source, &Draft::from_taskling(current), corrections)?;
    let proposed = distill::taught(current, &draft);
    if !dir.is_dir() {
        return Ok(());
    }
    let loosens = spec::loosens(current, &proposed);
    if !loosens.is_empty() {
        return write(&dir.join(REFUSED), &json!({ "loosens": loosens }));
    }
    let problems = spec::validate(&proposed);
    anyhow::ensure!(
        problems.is_empty(),
        "the suggested recipe has problems: {}",
        problems
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    );
    if spec::changed_sections(current, &proposed).is_empty() {
        return write(&dir.join(UNCHANGED), &json!({}));
    }
    write(&dir.join(PROPOSED), &proposed)
}

/// A pass's `claude` started: remember it, so it can be stopped.
pub fn started(state: &mut State, id: &str, pid: u32) {
    match state.teaching.get_mut(id) {
        Some(job) => job.1 = Some(pid),
        // Dismissed (or its taskling removed) while it started: stop it.
        None => hatches::kill_group(pid),
    }
}

/// A job finished: it's no longer running (its files say how it went).
pub fn taught(state: &mut State, id: &str) {
    state.teaching.remove(id);
}

/// Stops a running pass, if `id` is one.
fn stop(state: &mut State, id: &str) {
    if let Some((_, pid)) = state.teaching.remove(id)
        && let Some(pid) = pid
    {
        hatches::kill_group(pid);
    }
}

/// Stops every pass of `name` (it's being removed), or every pass (the
/// daemon is stopping).
pub fn stop_all(state: &mut State, name: Option<&str>) {
    let ids: Vec<String> = state
        .teaching
        .iter()
        .filter(|(_, (n, _))| name.is_none_or(|name| n == name))
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        stop(state, &id);
    }
}

/// A taskling's suggestions, newest first, for its page. One whose files
/// are damaged shows as failed, with why, and can be dismissed.
pub fn list(state: &State, name: &str, current: &Taskling) -> Vec<Value> {
    let Ok(entries) = fs::read_dir(store::suggestions_dir(&state.base, name)) else {
        return Vec::new();
    };
    let mut found: Vec<(u64, Value)> = entries
        .filter_map(Result::ok)
        .map(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            let dir = e.path();
            let asked: anyhow::Result<Asked> = read(&dir.join(REQUEST));
            let (started, mut row) = match &asked {
                Ok(a) => (
                    a.started_ms,
                    json!({ "id": id, "session": a.session, "from_version": a.recipe.version, "started_ms": a.started_ms }),
                ),
                Err(_) => (0, json!({ "id": id, "session": "", "from_version": 0, "started_ms": 0 })),
            };
            let stage = || -> anyhow::Result<Value> {
                let asked = asked.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?;
                if dir.join(PROPOSED).is_file() {
                    let proposed: Taskling = read(&dir.join(PROPOSED))?;
                    return Ok(json!({
                        "stage": "ready",
                        "changes": spec::changed_sections(current, &proposed),
                        "proposed": proposed,
                        // Made from another recipe than this one: it can't apply.
                        "stale": asked.recipe != *current,
                    }));
                }
                if dir.join(REFUSED).is_file() {
                    let refused: Value = read(&dir.join(REFUSED))?;
                    return Ok(json!({ "stage": "refused", "loosens": refused["loosens"] }));
                }
                if dir.join(UNCHANGED).is_file() {
                    return Ok(json!({ "stage": "unchanged" }));
                }
                if dir.join(ERROR).is_file() {
                    let error: Value = read(&dir.join(ERROR))?;
                    return Ok(json!({ "stage": "failed", "error": error["message"] }));
                }
                if state.teaching.contains_key(&id) {
                    return Ok(json!({ "stage": "running" }));
                }
                // The daemon stopped while its pass ran.
                Ok(json!({ "stage": "failed", "error": "interrupted; dismiss it and teach again" }))
            };
            let detail = stage().unwrap_or_else(|e| json!({ "stage": "failed", "error": format!("can't be read: {e:#}") }));
            if let (Some(row), Some(detail)) = (row.as_object_mut(), detail.as_object()) {
                row.extend(detail.clone());
            }
            (started, row)
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, v)| v).collect()
}

/// Applies a suggestion: its proposed recipe becomes a new version, through
/// `save`, only if the recipe is exactly the one it was made from.
/// Checked again for loosening.
pub fn apply(state: &mut State, name: &str, id: &str) -> Result<Value, ErrorKind> {
    checked(name, id)?;
    let dir = store::suggestion_dir(&state.base, name, id);
    let asked: Asked =
        read(&dir.join(REQUEST)).map_err(|_| invalid(format!("{name} has no suggestion {id}")))?;
    let proposed: Taskling =
        read(&dir.join(PROPOSED)).map_err(|_| invalid("that suggestion isn't ready"))?;
    let current = tasklings::load(state, name)?;
    if asked.recipe != current {
        return Err(invalid(format!(
            "{name} changed since this was suggested (it was version {}, it's version {} now); teach again",
            asked.recipe.version, current.version
        )));
    }
    if !spec::loosens(&current, &proposed).is_empty() {
        return Err(invalid("that suggestion would loosen the recipe"));
    }
    let mut result = tasklings::save(
        state,
        name,
        serde_json::to_value(&proposed).expect("a spec serializes"),
    )?;
    // Saved: the suggestion is done. If its folder can't go, say so beside
    // the new version rather than fail what already happened.
    if let Err(e) = fs::remove_dir_all(&dir) {
        result["export_error"] = json!(format!(
            "applied, but couldn't remove the suggestion ({}: {e})",
            dir.display()
        ));
    }
    Ok(result)
}

/// Throws a suggestion away, stopping its pass if it's still running.
pub fn dismiss(state: &mut State, name: &str, id: &str) -> Result<Value, ErrorKind> {
    checked(name, id)?;
    let dir = store::suggestion_dir(&state.base, name, id);
    if !dir.is_dir() {
        return Err(invalid(format!("{name} has no suggestion {id}")));
    }
    stop(state, id);
    fs::remove_dir_all(&dir).map_err(|e| failed(format!("removing {}: {e}", dir.display())))?;
    Ok(json!({ "dismissed": true }))
}
