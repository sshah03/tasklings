//! Terminal sessions: Claude Code running in our tmux server. There is no
//! session file of our own; the sidebar is the traces joined with tmux
//! liveness, and the tmux session is named after the terminal's first
//! Claude session ID (`TASKLINGS_TERM`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;

use serde_json::{Value, json};
use tasklings_core::{codex, trace, transcript};

use super::protocol::ErrorKind;
use super::state::State;
use crate::codex::AppServer;
use crate::{launch, store};

/// Environment the daemon passes into new sessions when it has them: where
/// Tasklings lives, and (for tests and experiments) which `claude` to run.
const PASSED_ENV: &[&str] = &["TASKLINGS_CLAUDE_BIN"];

/// What the tick compares to decide whether to tell clients: the live
/// sessions and every trace's size.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Seen {
    pub(super) live: Vec<String>,
    traces: BTreeMap<String, u64>,
}

/// A path as people type it: `~` is the user's home.
pub(super) fn typed_path(home: &Path, given: &str) -> PathBuf {
    match given.trim().strip_prefix('~') {
        Some("") => home.to_owned(),
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(given.trim()),
    }
}

pub fn open(state: &mut State, cwd: &str, args: &[String]) -> Result<Value, ErrorKind> {
    let cwd = typed_path(&state.home, cwd);
    if !cwd.is_absolute() {
        return Err(ErrorKind::InvalidParams(format!(
            "`cwd` must be a full path (starting with / or ~/), not {}",
            cwd.display()
        )));
    }
    if !cwd.is_dir() {
        return Err(ErrorKind::InvalidParams(format!(
            "there's no folder at {}",
            cwd.display()
        )));
    }
    let failed = |err: anyhow::Error| ErrorKind::Failed(format!("{err:#}"));
    let id = launch::new_session_id().map_err(failed)?;
    let bin = store::ensure_bin_link(&state.base).map_err(failed)?;
    // TASKLINGS_TERM is set here rather than inherited: the tmux server keeps
    // whatever environment it started with.
    let mut env = vec![
        (
            "TASKLINGS_HOME".to_owned(),
            state.base.display().to_string(),
        ),
        ("TASKLINGS_TERM".to_owned(), id.clone()),
    ];
    for key in PASSED_ENV {
        if let Ok(value) = std::env::var(key) {
            env.push(((*key).to_owned(), value));
        }
    }
    // `tasklings claude` writes the launch line, installs the hooks and sets
    // TASKLINGS_TERM, so a session opened here traces exactly like one
    // started by hand.
    // Through `env`, so a daemon started inside a Claude Code session
    // doesn't make these sessions look like its children.
    let mut argv: Vec<&std::ffi::OsStr> = vec!["/usr/bin/env".as_ref()];
    for key in launch::SESSION_MARKERS {
        argv.push("-u".as_ref());
        argv.push(key.as_ref());
    }
    argv.extend([
        bin.as_os_str(),
        "claude".as_ref(),
        "--session-id".as_ref(),
        id.as_ref(),
    ]);
    argv.extend(args.iter().map(|a| std::ffi::OsStr::new(a.as_str())));
    state
        .tmux
        .new_session(&id, &cwd, &env, &argv)
        .map_err(failed)?;
    Ok(json!({ "id": id }))
}

/// Ends a terminal, named by its own ID or by any Claude session in it.
pub fn close(state: &mut State, id: &str) -> Result<Value, ErrorKind> {
    if !trace::is_plain_id(id) {
        return Err(ErrorKind::InvalidParams("`id` isn't a session ID".into()));
    }
    let term = term_of(state, id);
    let closed = state
        .tmux
        .kill_session(&term)
        .map_err(|err| ErrorKind::Failed(format!("{err:#}")))?;
    Ok(json!({ "closed": closed }))
}

