//! Hatch attempts as steps over saved state (checkpoint C). Each attempt is
//! a directory under `drafts/`; its stage is derived from which files exist
//! (`core::hatch`), so a restart loses nothing. Passes run as jobs: one
//! thread each, reporting back to the loop.
//!
//! Files: `hatch.json` (the frozen source), `pass1.json`, `draft.json` (the
//! user's edits), `pass2.json`, `interview.json`, `pass3.json`,
//! `installed.json`, `costs.jsonl` (what each try cost), and
//! `passN.error.json` when a pass fails.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use tasklings_core::compile::{MARKER, Root, compile};
use tasklings_core::distill::{self, Answers, Draft, Questions};
use tasklings_core::hatch::{self, Files, Stage};
use tasklings_core::spec::Actions;
use tasklings_core::spec::{self, Engine};
use tasklings_core::trace::is_plain_id;

use super::main_loop::Event;
use super::protocol::ErrorKind;
use super::state::{Job, State};
use crate::distill::{self as passes, Request, Source};
use crate::{export, launch, store};

const ENGINE: Engine = Engine::Claude;

/// The running pass's `claude` process group, while it runs.
pub(super) const PID_FILE: &str = "pass.pid";

/// Written when an attempt is discarded while its pass still runs: the
/// attempt is gone from then on, and its directory is removed when the pass
/// ends, or by the next daemon if this one dies first.
const DISCARDED: &str = "discarded";

/// Whether `dir` holds a live attempt.
fn is_attempt(dir: &Path) -> bool {
    dir.join("hatch.json").is_file() && !dir.join(DISCARDED).exists()
}

/// Whether attempt `id` still exists.
pub fn exists(state: &State, id: &str) -> bool {
    is_plain_id(id) && is_attempt(&store::attempt_dir(&state.base, id))
}

/// Stops passes a previous daemon left running (it panicked or was killed),
/// and removes attempts it discarded but couldn't finish removing.
pub fn stop_orphans(base: &Path) {
    let Ok(entries) = fs::read_dir(store::attempt_dir(base, "")) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        stop_orphan_pass(&entry.path().join(PID_FILE));
        if entry.path().join(DISCARDED).exists() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Stops the distiller pass whose PID `file` holds, if a previous daemon
/// left it running (Teach's passes are recorded the same way), and removes
/// the file.
pub(super) fn stop_orphan_pass(file: &Path) {
    let Some(pid) = fs::read_to_string(file)
        .ok()
        .and_then(|p| p.trim().parse::<u32>().ok())
    else {
        return;
    };
    // PIDs get reused, and the user runs claude too: only a process
    // started with the distiller's own flags is ours.
    let command = std::process::Command::new("ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    match command {
        Ok(command) => {
            if command.contains("--json-schema") && command.contains("--no-session-persistence") {
                kill_group(pid);
            }
            let _ = fs::remove_file(file);
        }
        // Can't tell: leave the file for the next start.
        Err(err) => eprintln!("tasklings: checking pass {pid}: {err}"),
    }
}

fn failed(err: impl std::fmt::Display) -> ErrorKind {
    ErrorKind::Failed(err.to_string())
}

fn invalid(why: impl Into<String>) -> ErrorKind {
    ErrorKind::InvalidParams(why.into())
}

fn dir(state: &State, id: &str) -> Result<PathBuf, ErrorKind> {
    if !is_plain_id(id) {
        return Err(invalid("`id` isn't a hatch ID"));
    }
    let dir = store::attempt_dir(&state.base, id);
    if !is_attempt(&dir) {
        return Err(invalid(format!("no hatch `{id}`")));
    }
    Ok(dir)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, ErrorKind> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| failed(format!("{}: {err}", path.display()))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(failed(format!("reading {}: {err}", path.display()))),
    }
}

fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<(), ErrorKind> {
    let text = serde_json::to_string_pretty(value).expect("JSON serializes") + "\n";
    store::write_atomic(path, &text).map_err(|err| failed(format!("{}: {err}", path.display())))
}

