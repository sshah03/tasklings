//! The library: installed tasklings, from `tasklings/<name>/`. The spec is the
//! source of truth; exports are regenerated from it. Edit is a direct spec
//! edit (no model call), and keeps the version it replaces in `history/`.

use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde_json::{Value, json};
use tasklings_core::compile::{self, MARKER, Root};
use tasklings_core::spec::{self, Look, Taskling};

use super::protocol::ErrorKind;
use super::runs::{self, Record, RunResult, StartedBy};
use super::state::State;
use crate::{export, store};

/// A header kept at the top of every spec we write.
const HEADER: &str =
    "# Edit it, then run `tasklings compile` on this file to update the skill.\n\n";

fn failed(err: impl std::fmt::Display) -> ErrorKind {
    ErrorKind::Failed(err.to_string())
}

fn invalid(why: impl Into<String>) -> ErrorKind {
    ErrorKind::InvalidParams(why.into())
}

pub(super) fn checked_name(name: &str) -> Result<(), ErrorKind> {
    match spec::name_problems(name).first() {
        Some(problem) => Err(invalid(problem.to_string())),
        None => Ok(()),
    }
}

/// The installed taskling called `name`.
pub(super) fn load(state: &State, name: &str) -> Result<Taskling, ErrorKind> {
    checked_name(name)?;
    let path = store::taskling_path(&state.base, name);
    if !path.is_file() {
        return Err(invalid(format!("no taskling called {name}")));
    }
    let taskling = export::load(&path).map_err(|e| failed(format!("{e:#}")))?;
    // The folder is the name: a hand-edited `name` would otherwise make a save
    // write into, and export as, another taskling.
    if taskling.name != name {
        return Err(failed(format!(
            "{} says its name is {}, but it lives in the folder {name}; make them match",
            path.display(),
            taskling.name
        )));
    }
    Ok(taskling)
}

/// Whether a skill called `name` is in a folder exports go to, whoever made it.
pub(super) fn skill_exists(state: &State, name: &str) -> bool {
    [Root::ClaudeSkills, Root::AgentsSkills]
        .iter()
        .any(|&root| store::export_root(&state.home, root).join(name).exists())
}

/// The comment lines at the top of the current spec ("Hatched by … from
/// session …"), kept when the spec is rewritten.
fn header(state: &State, name: &str) -> Result<String, ErrorKind> {
    let path = store::taskling_path(&state.base, name);
    // A new taskling has no spec yet: it gets the default header.
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(failed(format!("reading {}: {e}", path.display()))),
    };
    let lines: String = text
        .lines()
        .take_while(|l| l.starts_with('#'))
        .map(|l| format!("{l}\n"))
        .collect();
    Ok(if lines.is_empty() {
        HEADER.to_owned()
    } else {
        format!("{lines}\n")
    })
}