/// Takes an ended session off the list: removes Tasklings' own trace of it.
/// Claude Code's transcript stays, so a Claude Code session can still be
/// imported again. Refused while its terminal is open, while a run's
/// verdict depends on it, or while a hatch of it isn't finished.
pub fn remove(state: &mut State, id: &str) -> Result<Value, ErrorKind> {
    if !trace::is_plain_id(id) {
        return Err(ErrorKind::InvalidParams("`id` isn't a session ID".into()));
    }
    let path = store::trace_path(&state.base, id);
    if !path.is_file() {
        return Err(ErrorKind::InvalidParams(format!("there's no session {id}")));
    }
    let term = term_of(state, id);
    let live = state
        .tmux
        .live()
        .map_err(|err| ErrorKind::Failed(format!("{err:#}")))?;
    if live.iter().any(|l| l.name == term) {
        // Only the terminal's newest session is still running: earlier ones
        // (before a /clear) are over.
        let started = |sid: &str| state.summaries.get(sid).and_then(|(_, s)| s.started_ms);
        let mine = started(id);
        let newer = in_terminal(state, &term)
            .iter()
            .any(|other| other != id && started(other) > mine);
        if !newer {
            return Err(ErrorKind::InvalidParams(
                "its terminal is still open; close it first".into(),
            ));
        }
    }
    if super::runs::holds_terminal(state, &term)? {
        return Err(ErrorKind::InvalidParams(
            "it's a run's terminal; remove the run instead".into(),
        ));
    }
    if super::hatches::unfinished_for(state, id)? {
        return Err(ErrorKind::InvalidParams(
            "a hatch of it isn't finished; hatch it or start over first".into(),
        ));
    }
    fs::remove_file(&path)
        .map_err(|e| ErrorKind::Failed(format!("removing {}: {e}", path.display())))?;
    state.summaries.remove(id);
    Ok(json!({ "removed": true }))
}

/// The terminal a session ran in: its trace's `term`, else itself.
fn term_of(state: &mut State, id: &str) -> String {
    let path = store::trace_path(&state.base, id);
    summary(state, &path)
        .and_then(|s| s.term)
        .unwrap_or_else(|| id.to_owned())
}

/// What the sidebar shows for one trace. Cached by file length, so a busy
/// terminal doesn't make the daemon re-read every other trace.
#[derive(Clone)]
pub struct Summary {
    term: Option<String>,
    cwd: Option<String>,
    started_ms: Option<u64>,
    turns: usize,
    /// Turns the agent finished.
    replies: usize,
    title: Option<String>,
    waiting: Option<String>,
    looks_repeatable: bool,
    imported: bool,
    /// A removed run's terminal: listed on its taskling's page only.
    run_removed: bool,
}

fn summary(state: &mut State, path: &Path) -> Option<Summary> {
    let id = path.file_stem()?.to_string_lossy().into_owned();
    let len = fs::metadata(path).ok()?.len();
    if let Some((_, summary)) = state
        .summaries
        .get(&id)
        .filter(|(cached, _)| *cached == len)
    {
        return Some(summary.clone());
    }
    let session = trace::read(&fs::read_to_string(path).ok()?);
    let summary = Summary {
        term: session.term.clone(),
        cwd: session.cwd.clone(),
        started_ms: session.started_ms,
        turns: session.turns.len(),
        replies: session.turns.iter().filter(|t| t.finished).count(),
        title: trace::title(&session),
        waiting: session.waiting.clone(),
        looks_repeatable: trace::looks_repeatable(&session),
        imported: session.imported.is_some(),
        run_removed: session.run_removed,
    };
    state.summaries.insert(id, (len, summary.clone()));
    Some(summary)
}

/// The sessions of terminal `term`, from the summaries (kept current by
/// `refresh` at start, on every tick before automation, and before a run's
/// verdict is fixed).
pub fn in_terminal(state: &State, term: &str) -> Vec<String> {
    state
        .summaries
        .iter()
        .filter(|(_, (_, s))| s.term.as_deref() == Some(term))
        .map(|(id, _)| id.clone())
        .collect()
}

/// The folders sessions ran in, newest session first, each once.
pub(super) fn folders(state: &mut State) -> Vec<PathBuf> {
    let mut traced = refresh(state);
    traced.sort_by_key(|(_, s)| std::cmp::Reverse(s.started_ms));
    let mut folders: Vec<PathBuf> = Vec::new();
    for cwd in traced.into_iter().filter_map(|(_, s)| s.cwd) {
        let cwd = PathBuf::from(cwd);
        if !folders.contains(&cwd) {
            folders.push(cwd);
        }
    }
    folders
}