fn stage_of(dir: &Path) -> Stage {
    let has = |name: &str| dir.join(name).is_file();
    hatch::stage(Files {
        pass1: has("pass1.json"),
        pass2: has("pass2.json"),
        interview: has("interview.json"),
        pass3: has("pass3.json"),
        installed: has("installed.json"),
    })
}

/// The recipe as the user last left it: their edits, else pass 1's draft.
fn current_draft(dir: &Path) -> Result<Option<Draft>, ErrorKind> {
    match read_json(&dir.join("draft.json"))? {
        Some(draft) => Ok(Some(draft)),
        None => read_json(&dir.join("pass1.json")),
    }
}

/// Refuses unless the attempt is at `stage` with no pass running, so a pass
/// result can never land on inputs the user has since changed.
fn expect_stage(state: &State, id: &str, dir: &Path, stage: Stage) -> Result<(), ErrorKind> {
    if state.jobs.contains_key(id) {
        return Err(invalid("a pass is still running; wait for it or cancel it"));
    }
    let now = stage_of(dir);
    if now != stage {
        return Err(invalid(format!(
            "the hatch is at `{}`, not `{}`",
            now.name(),
            stage.name()
        )));
    }
    Ok(())
}

/// Everything a client shows for an attempt.
pub fn snapshot(state: &State, id: &str) -> Result<Value, ErrorKind> {
    let dir = dir(state, id)?;
    let source = Source::open(&dir).map_err(|e| failed(format!("{e:#}")))?;
    let stage = stage_of(&dir);
    let running = state.jobs.get(id).map(|j| j.pass);
    let error = (1..=3)
        .find_map(|pass| {
            read_json::<Value>(&dir.join(format!("pass{pass}.error.json")))
                .ok()
                .flatten()
                .map(|e| json!({ "pass": pass, "message": e["message"] }))
        })
        .or_else(|| {
            // Waiting on a pass that isn't running and didn't fail: the
            // daemon stopped or crashed under it.
            let pass = stage.pending_pass().filter(|_| running.is_none())?;
            Some(json!({ "pass": pass, "message": "interrupted: the daemon stopped during this pass" }))
        });
    let interview: Option<Value> = read_json(&dir.join("interview.json"))?;
    let final_draft: Option<Draft> = read_json(&dir.join("pass3.json"))?;
    // What pass 3 changed against the recipe the user reviewed.
    let changes = match (&final_draft, current_draft(&dir)?) {
        (Some(after), Some(before)) => Some(distill::changes(&before, after)),
        _ => None,
    };
    Ok(json!({
        "id": id,
        "session": source.session_id,
        "from": source.from,
        "to": source.to,
        "describe": source.description,
        "place": source.place,
        // The sites its runs could use in the user's Chrome, and whether
        // the session used the browser at all.
        "browser": { "sites": source.browser_sites, "used": source.browser_used, "acted": source.browser_acted },
        // The connector tools its runs may read with, and the others it used.
        "connectors": { "reads": source.connector_reads, "acts": source.connector_acts },
        "stage": stage.name(),
        "running": running,
        "error": error,
        "cost_usd": passes::cost(&dir),
        "draft": current_draft(&dir)?,
        "questions": read_json::<Questions>(&dir.join("pass2.json"))?,
        "answers": interview.map(|i| i["answers"].clone()),
        // What a run of the final recipe couldn't do (`gh` writes).
        "gh_writes": final_draft.as_ref().map(|d| spec::gh_writes(&d.to_taskling(ENGINE))),
        // What a run of it would do without asking (its Permissions).
        "allowed": final_draft.as_ref().map(|d| tasklings_core::compile::run_allowed(&d.to_taskling(ENGINE))),
        // The Claude Code permission mode its runs would start in.
        "mode": final_draft.as_ref().map(|_| super::runs::mode_shown(state)),
        "final": final_draft,
        "changes": changes,
        "installed": read_json::<Value>(&dir.join("installed.json"))?,
    }))
}