pub(super) fn source_of(state: &State, name: &str) -> Value {
    fs::read_to_string(store::taskling_source_path(&state.base, name))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

/// The names of the folders under `tasklings/` that can be tasklings
/// (anything else there, a `.DS_Store` say, is never made a path from).
pub(super) fn installed_names(state: &State) -> Vec<String> {
    let Ok(entries) = fs::read_dir(store::tasklings_dir(&state.base)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| spec::name_problems(n).is_empty())
        .collect();
    names.sort();
    names
}

/// Every installed taskling, by name. One that doesn't load is listed with
/// its problem instead of hiding the rest.
pub fn list(state: &State) -> Result<Value, ErrorKind> {
    let mut tasklings = Vec::new();
    {
        let names = installed_names(state);
        let records = runs::records(state, &names)?;
        let now = runs::now_ms();
        for name in names {
            if !store::taskling_path(&state.base, &name).is_file() {
                continue;
            }
            tasklings.push(match load(state, &name) {
                Ok(t) => json!({
                    "name": t.name,
                    "description": t.description,
                    "version": t.version,
                    "engine": t.engine,
                    "trigger": t.trigger.kind,
                    "place": t.place,
                    "look": t.look,
                    "paused": paused(state, &name),
                    // An automated start that needs the user to fix something.
                    "needs_you": super::automation::needs_you(state, &name),
                    "stats": stats(&records[&name], now),
                }),
                Err(err) => json!({ "name": name, "problem": err.to_string() }),
            });
        }
    }
    Ok(json!({ "tasklings": tasklings }))
}

/// The most runs `taskling.get` lists; the stats count them all.
const RUNS_SHOWN: usize = 50;
/// The window the stats cover.
const STATS_DAYS: u64 = 30;

/// How a taskling's runs went in the last `STATS_DAYS` days, and its
/// latest run. A replay is a test of the recipe, never published: it counts
/// only towards the clean runs.
fn stats(records: &[Record], now: u64) -> Value {
    let since = now.saturating_sub(STATS_DAYS * 24 * 60 * 60 * 1000);
    let mut runs = records
        .iter()
        .filter(|r| r.started_by != StartedBy::Replay)
        .peekable();
    let last = runs.peek().copied();
    let recent: Vec<&Record> = runs.filter(|r| r.started_ms >= since).collect();
    json!({
        "days": STATS_DAYS,
        "total": recent.len(),
        "published": recent.iter().filter(|r| r.result == RunResult::Published).count(),
        // How a folder taskling's runs finish.
        "done": recent.iter().filter(|r| r.result == RunResult::Done).count(),
        // All time: what automation will ask for (three).
        "clean": records.iter().filter(|r| r.counts_clean()).count(),
        "last": last,
    })
}

/// When this taskling was installed (its folder made); None where the
/// filesystem doesn't say.
pub(super) fn installed_ms(state: &State, name: &str) -> Option<u64> {
    let dir = store::taskling_path(&state.base, name);
    created_ms(dir.parent()?)
}

fn created_ms(path: &Path) -> Option<u64> {
    let time = fs::metadata(path).ok()?.created().ok()?;
    Some(time.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

fn modified_ms(path: &Path) -> Option<u64> {
    let time = fs::metadata(path).ok()?.modified().ok()?;
    Some(time.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// Whether new runs of it are refused.
pub(super) fn paused(state: &State, name: &str) -> bool {
    store::taskling_paused_path(&state.base, name).is_file()
}

/// Pause: new runs are refused until it's resumed. Runs already going carry
/// on, and `/name` in Claude Code still works.
pub fn pause(state: &mut State, name: &str, pause: bool) -> Result<Value, ErrorKind> {
    load(state, name)?;
    let path = store::taskling_paused_path(&state.base, name);
    if pause {
        store::write_atomic(&path, "Paused in Tasklings: new runs are refused.\n")
            .map_err(failed)?;
    } else {
        // The slot due now was missed while paused: Resume doesn't start it.
        if path.is_file() {
            super::automation::resumed(state, name)?;
        }
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(failed(format!("removing {}: {e}", path.display()))),
        }
    }
    Ok(json!({ "paused": pause }))
}

/// What restoring `old` would change in `current`: its sections, less the
/// agent, which a rollback (through `save`) keeps as it is.
fn restores(current: &Taskling, old: &Taskling) -> Vec<spec::Section> {
    spec::changed_sections(current, old)
        .into_iter()
        .filter(|s| *s != spec::Section::Engine)
        .collect()
}

/// An old version's spec, from `history/`.
fn old_version(state: &State, name: &str, version: u32) -> Result<Taskling, ErrorKind> {
    let path = store::taskling_history_path(&state.base, name, version);
    if !path.is_file() {
        return Err(invalid(format!("{name} has no version {version}")));
    }
    export::load(&path).map_err(|e| failed(format!("{e:#}")))
}

/// Each version, newest first: when it was saved, which parts of the
/// recipe it changed, and (for an old one) what restoring it would change.
/// `history/<v>.toml` is written when v is *replaced*, so v was saved when
/// `history/<v-1>.toml` was; version 1 when it was installed.
fn history(state: &State, name: &str, current: &Taskling) -> Result<Vec<Value>, ErrorKind> {
    let mut specs: Vec<(u32, Option<Taskling>)> = vec![(current.version, Some(current.clone()))];
    let versions = store::taskling_history_versions(&state.base, name)
        .map_err(|e| failed(format!("reading {name}'s history: {e}")))?;
    for v in versions {
        if v == current.version {
            continue;
        }
        // A version that doesn't load still gets a row, saying so.
        specs.push((v, old_version(state, name, v).ok()));
    }
    let spec_of = |v: u32| {
        specs
            .iter()
            .find(|(n, _)| *n == v)
            .and_then(|(_, t)| t.as_ref())
    };
    Ok(specs
        .iter()
        .map(|(v, spec)| {
            let before = v.checked_sub(1).filter(|p| *p >= 1);
            let saved_ms = match before {
                Some(prev) => modified_ms(&store::taskling_history_path(&state.base, name, prev)),
                None => modified_ms(&store::taskling_source_path(&state.base, name))
                    .or_else(|| installed_ms(state, name)),
            };
            let changes = match (before.and_then(spec_of), spec) {
                (Some(before), Some(this)) => json!(spec::changed_sections(before, this)),
                _ => Value::Null,
            };
            json!({
                "version": v,
                "saved_ms": saved_ms,
                "changes": changes,
                "loads": spec.is_some(),
                // What restoring it would change in the current recipe.
                "restores": match spec {
                    Some(this) if *v != current.version => json!(restores(current, this)),
                    _ => Value::Null,
                },
            })
        })
        .collect())
}

/// What `compile` makes of the current spec, file by file, with where each
/// goes and whether the copy there matches (a failed export, or one edited
/// by hand that the next save overwrites, shows as `differs` or `missing`).
fn exports(state: &State, taskling: &Taskling) -> Value {
    let compiled = compile::compile(taskling);
    let files: Vec<Value> = compiled
        .files
        .iter()
        .filter(|f| !f.path.ends_with(&format!("/{MARKER}")))
        .map(|f| {
            let path = store::export_root(&state.home, f.root).join(&f.path);
            let (on_disk, problem) = match fs::read(&path) {
                Ok(bytes) if bytes == f.contents.as_bytes() => ("same", None),
                Ok(_) => ("differs", None),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => ("missing", None),
                Err(e) => ("unreadable", Some(e.to_string())),
            };
            json!({
                "root": match f.root {
                    Root::ClaudeSkills => "claude",
                    Root::AgentsSkills => "agents",
                },
                "path": path,
                "text": f.contents,
                "on_disk": on_disk,
                "problem": problem,
            })
        })
        .collect();
    json!({ "files": files, "dropped_tools": compiled.dropped_tools })
}

/// One taskling in full: its spec, where it came from, its versions, its
/// runs and what it exports.
pub fn get(state: &State, name: &str) -> Result<Value, ErrorKind> {
    let taskling = load(state, name)?;
    let names = [name.to_owned()];
    let records = runs::records(state, &names)?
        .remove(name)
        .expect("asked for by name");
    Ok(json!({
        "taskling": taskling,
        "source": source_of(state, name),
        // The repository it was added from, if it wasn't hatched here.
        "added_from": super::shared::added_from(state, name),
        "history": history(state, name, &taskling)?,
        "paused": paused(state, name),
        "stats": stats(&records, runs::now_ms()),
        "runs": records.iter().take(RUNS_SHOWN).collect::<Vec<_>>(),
        "exports": exports(state, &taskling),
        "suggestions": super::teach::list(state, name, &taskling),
        "automation": super::automation::status(state, name),
        // Which recipe this is: arming automation names it back.
        "digest": spec::digest(&taskling),
        // What a run of it couldn't do: `gh` writes (runs may only read).
        "gh_writes": spec::gh_writes(&taskling),
        // What a run does without asking: the rules it pre-approves.
        "allowed": compile::run_allowed(&taskling),
        // The Claude Code permission mode its runs start in.
        "mode": runs::mode_shown(state),
    }))
}

/// Restores version `to` as a new version (history is never rewritten).
/// `version` is the one the user was looking at: as with an edit, a newer
/// one is never undone unseen. Goes through `save`, so the name, engine and
/// look stay current and today's checks apply.
pub fn rollback(state: &mut State, name: &str, to: u32, version: u32) -> Result<Value, ErrorKind> {
    let current = load(state, name)?;
    if to == current.version {
        return Err(invalid(format!("{name} is at version {to} already")));
    }
    let mut old = old_version(state, name, to)?;
    if restores(&current, &old).is_empty() {
        return Err(invalid(format!(
            "version {to} is the same recipe as the current one"
        )));
    }
    old.version = version;
    save(
        state,
        name,
        serde_json::to_value(&old).expect("a spec serializes"),
    )
}

/// Writes `taskling` as the spec and regenerates its exports. The spec is
/// the source of truth: if exporting fails, the save still stands and the
/// result says what went wrong (`tasklings compile` finishes the job).
pub(super) fn install(state: &State, taskling: &Taskling) -> Result<Value, ErrorKind> {
    let path = store::taskling_path(&state.base, &taskling.name);
    let text = toml::to_string_pretty(taskling).map_err(failed)?;
    let header = header(state, &taskling.name)?;
    store::write_atomic(&path, &format!("{header}{text}")).map_err(failed)?;
    let compiled = compile::compile(taskling);
    Ok(match export::write(&compiled, &state.home) {
        Ok(written) => json!({ "files": written, "dropped_tools": compiled.dropped_tools }),
        Err(err) => json!({
            "files": [],
            "dropped_tools": compiled.dropped_tools,
            "export_error": format!(
                "saved, but couldn't update the skill ({err:#}); fix that and run `tasklings compile {}`",
                path.display()
            ),
        }),
    })
}

/// Edit: a new version of the recipe. The name, engine, look and version
/// aren't the client's to change here; the old version goes to `history/`.
pub fn save(state: &mut State, name: &str, edited: Value) -> Result<Value, ErrorKind> {
    let current = load(state, name)?;
    let mut taskling: Taskling =
        serde_json::from_value(edited).map_err(|e| invalid(format!("taskling: {e}")))?;
    // Edited from a copy that's no longer current: refuse rather than
    // silently undo the newer version (it may have added a rule).
    if taskling.version != current.version {
        return Err(invalid(format!(
            "{name} changed since you started editing (it's version {} now); cancel, then edit it again",
            current.version
        )));
    }
    taskling.format = spec::FORMAT;
    taskling.name = current.name.clone();
    taskling.engine = current.engine;
    taskling.look = current.look.clone();
    // Decided at hatch from where the session ran; an edit doesn't change it.
    taskling.place = current.place;
    taskling.version = current.version + 1;
    let problems = spec::validate(&taskling);
    if !problems.is_empty() {
        let list: Vec<String> = problems.iter().map(ToString::to_string).collect();
        return Err(invalid(list.join("; ")));
    }
    let old = fs::read_to_string(store::taskling_path(&state.base, name)).map_err(failed)?;
    store::write_atomic(
        &store::taskling_history_path(&state.base, name, current.version),
        &old,
    )
    .map_err(failed)?;
    let mut result = install(state, &taskling)?;
    result["version"] = json!(taskling.version);
    Ok(result)
}

/// Change look: the mascot only; the recipe and its version stay.
pub fn look(state: &mut State, name: &str, look: Value) -> Result<Value, ErrorKind> {
    let mut taskling = load(state, name)?;
    let look: Look = serde_json::from_value(look).map_err(|e| invalid(format!("look: {e}")))?;
    taskling.look = Some(look);
    let problems = spec::validate(&taskling);
    if !problems.is_empty() {
        let list: Vec<String> = problems.iter().map(ToString::to_string).collect();
        return Err(invalid(list.join("; ")));
    }
    let path = store::taskling_path(&state.base, name);
    let text = toml::to_string_pretty(&taskling).map_err(failed)?;
    let header = header(state, name)?;
    store::write_atomic(&path, &format!("{header}{text}")).map_err(failed)?;
    Ok(json!({ "look": taskling.look }))
}

/// Removes a taskling: its directory and the files we generated in its
/// skill folders (only folders with our marker). Works on a spec that no
/// longer loads, too.
pub fn remove(state: &mut State, name: &str) -> Result<Value, ErrorKind> {
    checked_name(name)?;
    let dir = store::taskling_path(&state.base, name)
        .parent()
        .expect("spec path has a directory")
        .to_path_buf();
    if !dir.is_dir() {
        return Err(invalid(format!("no taskling called {name}")));
    }
    for root in [Root::ClaudeSkills, Root::AgentsSkills] {
        let skill = store::export_root(&state.home, root).join(name);
        if !skill.join(MARKER).is_file() {
            continue;
        }
        // The marker goes last, so a failure part way leaves a folder that
        // is still ours, and Remove can be tried again.
        for file in compile::generated(root) {
            let path = skill.join(file);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(failed(format!("removing {}: {e}", path.display()))),
            }
        }
        // Only empty folders go; `remove_dir` refuses anything else.
        let _ = fs::remove_dir(skill.join("agents"));
        let _ = fs::remove_dir(&skill);
    }
    fs::remove_dir_all(&dir).map_err(|e| failed(format!("removing {}: {e}", dir.display())))?;
    Ok(json!({ "removed": true }))
}