/// Brings the trace summaries up to date (a file is read again only when
/// its size changed) and returns them. Needs no tmux: runs are judged by
/// their traces, whatever tmux is doing.
pub fn refresh(state: &mut State) -> Vec<(String, Summary)> {
    let mut traced: Vec<(String, Summary)> = Vec::new();
    let files: BTreeMap<String, PathBuf> = trace_files(&state.base)
        .into_iter()
        .filter_map(|p| Some((p.file_stem()?.to_string_lossy().into_owned(), p)))
        .collect();
    // Forget traces that are gone.
    state.summaries.retain(|id, _| files.contains_key(id));
    for (id, path) in files {
        if let Some(summary) = summary(state, &path) {
            traced.push((id, summary));
        }
    }
    traced
}

/// Every session, newest first. A terminal is a chain of Claude sessions
/// (`/clear` starts a new one): only the newest in a chain is `live`, and
/// terminal operations use its `term`. Ended sessions stay listed, so they
/// can still be hatched.
pub fn list(state: &mut State) -> Result<Value, ErrorKind> {
    let live = state
        .tmux
        .live()
        .map_err(|err| ErrorKind::Failed(format!("{err:#}")))?;
    let traced = refresh(state);
    // The newest session of each terminal.
    let mut newest: BTreeMap<String, (Option<u64>, String)> = BTreeMap::new();
    for (id, s) in &traced {
        let term = s.term.clone().unwrap_or_else(|| id.clone());
        let entry = newest.entry(term).or_insert((s.started_ms, id.clone()));
        if s.started_ms > entry.0 {
            *entry = (s.started_ms, id.clone());
        }
    }
    // A removed run's terminal, and any session after a /clear in it.
    let removed: Vec<String> = traced
        .iter()
        .filter(|(_, s)| s.run_removed)
        .map(|(id, s)| s.term.clone().unwrap_or_else(|| id.clone()))
        .collect();
    let mut entries: Vec<(Option<u64>, Value)> = Vec::new();
    for (id, s) in &traced {
        let term = s.term.clone().unwrap_or_else(|| id.clone());
        if removed.contains(&term) {
            continue;
        }
        let is_newest = newest.get(&term).is_some_and(|(_, n)| n == id);
        let running = live.iter().find(|l| l.name == term);
        // A new session's trace has no hook events yet; tmux knows its folder.
        let cwd = s.cwd.clone().or_else(|| running.map(|l| l.cwd.clone()));
        entries.push((
            s.started_ms,
            json!({
                "id": id,
                "term": term,
                "live": is_newest && running.is_some(),
                "cwd": cwd,
                "started_ms": s.started_ms,
                "turns": s.turns,
                "replies": s.replies,
                "title": s.title,
                "waiting": if is_newest { s.waiting.clone() } else { None },
                "looks_repeatable": s.looks_repeatable,
                "imported": s.imported,
            }),
        ));
    }
    for l in &live {
        if !newest.contains_key(&l.name) {
            entries.push((
                None,
                json!({
                    "id": l.name, "term": l.name, "live": true, "cwd": l.cwd,
                    "started_ms": null, "turns": 0, "replies": 0, "title": null,
                    "waiting": null, "looks_repeatable": false, "imported": false,
                }),
            ));
        }
    }
    // Newest first; a terminal with no trace yet is the newest of all.
    entries.sort_by(|a, b| match (a.0, b.0) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (Some(x), Some(y)) => y.cmp(&x),
    });
    Ok(json!({ "sessions": entries.into_iter().map(|(_, e)| e).collect::<Vec<_>>() }))
}

/// One session's turns and status, from its trace.
pub fn turns(state: &State, id: &str) -> Result<Value, ErrorKind> {
    if !trace::is_plain_id(id) {
        return Err(ErrorKind::InvalidParams("`id` isn't a session ID".into()));
    }
    let path = store::trace_path(&state.base, id);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(ErrorKind::InvalidParams(format!("no session `{id}`")));
        }
        Err(err) => {
            return Err(ErrorKind::Failed(format!(
                "reading {}: {err}",
                path.display()
            )));
        }
    };
    Ok(trace::to_json(&trace::read(&text)))
}