/// Whether an attempt from `session` is still under way (not installed or
/// discarded): resuming it shows the session's turns.
pub fn unfinished_for(state: &State, session: &str) -> Result<bool, ErrorKind> {
    let listed = list(state)?;
    Ok(listed["hatches"]
        .as_array()
        .expect("hatch.list lists")
        .iter()
        .any(|a| a["session"] == session && a["stage"] != "installed"))
}

pub fn list(state: &State) -> Result<Value, ErrorKind> {
    let root = store::attempt_dir(&state.base, "");
    let mut attempts: Vec<(std::time::SystemTime, Value)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.filter_map(Result::ok) {
            let id = entry.file_name().to_string_lossy().into_owned();
            let source_file = entry.path().join("hatch.json");
            let Ok(created) = fs::metadata(&source_file).and_then(|m| m.modified()) else {
                continue; // not an attempt (e.g. `tasklings distill` output)
            };
            if entry.path().join(DISCARDED).exists() {
                continue;
            }
            // One unreadable attempt shouldn't hide the others.
            let source = match Source::open(&entry.path()) {
                Ok(source) => source,
                Err(err) => {
                    eprintln!("tasklings: skipping hatch {id}: {err:#}");
                    continue;
                }
            };
            attempts.push((
                created,
                json!({
                    "id": id,
                    "session": source.session_id,
                    // Which part of the session, so one of several attempts
                    // from a long session can be told apart and picked.
                    "from": source.from,
                    "to": source.to,
                    "describe": source.description,
                    "stage": stage_of(&entry.path()).name(),
                    "running": state.jobs.get(&id).map(|j| j.pass),
                }),
            ));
        }
    }
    // Newest first, so a client resuming a session picks its latest attempt.
    attempts.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(json!({ "hatches": attempts.into_iter().map(|(_, a)| a).collect::<Vec<_>>() }))
}

pub fn start(
    state: &mut State,
    session: &str,
    from: Option<usize>,
    to: Option<usize>,
    describe: Option<String>,
) -> Result<Value, ErrorKind> {
    if !is_plain_id(session) {
        return Err(invalid("`session` isn't a session ID"));
    }
    let request = Request {
        // The exact file in the store, never one the CLI's resolver might
        // find first in the daemon's working directory.
        which: store::trace_path(&state.base, session)
            .to_string_lossy()
            .into_owned(),
        description: describe,
        from,
        to,
    };
    let mut source = Source::load(&state.base, &request).map_err(|e| invalid(format!("{e:#}")))?;
    let id = launch::new_session_id().map_err(|e| failed(format!("{e:#}")))?;
    let dir = store::attempt_dir(&state.base, &id);
    source.save_in(&dir).map_err(|e| failed(format!("{e:#}")))?;
    spawn_pass(state, &id, 1);
    Ok(json!({ "id": id }))
}

/// Step 2: the user's edited recipe replaces the draft.
pub fn edit(state: &mut State, id: &str, draft: Value) -> Result<Value, ErrorKind> {
    let dir = dir(state, id)?;
    expect_stage(state, id, &dir, Stage::Review)?;
    let draft: Draft = serde_json::from_value(draft).map_err(|e| invalid(format!("draft: {e}")))?;
    let source = Source::open(&dir).map_err(|e| failed(format!("{e:#}")))?;
    let problems = distill::check(&draft, source.turns(), ENGINE);
    if !problems.is_empty() {
        let list: Vec<String> = problems.iter().map(ToString::to_string).collect();
        return Err(invalid(list.join("; ")));
    }
    write_json(&dir.join("draft.json"), &draft)?;
    snapshot(state, id)
}

/// Step 2 → 3: ask pass 2 for the questions about the current recipe.
pub fn questions(state: &mut State, id: &str) -> Result<Value, ErrorKind> {
    let dir = dir(state, id)?;
    expect_stage(state, id, &dir, Stage::Review)?;
    spawn_pass(state, id, 2);
    snapshot(state, id)
}