/// The most sessions `session.importable` lists of each agent, newest first.
const IMPORTABLE_SHOWN: usize = 30;
/// The newest Claude Code transcripts looked at for typed ones.
const TRANSCRIPTS_LOOKED_AT: usize = 2000;
/// The most of a transcript read for its head (`transcript::head`): its
/// first records are small, but one may hold a pasted prompt.
const HEAD_BYTES: u64 = 1024 * 1024;
/// The largest transcript `session.import` reads: a long week's session is a
/// few hundred MB, most of it request bodies skipped unparsed.
const TRANSCRIPT_LIMIT: u64 = 1024 * 1024 * 1024;
/// The longest transcript line kept; a longer one (a huge request body) is
/// read past, a piece at a time.
const LINE_LIMIT: u64 = 16 * 1024 * 1024;
/// The largest trace an import writes (each line is capped too).
const TRACE_OUTPUT_LIMIT: u64 = 256 * 1024 * 1024;
/// How long listing Codex's threads may take, start to finish.
const CODEX_LIST_LIMIT: Duration = Duration::from_secs(30);
/// How long reading one Codex thread may take, every page of it.
const CODEX_IMPORT_LIMIT: Duration = Duration::from_secs(300);

/// Lists the user's Codex threads on a thread (it starts Codex), unless a
/// listing is running; the loop gets them as `Event::CodexListed`. With no
/// Codex sessions there's nothing to list, and starting Codex would make a
/// home (`AppServer::start` checks again, as every start does).
pub fn list_codex(state: &mut State) {
    if state.listing_codex {
        return;
    }
    let codex_home = store::codex_home(&state.home);
    if !store::codex_sessions_dir(&codex_home).is_dir() {
        state.codex_threads = Some(Ok(Vec::new()));
        return;
    }
    state.listing_codex = true;
    let (events, dir) = (state.events.clone(), state.home.clone());
    std::thread::spawn(move || {
        let threads = codex_threads(&dir, &codex_home).map_err(|e| format!("{e:#}"));
        if let Err(why) = &threads {
            eprintln!("tasklings: listing Codex sessions: {why}");
        }
        // The loop may have stopped already; nothing to tell then.
        let _ = events.blocking_send(super::main_loop::Event::CodexListed { threads });
    });
}

fn codex_threads(dir: &Path, codex_home: &Path) -> anyhow::Result<Vec<codex::Thread>> {
    let Some(mut server) = AppServer::start(dir, codex_home, CODEX_LIST_LIMIT)? else {
        // No Codex, or no sessions in it: nothing to import.
        return Ok(Vec::new());
    };
    let listed = server.request("thread/list", codex::list_params(IMPORTABLE_SHOWN))?;
    Ok(codex::threads(&listed)?)
}

/// What this transcript's first lines say (`transcript::head`),
/// remembered until the file changes. One that can't be read counts as
/// typed, with no folder: importing it says what's wrong.
fn head(
    cache: &mut BTreeMap<String, (std::time::SystemTime, transcript::Head)>,
    t: &store::Transcript,
) -> transcript::Head {
    use std::io::{BufRead, Read};
    if let Some((modified, head)) = cache.get(&t.id)
        && *modified == t.modified
    {
        return head.clone();
    }
    let head = fs::File::open(&t.path).map(|file| {
        std::io::BufReader::new(file.take(HEAD_BYTES))
            .lines()
            .take(transcript::HEAD_LINES)
            .map_while(Result::ok)
            .collect::<Vec<_>>()
            .join("\n")
    });
    let head = match head {
        Ok(head) => transcript::head(&head),
        Err(_) => transcript::Head {
            typed: true,
            cwd: None,
        },
    };
    cache.insert(t.id.clone(), (t.modified, head.clone()));
    head
}

/// `path` as shown: under the home, as `~/…`.
fn shown_path(home: &Path, path: &str) -> String {
    match Path::new(path).strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.to_owned(),
    }
}

/// Sessions Tasklings didn't host, newest first: Claude Code's from file
/// metadata only (no transcript is opened until the user picks one), and
/// Codex's from the last listing (`codex` says whether one is running or
/// why it failed). Ones already here (hosted, or imported before) are left
/// out; one being read, or that couldn't be, says so.
pub fn importable(state: &mut State) -> Result<Value, ErrorKind> {
    // The project folder's name is the path with `/` and `.` as `-`: lossy,
    // so it's shown as written, less the home part.
    let home_prefix: String = state
        .home
        .to_string_lossy()
        .chars()
        .map(|c| if c == '/' || c == '.' { '-' } else { c })
        .collect();
    let transcripts = store::claude_transcripts(&state.home).map_err(|e| {
        ErrorKind::Failed(format!(
            "reading {}: {e}",
            store::claude_projects_dir(&state.home).display()
        ))
    })?;
    let new = |id: &str| trace::is_plain_id(id) && !store::trace_path(&state.base, id).exists();
    let mut transcripts: Vec<store::Transcript> =
        transcripts.into_iter().filter(|t| new(&t.id)).collect();
    transcripts.sort_by(|a, b| b.modified.cmp(&a.modified));
    // The newest typed ones: scripts' sessions (`claude -p`, the SDKs) can
    // outnumber them many times over, so up to `TRANSCRIPTS_LOOKED_AT`
    // newest are looked at.
    let mut kept = Vec::new();
    for t in transcripts.into_iter().take(TRANSCRIPTS_LOOKED_AT) {
        if kept.len() == IMPORTABLE_SHOWN {
            break;
        }
        let head = head(&mut state.heads, &t);
        if head.typed {
            kept.push((t, head.cwd));
        }
    }
    let row = |id: &str, from: &str, folder: String, modified: u64, bytes: Option<u64>| {
        let import = state.imports.get(id);
        (
            modified,
            json!({
                "id": id,
                "from": from,
                "folder": folder,
                "modified_ms": modified,
                "bytes": bytes,
                "importing": matches!(import, Some(None)),
                "error": import.and_then(Clone::clone),
            }),
        )
    };
    let new = |id: &str| trace::is_plain_id(id) && !store::trace_path(&state.base, id).exists();
    let mut found: Vec<(u64, Value)> = kept
        .into_iter()
        .map(|(t, cwd)| {
            let modified = t
                .modified
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            // The folder as written, from its head; else the project
            // folder's name, under the home only if the next character
            // starts a new part (`/Users/sam` isn't the home of
            // `/Users/sam2/x`).
            let shown = match (cwd, t.folder.strip_prefix(&home_prefix)) {
                (Some(cwd), _) => shown_path(&state.home, &cwd),
                (None, Some("")) => "~".to_owned(),
                (None, Some(rest)) if rest.starts_with('-') => format!("~/{}", &rest[1..]),
                (None, _) => t.folder.clone(),
            };
            row(&t.id, "claude", shown, modified, Some(t.bytes))
        })
        .collect();
    if let Some(Ok(threads)) = &state.codex_threads {
        found.extend(threads.iter().filter(|t| new(&t.id)).map(|t| {
            row(
                &t.id,
                "codex",
                shown_path(&state.home, &t.cwd),
                t.updated_ms,
                None,
            )
        }));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    let codex_error = match &state.codex_threads {
        Some(Err(why)) => Some(why.clone()),
        _ => None,
    };
    Ok(json!({
        // Each agent's newest `IMPORTABLE_SHOWN`, so one used a lot lately
        // doesn't crowd out the other.
        "sessions": found.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "codex": { "listing": state.listing_codex, "error": codex_error },
    }))
}

/// Brings in one session by ID: a Codex thread from the last listing, or a
/// Claude Code transcript. A job thread reads it and writes it as a trace
/// (redacted and capped as hooks' lines are), so it lists, reads and
/// hatches like any session. Returns at once; the session appears in the
/// list when it's done, or its `session.importable` row says why not. Never
/// replaces a trace.
pub fn import(state: &mut State, id: &str) -> Result<Value, ErrorKind> {
    if !trace::is_plain_id(id) {
        return Err(ErrorKind::InvalidParams("`id` isn't a session ID".into()));
    }
    let target = store::trace_path(&state.base, id);
    if target.exists() {
        return Err(ErrorKind::InvalidParams(format!(
            "session {id} is already in Tasklings"
        )));
    }
    if matches!(state.imports.get(id), Some(None)) {
        return Ok(json!({ "id": id }));
    }
    // Codex is only asked about threads it listed.
    let thread = match &state.codex_threads {
        Some(Ok(threads)) => threads.iter().find(|t| t.id == id).cloned(),
        _ => None,
    };
    if let Some(thread) = thread {
        let (dir, codex_home) = (state.home.clone(), store::codex_home(&state.home));
        spawn_import(state, id, move |id| {
            write_trace(id, &target, |sink| {
                read_codex(&dir, &codex_home, &thread, sink)
            })
        });
        return Ok(json!({ "id": id }));
    }
    let transcripts = store::claude_transcripts(&state.home)
        .map_err(|e| ErrorKind::Failed(format!("reading Claude Code's projects: {e}")))?;
    let Some(found) = transcripts.into_iter().find(|t| t.id == id) else {
        return Err(ErrorKind::InvalidParams(format!(
            "no Claude Code or Codex session {id}"
        )));
    };
    if found.bytes > TRANSCRIPT_LIMIT {
        return Err(ErrorKind::Failed(format!(
            "that session's transcript is {} MB; Tasklings reads up to {} MB",
            found.bytes / (1024 * 1024),
            TRANSCRIPT_LIMIT / (1024 * 1024)
        )));
    }
    spawn_import(state, id, move |id| {
        write_trace(id, &target, |sink| read_transcript(&found.path, id, sink))
    });
    Ok(json!({ "id": id }))
}

/// Runs an import job on its own thread; the loop hears how it went as
/// `Event::Imported`.
fn spawn_import(
    state: &mut State,
    id: &str,
    job: impl FnOnce(&str) -> anyhow::Result<()> + Send + 'static,
) {
    state.imports.insert(id.to_owned(), None);
    let events = state.events.clone();
    let id = id.to_owned();
    std::thread::spawn(move || {
        // (A panic ends the daemon: rule 8, the hook in `daemon::serve`.)
        let error = job(&id).err().map(|e| format!("{e:#}"));
        if let Some(why) = &error {
            eprintln!("tasklings: importing session {id}: {why}");
        }
        // The loop may have stopped already; nothing to tell then.
        let _ = events.blocking_send(super::main_loop::Event::Imported { id, error });
    });
}

/// Writes a trace from what `fill` sends: to a temporary file, put in place
/// only if no trace appeared meanwhile.
fn write_trace(
    id: &str,
    target: &Path,
    fill: impl FnOnce(&mut dyn FnMut(String)) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = target.parent().context("traces folder")?;
    store::create_private_dir(dir)?;
    let tmp = dir.join(format!(".{id}.import-{}", std::process::id()));
    let result = (|| -> anyhow::Result<()> {
        let mut out = std::io::BufWriter::new(
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)
                .with_context(|| format!("creating {}", tmp.display()))?,
        );
        let mut written: u64 = 0;
        let mut failed: Option<anyhow::Error> = None;
        let mut sink = |line: String| {
            if failed.is_some() {
                return;
            }
            written += line.len() as u64 + 1;
            if written > TRACE_OUTPUT_LIMIT {
                failed = Some(anyhow::anyhow!(
                    "it makes a trace over {} MB",
                    TRACE_OUTPUT_LIMIT / (1024 * 1024)
                ));
            } else if let Err(e) = writeln!(out, "{line}") {
                failed = Some(e.into());
            }
        };
        let filled = fill(&mut sink);
        if let Some(e) = failed {
            return Err(e);
        }
        filled?;
        out.flush()?;
        out.get_ref().sync_all()?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    store::install_new(&tmp, target).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            anyhow::anyhow!("session {id} came into Tasklings while it was being read")
        } else {
            anyhow::anyhow!("writing {}: {e}", target.display())
        }
    })
}