/// Back to the recipe (`review`) or the questions (`interview`), to change
/// them: the later passes' results go, and going on runs those passes again.
pub fn back(state: &mut State, id: &str, to: &str) -> Result<Value, ErrorKind> {
    let dir = dir(state, id)?;
    if state.jobs.contains_key(id) {
        return Err(invalid("a pass is still running; wait for it or cancel it"));
    }
    let to = match to {
        "review" => Stage::Review,
        "interview" => Stage::Interview,
        other => {
            return Err(invalid(format!(
                "can't go back to `{other}`: only `review` or `interview`"
            )));
        }
    };
    let now = stage_of(&dir);
    let gone = hatch::back(now, to).ok_or_else(|| {
        invalid(format!(
            "the hatch is at `{}`; it can't go back to `{}`",
            now.name(),
            to.name()
        ))
    })?;
    for name in gone {
        match fs::remove_file(dir.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(failed(format!("removing {name}: {e}")));
            }
            _ => {}
        }
    }
    snapshot(state, id)
}

/// Step 3: save the answers with the questions they answer, then pass 3.
pub fn answer(state: &mut State, id: &str, answers: Value) -> Result<Value, ErrorKind> {
    let dir = dir(state, id)?;
    expect_stage(state, id, &dir, Stage::Interview)?;
    let answers: Answers =
        serde_json::from_value(answers).map_err(|e| invalid(format!("answers: {e}")))?;
    let questions: Questions =
        read_json(&dir.join("pass2.json"))?.ok_or_else(|| failed("pass2.json is missing"))?;
    let problems = distill::check_answers(&questions, &answers);
    if !problems.is_empty() {
        let list: Vec<String> = problems.iter().map(ToString::to_string).collect();
        return Err(invalid(list.join("; ")));
    }
    write_json(
        &dir.join("interview.json"),
        &json!({ "questions": questions, "answers": answers }),
    )?;
    spawn_pass(state, id, 3);
    snapshot(state, id)
}

/// Step 4: save the spec first (the source of truth), then export it. An
/// install that failed part-way can be finished by the same attempt.
pub fn install(
    state: &mut State,
    id: &str,
    name: &str,
    look: Option<Value>,
    actions: Actions,
) -> Result<Value, ErrorKind> {
    let dir = dir(state, id)?;
    // Installed before, but that taskling has since been removed from the
    // library: installing again (under any name) brings it back.
    let reinstall = stage_of(&dir) == Stage::Installed
        && !state.jobs.contains_key(id)
        && read_json::<Value>(&dir.join("installed.json"))?
            .and_then(|i| i["name"].as_str().map(str::to_owned))
            .is_some_and(|was| {
                spec::name_problems(&was).is_empty()
                    && !store::taskling_path(&state.base, &was).exists()
            });
    if reinstall {
        // Back to naming for good: a reinstall that stops half way is then
        // retried like any install, with its recovery.
        fs::remove_file(dir.join("installed.json")).map_err(|e| failed(e.to_string()))?;
    }
    expect_stage(state, id, &dir, Stage::Naming)?;
    if let Some(problem) = spec::name_problems(name).first() {
        return Err(invalid(problem.to_string()));
    }
    let home = state.home.clone();
    let spec_path = store::taskling_path(&state.base, name);
    let source_path = store::taskling_source_path(&state.base, name);
    // Ours if a previous try by this attempt got as far as saving the spec.
    let ours = read_json::<Value>(&source_path)?.is_some_and(|s| s["hatch"] == id);
    let foreign_export = [Root::ClaudeSkills, Root::AgentsSkills]
        .iter()
        .any(|&root| {
            let dir = store::export_root(&home, root).join(name);
            dir.exists() && !(ours && dir.join(MARKER).exists())
        });
    if (spec_path.exists() && !ours) || foreign_export {
        return Err(invalid(format!(
            "there's already a taskling or skill called {name}"
        )));
    }
    let final_draft: Draft =
        read_json(&dir.join("pass3.json"))?.ok_or_else(|| failed("pass3.json is missing"))?;
    let source = Source::open(&dir).map_err(|e| failed(format!("{e:#}")))?;
    let mut taskling = final_draft.to_taskling(ENGINE);
    taskling.name = name.to_owned();
    taskling.place = source.place;
    // The sites it went to: its runs get the browser there, and clicks,
    // typing and scripts ask unless the user allowed them at Review (they
    // mean nothing without a site).
    taskling.tools.browser.sites = source.browser_sites.clone();
    if !taskling.tools.browser.sites.is_empty() {
        taskling.tools.browser.actions = actions;
    }
    taskling.tools.connectors = source.connector_reads.clone();
    taskling.look = match look {
        Some(Value::Null) | None => None,
        Some(look) => {
            Some(serde_json::from_value(look).map_err(|e| invalid(format!("look: {e}")))?)
        }
    };
    // Only the look can be wrong here: the draft and the name were checked.
    let problems = spec::validate(&taskling);
    if !problems.is_empty() {
        let list: Vec<String> = problems.iter().map(ToString::to_string).collect();
        return Err(invalid(list.join("; ")));
    }

    let text = format!(
        "# Hatched by Tasklings from session {}.\n\
         # Edit it, then run `tasklings compile` on this file to update the skill.\n\n{}",
        source.session_id,
        toml::to_string_pretty(&taskling).map_err(failed)?
    );
    // Where it came from first, so a retry after a failure below knows the
    // spec is this attempt's own.
    write_json(
        &source_path,
        &json!({
            "session": source.session_id,
            "from": source.from,
            "to": source.to,
            "describe": source.description,
            "hatch": id,
            "draft": final_draft,
        }),
    )?;
    store::write_atomic(&spec_path, &text).map_err(failed)?;
    let compiled = compile(&taskling);
    let written = export::write(&compiled, &home).map_err(|err| {
        failed(format!(
            "saved {}, but couldn't install the skill ({err:#}); fix that and try again",
            spec_path.display()
        ))
    })?;
    let installed = json!({
        "name": name,
        "spec": spec_path,
        "files": written,
        "dropped_tools": compiled.dropped_tools,
    });
    write_json(&dir.join("installed.json"), &installed)?;
    Ok(installed)
}