/// A Claude Code transcript, a line at a time, as trace lines.
fn read_transcript(path: &Path, id: &str, mut sink: &mut dyn FnMut(String)) -> anyhow::Result<()> {
    use std::io::{BufRead, Read};
    let file = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    // Checked on what was opened: a regular file, not something swapped in.
    anyhow::ensure!(
        file.metadata()?.file_type().is_file(),
        "{} isn't a regular file",
        path.display()
    );
    let mut converter = tasklings_core::transcript::Converter::new();
    let mut reader = std::io::BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        // At most a line's cap in memory; a longer line is read past.
        let n = (&mut reader)
            .take(LINE_LIMIT)
            .read_until(b'\n', &mut line)
            .with_context(|| format!("reading {}", path.display()))?;
        if n == 0 {
            break;
        }
        if line.last() != Some(&b'\n') && n as u64 == LINE_LIMIT {
            let mut rest = Vec::new();
            loop {
                rest.clear();
                let m = (&mut reader)
                    .take(LINE_LIMIT)
                    .read_until(b'\n', &mut rest)?;
                if m == 0 || rest.last() == Some(&b'\n') {
                    break;
                }
            }
            continue;
        }
        // A line that isn't UTF-8 is left out, like any damaged record.
        if let Ok(text) = std::str::from_utf8(&line) {
            converter.feed(text.trim_end_matches(['\n', '\r']), &mut sink);
        }
    }
    let summary = converter.finish(&mut sink);
    anyhow::ensure!(
        summary.session.as_deref() == Some(id),
        "{} doesn't read as session {id}",
        path.display()
    );
    anyhow::ensure!(
        summary.lines >= 2,
        "that session has no prompts to hatch from"
    );
    Ok(())
}