/// Throws an attempt away: stops its pass and removes its directory. An
/// installed taskling stays (it has its own `source.json`).
pub fn discard(state: &mut State, id: &str) -> Result<Value, ErrorKind> {
    let dir = dir(state, id)?;
    if let Some(job) = state.jobs.get_mut(id) {
        // Running: mark it gone (durably, before replying), stop it, and
        // remove the attempt when the pass has ended.
        store::write_atomic(&dir.join(DISCARDED), "").map_err(failed)?;
        job.cancelled = true;
        job.discarded = true;
        if let Some(pid) = job.pid {
            kill_group(pid);
        }
    } else {
        fs::remove_dir_all(&dir).map_err(|e| failed(format!("removing {}: {e}", dir.display())))?;
    }
    Ok(json!({ "discarded": true }))
}

/// Runs the pass the attempt is stuck on again.
pub fn retry(state: &mut State, id: &str) -> Result<Value, ErrorKind> {
    let dir = dir(state, id)?;
    if state.jobs.contains_key(id) {
        return Err(invalid("a pass is still running"));
    }
    let pass = match stage_of(&dir) {
        Stage::Review if dir.join("pass2.error.json").is_file() => 2,
        stage => stage
            .pending_pass()
            .ok_or_else(|| invalid("nothing to retry at this stage"))?,
    };
    spawn_pass(state, id, pass);
    snapshot(state, id)
}

/// Stops the running pass; the attempt stays, ready to retry.
pub fn cancel(state: &mut State, id: &str) -> Result<Value, ErrorKind> {
    dir(state, id)?;
    if let Some(job) = state.jobs.get_mut(id) {
        job.cancelled = true;
        if let Some(pid) = job.pid {
            kill_group(pid);
        }
    }
    snapshot(state, id)
}

/// Starts pass `pass` for attempt `id` on its own thread (a blocking child
/// process), reporting back through the loop's events.
fn spawn_pass(state: &mut State, id: &str, pass: u8) {
    state.jobs.insert(
        id.to_owned(),
        Job {
            pass,
            pid: None,
            cancelled: false,
            discarded: false,
        },
    );
    let dir = store::attempt_dir(&state.base, id);
    let events = state.events.clone();
    let attempt = id.to_owned();
    let quitting = state.quitting.clone();
    std::thread::spawn(move || {
        let result = run_pass(&dir, pass, &events, &attempt);
        let _ = fs::remove_file(dir.join(PID_FILE));
        let error = result.err().map(|e| format!("{e:#}"));
        let error_file = dir.join(format!("pass{pass}.error.json"));
        match &error {
            // With nothing saved, the next daemon says it was interrupted.
            Some(_) if quitting.load(Ordering::SeqCst) => {}
            Some(message) => {
                let _ = write_json(&error_file, &json!({ "message": message }));
            }
            None => {
                let _ = fs::remove_file(&error_file);
            }
        }
        let _ = events.blocking_send(Event::JobDone {
            attempt,
            pass,
            error,
        });
    });
}

fn run_pass(
    dir: &Path,
    pass: u8,
    events: &tokio::sync::mpsc::Sender<Event>,
    attempt: &str,
) -> anyhow::Result<()> {
    let mut source = Source::open(dir)?;
    let (events, attempt) = (events.clone(), attempt.to_owned());
    let pid_file = dir.join(PID_FILE);
    source.on_start = Some(Box::new(move |pid| {
        // On disk too, so the next daemon can stop it if this one dies.
        let _ = store::write_atomic(&pid_file, &pid.to_string());
        let _ = events.blocking_send(Event::JobStarted {
            attempt: attempt.clone(),
            pid,
        });
    }));
    let read = |name: &str| -> anyhow::Result<Value> {
        let text = fs::read_to_string(dir.join(name))?;
        Ok(serde_json::from_str(&text)?)
    };
    match pass {
        1 => passes::pass1(&source).map(|_| ()),
        2 => {
            let draft = current_draft(dir)
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .ok_or_else(|| anyhow::anyhow!("there's no draft"))?;
            passes::pass2(&source, &draft).map(|_| ())
        }
        3 => {
            let draft = current_draft(dir)
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .ok_or_else(|| anyhow::anyhow!("there's no draft"))?;
            let interview = read("interview.json")?;
            let questions: Questions = serde_json::from_value(interview["questions"].clone())?;
            let answers: Answers = serde_json::from_value(interview["answers"].clone())?;
            passes::pass3(&source, &draft, &questions, &answers).map(|_| ())
        }
        other => unreachable!("there is no pass {other}"),
    }
}

/// A pass's `claude` started: remember its process for cancelling, or stop
/// it now if it was cancelled while starting.
pub fn job_started(state: &mut State, attempt: &str, pid: u32) {
    if let Some(job) = state.jobs.get_mut(attempt) {
        job.pid = Some(pid);
        if job.cancelled {
            kill_group(pid);
        }
    }
}

/// Stops every running pass (the daemon is exiting).
pub fn stop_all(state: &mut State) {
    for job in state.jobs.values_mut() {
        job.cancelled = true;
        if let Some(pid) = job.pid {
            kill_group(pid);
        }
    }
}

/// The whole process group: `claude` and anything it started.
pub(super) fn kill_group(pid: u32) {
    let _ = std::process::Command::new("kill")
        .args(["-TERM", "--", &format!("-{pid}")])
        .status();
}

/// A pass finished (or failed); its outputs are already on disk. Returns
/// whether the attempt was discarded meanwhile (and is now removed).
pub fn job_done(state: &mut State, attempt: &str, pass: u8, error: Option<&str>) -> bool {
    let discarded = state.jobs.remove(attempt).is_some_and(|job| job.discarded);
    if discarded {
        let _ = fs::remove_dir_all(store::attempt_dir(&state.base, attempt));
        return true;
    }
    if let Some(error) = error {
        eprintln!("tasklings: hatch {attempt} pass {pass} failed: {error}");
    }
    false
}