/// A Codex thread, a page of turns at a time, as trace lines.
fn read_codex(
    dir: &Path,
    codex_home: &Path,
    thread: &codex::Thread,
    sink: &mut dyn FnMut(String),
) -> anyhow::Result<()> {
    let mut server = AppServer::start(dir, codex_home, CODEX_IMPORT_LIMIT)?
        .context("Codex isn't installed, or has no sessions, any more")?;
    let mut converter = codex::Converter::new(&thread.id, &thread.cwd, &server.version);
    // Counted here too, to stop asking for pages once the trace is too big
    // (`write_trace` refuses it either way).
    let written = std::cell::Cell::new(0u64);
    let mut sink = |line: String| {
        written.set(written.get() + line.len() as u64 + 1);
        sink(line);
    };
    let mut cursor: Option<String> = None;
    let mut seen = std::collections::BTreeSet::new();
    loop {
        let page = server.request(
            "thread/turns/list",
            codex::turns_params(&thread.id, cursor.as_deref()),
        )?;
        let next = converter.page(&page, &mut sink)?;
        anyhow::ensure!(
            written.get() <= TRACE_OUTPUT_LIMIT,
            "it makes a trace over {} MB",
            TRACE_OUTPUT_LIMIT / (1024 * 1024)
        );
        match next {
            Some(next) if seen.insert(next.clone()) => cursor = Some(next),
            Some(_) => anyhow::bail!("codex app-server gave the same page twice"),
            None => break,
        }
    }
    let summary = converter.finish(&mut sink);
    anyhow::ensure!(
        summary.lines >= 2,
        "that session has no prompts to hatch from"
    );
    Ok(())
}

/// What the sidebar depends on, cheaply: tmux liveness and trace sizes.
pub fn seen(state: &State) -> anyhow::Result<Seen> {
    let mut live: Vec<String> = state.tmux.live()?.into_iter().map(|l| l.name).collect();
    live.sort();
    let traces = trace_files(&state.base)
        .into_iter()
        .filter_map(|p| {
            let len = fs::metadata(&p).ok()?.len();
            Some((p.file_stem()?.to_string_lossy().into_owned(), len))
        })
        .collect();
    Ok(Seen { live, traces })
}

fn trace_files(base: &Path) -> Vec<PathBuf> {
    match fs::read_dir(store::traces_dir(base)) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "jsonl"))
            .collect(),
        Err(_) => Vec::new(),
    }
}
