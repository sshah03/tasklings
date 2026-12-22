//! The one loop that owns `State`. Connection tasks only read lines and
//! forward them here; every decision is made in `handle`.

use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::protocol::{self, Call, ErrorKind};
use super::state::{Client, ClientId, State};
use super::{automation, hatches, replay, runs, sessions, settings, shared, tasklings, teach};

/// How often the loop checks tmux and the traces. The hook can't tell the
/// daemon anything (it must never block a session), so the daemon looks.
const TICK: Duration = Duration::from_secs(1);

/// Lines queued per client before it's considered stuck and dropped.
pub const CLIENT_QUEUE: usize = 64;

pub enum Event {
    Connected {
        client: ClientId,
        tx: mpsc::Sender<String>,
    },
    Line {
        client: ClientId,
        line: String,
    },
    Disconnected {
        client: ClientId,
    },
    /// A hatch pass started its `claude`.
    JobStarted {
        attempt: String,
        pid: u32,
    },
    /// A hatch pass finished; its outputs (or error) are on disk.
    JobDone {
        attempt: String,
        pass: u8,
        error: Option<String>,
    },
    /// A run's start job set up its worktree and agent, or failed to.
    RunStarted {
        run: String,
        error: Option<String>,
    },
    /// A publish job is about to create a branch on the remote; the loop
    /// saves that first.
    Creating {
        run: String,
        branch: String,
        /// Told whether it was saved.
        saved: std::sync::mpsc::Sender<bool>,
    },
    /// A publish job pushed a run's approved commit, or failed to: saved
    /// before the pull request is tried.
    Pushed {
        run: String,
        oid: String,
        outcome: runs::Outcome,
        /// Told whether the push was saved.
        saved: std::sync::mpsc::Sender<bool>,
    },
    /// A publish job finished; the loop records the outcome.
    Published {
        run: String,
        outcome: runs::Published,
    },
    /// The user's Codex threads, or why they couldn't be listed.
    CodexListed {
        threads: Result<Vec<tasklings_core::codex::Thread>, String>,
    },
    /// The start-up tool check finished.
    ToolsChecked {
        tools: Value,
    },
    /// A session import finished: its trace is written, or why not.
    Imported {
        id: String,
        error: Option<String>,
    },
    /// A look at a taskling's pull requests came back.
    Polled {
        name: String,
        /// The arming it was made for (a newer one drops its result).
        arming: u64,
        result: Result<super::automation::Looked, String>,
    },
    /// A Teach pass started its `claude`.
    TeachStarted {
        id: String,
        pid: u32,
    },
    /// A Teach pass finished (its files say how).
    Taught {
        id: String,
    },
}

/// Runs until `daemon.stop`, SIGTERM or SIGINT. SIGHUP is ignored, so closing
/// the terminal that started the daemon doesn't stop it.
pub async fn run(mut state: State, mut events: mpsc::Receiver<Event>) -> anyhow::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    while !state.stopping {
        tokio::select! {
            Some(event) = events.recv() => apply(&mut state, event),
            _ = tick.tick() => {
                on_tick(&mut state);
                // A full period before the next, even after a slow tick
                // (a wedged tmux): connections get their turn, so requests
                // are answered instead of waiting behind tick after tick.
                tick.reset();
            }
            _ = hangup.recv() => {}
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
        }
    }
    // Passes are short-lived children of this daemon: stop them with it, so
    // nothing keeps billing and their attempts read as interrupted.
    state.quitting.store(true, Ordering::SeqCst);
    hatches::stop_all(&mut state);
    teach::stop_all(&mut state, None);
    Ok(())
}

fn apply(state: &mut State, event: Event) {
    match event {
        Event::Polled {
            name,
            arming,
            result,
        } => {
            let (started, changed) = automation::polled(state, &name, arming, result);
            for run in &started {
                announce_run(state, run);
            }
            if changed {
                announce_library(state);
            }
        }
        Event::TeachStarted { id, pid } => teach::started(state, &id, pid),
        Event::Taught { id } => {
            teach::taught(state, &id);
            // Its taskling's page shows the suggestion.
            announce_library(state);
        }
        Event::ToolsChecked { tools } => {
            state.tools = Some(tools);
            state.checking_tools = false;
            if std::mem::take(&mut state.recheck_tools) {
                super::check_tools(state);
            }
        }
        Event::CodexListed { threads } => {
            state.codex_threads = Some(threads);
            state.listing_codex = false;
        }
        // Success needs no word: the tick finds the new trace and lists it.
        Event::Imported { id, error } => match error {
            Some(why) => {
                state.imports.insert(id, Some(why));
            }
            None => {
                state.imports.remove(&id);
            }
        },
        Event::Connected { client, tx } => {
            state.clients.insert(
                client,
                Client {
                    tx,
                    greeted: false,
                    events: false,
                    run: None,
                },
            );
        }
        Event::Disconnected { client } => {
            state.clients.remove(&client);
            state.parked.retain(|_, (c, _)| *c != client);
        }
        Event::Line { client, line } => {
            let mut changed = None;
            let mut library = false;
            let mut run = None;
            let reply = match protocol::decode(&line) {
                // Answered now, or parked until the user decides.
                Ok((id, Call::RunCheckpoint { summary, branch })) => {
                    match checkpoint(state, client, &summary, branch.as_deref()) {
                        Ok((run_id, runs::Checked::Now(result))) => {
                            run = Some(run_id);
                            Some(protocol::result(&id, result))
                        }
                        Ok((run_id, runs::Checked::Park)) => {
                            // One waiting call per run: an earlier one (a
                            // cancelled tool call, or two at once) is told
                            // rather than left hanging.
                            if let Some((earlier, request)) =
                                state.parked.insert(run_id.clone(), (client, id))
                            {
                                let superseded = ErrorKind::InvalidParams(
                                    "a newer checkpoint call replaced this one".into(),
                                );
                                send(state, earlier, protocol::error(&request, &superseded));
                            }
                            run = Some(run_id);
                            None
                        }
                        Err(kind) => Some(protocol::error(&id, &kind)),
                    }
                }
                Ok((id, call)) => {
                    changed = call.hatch_changed();
                    library = call.changes_library();
                    run = call.run_changed();
                    Some(match handle(state, client, call) {
                        Ok(result) => {
                            // `hatch.start` and `run.start` name theirs in
                            // the result.
                            if changed.as_deref() == Some("") {
                                changed = result["id"].as_str().map(str::to_owned);
                            }
                            if run.as_deref() == Some("") {
                                run = result["id"].as_str().map(str::to_owned);
                            }
                            protocol::result(&id, result)
                        }
                        Err(kind) => {
                            changed = None;
                            library = false;
                            run = None;
                            protocol::error(&id, &kind)
                        }
                    })
                }
                Err((id, kind)) => Some(protocol::error(&id, &kind)),
            };
            if let Some(reply) = reply {
                send(state, client, reply);
            }
            if let Some(run) = run {
                announce_run(state, &run);
            }
            if let Some(attempt) = changed {
                if hatches::exists(state, &attempt) {
                    announce_hatch(state, &attempt);
                } else {
                    announce_discard(state, &attempt);
                }
            }
            if library {
                announce_library(state);
            }
        }
        Event::RunStarted { run, error } => {
            runs::started(state, &run, error);
            announce_run(state, &run);
            // Its taskling's last run is now running, or didn't start.
            announce_library(state);
        }
        Event::Creating { run, branch, saved } => {
            let _ = saved.send(runs::creating(state, &run, &branch));
        }
        Event::Pushed {
            run,
            oid,
            outcome,
            saved,
        } => {
            let _ = saved.send(runs::pushed(state, &run, &oid, outcome));
            announce_run(state, &run);
        }
        Event::Published { run, outcome } => {
            runs::published(state, &run, outcome);
            announce_run(state, &run);
            // Its taskling's stats count publications.
            announce_library(state);
        }
        Event::JobStarted { attempt, pid } => {
            hatches::job_started(state, &attempt, pid);
            announce_hatch(state, &attempt);
        }
        Event::JobDone {
            attempt,
            pass,
            error,
        } => {
            if hatches::job_done(state, &attempt, pass, error.as_deref()) {
                announce_discard(state, &attempt);
            } else {
                announce_hatch(state, &attempt);
            }
        }
    }
}

/// Tells every client about the sessions when tmux or a trace changed.
fn on_tick(state: &mut State) {
    // Traces first: automation judges runs by them, including a run's
    // segments after `/clear`. Then automation, before anything returns
    // early: schedules don't wait for a terminal to change.
    sessions::refresh(state);
    let (started, changed) = automation::tick(state);
    for run in &started {
        announce_run(state, run);
    }
    if changed {
        announce_library(state);
    }
    let costed = runs::read_costs(state);
    for run in &costed {
        announce_run(state, run);
    }
    if !costed.is_empty() {
        announce_library(state);
    }
    let seen = match sessions::seen(state) {
        Ok(seen) => seen,
        Err(err) => {
            eprintln!("tasklings: checking sessions failed: {err:#}");
            return;
        }
    };
    if seen == state.seen {
        return;
    }
    // A terminal started or ended: a run's agent may have, too.
    let panes_changed = seen.live != state.seen.live;
    let before = std::mem::replace(&mut state.seen, seen);
    for closed in before.live {
        if !state.seen.live.contains(&closed) {
            runs::terminal_closed(state, &closed);
        }
    }
    match sessions::list(state) {
        Ok(list) => broadcast(state, &protocol::notification("sessions", list)),
        Err(err) => eprintln!("tasklings: listing sessions failed: {err}"),
    }
    if panes_changed {
        announce_library(state);
    }
}

/// Tells every client an attempt is gone.
fn announce_discard(state: &mut State, attempt: &str) {
    broadcast(state, &protocol::hatch_discarded(attempt));
}

/// Tells every client where a hatch attempt is now.
fn announce_hatch(state: &mut State, attempt: &str) {
    match hatches::snapshot(state, attempt) {
        Ok(snapshot) => broadcast(state, &protocol::notification("hatch", snapshot)),
        Err(err) => eprintln!("tasklings: hatch {attempt}: {err}"),
    }
}

/// Queues a line for every client that has said hello.
fn broadcast(state: &mut State, line: &str) {
    let greeted: Vec<ClientId> = state
        .clients
        .iter()
        .filter(|(_, c)| c.greeted && c.events)
        .map(|(id, _)| *id)
        .collect();
    for client in greeted {
        send(state, client, line.to_owned());
    }
}

/// Queues a line for a client, dropping the client if its queue is full.
pub(super) fn send(state: &mut State, client: ClientId, line: String) {
    let full = match state.clients.get(&client) {
        Some(c) => c.tx.try_send(line).is_err(),
        None => false,
    };
    if full {
        state.clients.remove(&client);
    }
}

/// `run.checkpoint`, which only a run's own connection may call. Handled
/// before `handle`, since only it can be answered later (parked).
fn checkpoint(
    state: &mut State,
    client: ClientId,
    summary: &str,
    branch: Option<&str>,
) -> Result<(String, runs::Checked), ErrorKind> {
    let Some(c) = state.clients.get(&client).filter(|c| c.greeted) else {
        return Err(ErrorKind::HelloRequired);
    };
    let Some(run) = c.run.clone() else {
        return Err(ErrorKind::Forbidden(
            "only a run's own connection can call run.checkpoint".into(),
        ));
    };
    runs::checkpoint(state, &run, summary, branch).map(|checked| (run, checked))
}

/// A problem in the user's Claude Code settings that stops runs, for the
/// first screen to show before the first run hits it; null when none.
fn claude_settings(state: &State) -> Value {
    let path = crate::store::claude_user_settings_path(&state.home);
    let problem = match runs::user_settings(&path) {
        Ok(user) if user.hooks_disabled => {
            "turns on disableAllHooks, which would switch off the checks on every run; runs won't start until it's removed".to_owned()
        }
        Ok(_) => return Value::Null,
        Err(err) => format!("{err:#}"),
    };
    json!({ "path": path, "problem": problem })
}

/// Tells clients the library as it is now.
fn announce_library(state: &mut State) {
    match tasklings::list(state) {
        Ok(list) => broadcast(state, &protocol::notification("tasklings", list)),
        Err(err) => eprintln!("tasklings: listing tasklings failed: {err}"),
    }
}

/// Tells clients that asked for events about one run, or that it's gone.
fn announce_run(state: &mut State, run: &str) {
    if !runs::exists(state, run) {
        broadcast(state, &protocol::run_removed(run));
        return;
    }
    match runs::get(state, run) {
        Ok(snapshot) => broadcast(state, &protocol::notification("run", snapshot)),
        Err(err) => eprintln!("tasklings: run {run}: {err}"),
    }
}

/// Serves one request. The same function serves every transport.
pub fn handle(state: &mut State, client: ClientId, call: Call) -> Result<Value, ErrorKind> {
    let greeted = state.clients.get(&client).is_some_and(|c| c.greeted);
    let scoped = state.clients.get(&client).and_then(|c| c.run.clone());
    match call {
        Call::Hello {
            protocol: theirs,
            events,
            run,
        } => {
            if theirs != protocol::PROTOCOL {
                return Err(ErrorKind::ProtocolMismatch {
                    ours: protocol::PROTOCOL,
                    theirs,
                });
            }
            if let Some(run) = &run {
                runs::get(state, run)?;
            }
            if let Some(c) = state.clients.get_mut(&client) {
                // Once scoped, always scoped.
                if c.run.is_none() {
                    c.run = run;
                }
                c.greeted = true;
                // A run's connection hears nothing about other runs.
                c.events = events && c.run.is_none();
            }
            // A page connected: it shows what's installed, so look (once;
            // Check again looks again).
            let page = state.clients.get(&client).is_some_and(|c| c.events);
            if page && state.tools.is_none() {
                super::check_tools(state);
            }
            // And the Codex sessions Home offers to bring in (starting Codex,
            // so once; Check again looks again).
            if page && state.codex_threads.is_none() {
                sessions::list_codex(state);
            }
            Ok(json!({
                "protocol": protocol::PROTOCOL,
                "build": state.build,
                "exe": state.exe,
                "pid": state.pid,
            }))
        }
        // Allowed before `hello`, so a client speaking another protocol can
        // still replace this daemon. Reaching the loop at all is the
        // authentication (file permissions, or the web token).
        Call::DaemonStop if scoped.is_some() => Err(ErrorKind::Forbidden(
            "this connection belongs to a run, which can only call run.checkpoint".into(),
        )),
        Call::DaemonStop => {
            state.stopping = true;
            Ok(json!({ "stopping": true }))
        }
        _ if !greeted => Err(ErrorKind::HelloRequired),
        // A run's connection exists to ask for approval, never to give it.
        _ if scoped.is_some() => Err(ErrorKind::Forbidden(
            "this connection belongs to a run, which can only call run.checkpoint".into(),
        )),
        Call::DaemonStatus => Ok(json!({
            "protocol": protocol::PROTOCOL,
            "build": state.build,
            "exe": state.exe,
            "pid": state.pid,
            "started_ms": state.started_ms,
            "clients": state.clients.len(),
            "tools": state.tools,
            "claude_settings": claude_settings(state),
        })),
        Call::DaemonCheck => {
            super::check_tools(state);
            sessions::list_codex(state);
            Ok(json!({ "checking": true }))
        }
        Call::SessionList => sessions::list(state),
        Call::SessionOpen { cwd, args } => sessions::open(state, &cwd, &args),
        Call::SessionClose { id } => sessions::close(state, &id),
        Call::SessionRemove { id } => sessions::remove(state, &id),
        Call::SessionImportable => sessions::importable(state),
        Call::SessionImport { id } => sessions::import(state, &id),
        Call::SessionTurns { id } => sessions::turns(state, &id),
        Call::HatchStart {
            session,
            from,
            to,
            describe,
        } => hatches::start(state, &session, from, to, describe),
        Call::HatchGet { id } => hatches::snapshot(state, &id),
        Call::HatchList => hatches::list(state),
        Call::HatchEdit { id, draft } => hatches::edit(state, &id, draft),
        Call::HatchQuestions { id } => hatches::questions(state, &id),
        Call::HatchBack { id, to } => hatches::back(state, &id, &to),
        Call::HatchAnswer { id, answers } => hatches::answer(state, &id, answers),
        Call::HatchInstall {
            id,
            name,
            look,
            browser_actions,
        } => hatches::install(state, &id, &name, look, browser_actions),
        Call::HatchDiscard { id } => hatches::discard(state, &id),
        Call::TasklingList => tasklings::list(state),
        Call::TasklingGet { name } => tasklings::get(state, &name),
        Call::TasklingOrigin { name } => replay::shown(state, &name),
        Call::TasklingSave { name, taskling } => tasklings::save(state, &name, taskling),
        Call::TasklingLook { name, look } => tasklings::look(state, &name, look),
        Call::TasklingRemove { name } => {
            // Its Teach passes stop first, so none writes into it after.
            teach::stop_all(state, Some(&name));
            tasklings::remove(state, &name)
        }
        Call::TasklingPause { name, paused } => tasklings::pause(state, &name, paused),
        Call::TasklingRollback { name, to, version } => {
            tasklings::rollback(state, &name, to, version)
        }
        Call::TeachStart {
            name,
            session,
            from,
            to,
        } => {
            let started = teach::start(state, &name, &session, from, to)?;
            if let Some(run) = runs::taught(state, &session) {
                announce_run(state, &run);
            }
            Ok(started)
        }
        Call::ShareList => shared::list(state),
        Call::ShareGet { repo, name } => shared::get(state, &repo, &name),
        Call::ShareAdd { repo, name, text } => shared::add(state, &repo, &name, &text),
        Call::SharePreview { name, repo } => shared::preview(state, &name, &repo),
        Call::ShareWrite {
            name,
            repo,
            text,
            replaces,
        } => shared::write(state, &name, &repo, &text, replaces.as_deref()),
        Call::TeachApply { name, id } => teach::apply(state, &name, &id),
        Call::TeachDismiss { name, id } => teach::dismiss(state, &name, &id),
        Call::AutomationSet {
            name,
            automation: wanted,
        } => automation::set(state, &name, wanted),
        Call::AutomationClear { name } => automation::clear(state, &name),
        Call::AutomationSeen { name } => automation::seen(state, &name),
        Call::SettingsGet => settings::get(state),
        Call::SettingsSet { settings: changes } => settings::set(state, &changes),
        Call::HatchRetry { id } => hatches::retry(state, &id),
        Call::HatchCancel { id } => hatches::cancel(state, &id),
        Call::RunStart {
            taskling,
            repo,
            folder,
            base,
            inputs,
            note,
            version,
            started_by,
        } => runs::start(
            state,
            &taskling,
            runs::Start {
                repo: repo.as_deref(),
                folder: folder.as_deref(),
                base: base.as_deref(),
                inputs: &inputs,
                note: note.as_deref().unwrap_or(""),
                version,
                started_by,
                at: None,
            },
        ),
        Call::RunList => runs::list(state),
        Call::RunGet { id } => runs::get_with_result(state, &id),
        Call::RunFile { id, path } => runs::file(state, &id, &path),
        Call::RunStop { id } => runs::stop(state, &id),
        Call::RunDone { id } => runs::done(state, &id),
        Call::RunApprove { id, oid, from, to } => runs::approve(state, &id, &oid, &from, &to),
        Call::RunReject { id, oid, reason } => runs::reject(state, &id, &oid, reason.as_deref()),
        Call::RunDiff { id } => runs::diff(state, &id),
        Call::RunCompare { id } => replay::compare(state, &id),
        Call::RunRemove { id, force } => runs::remove(state, &id, force),
        Call::RunCheckpoint { .. } => unreachable!("run.checkpoint is handled before `handle`"),
    }
}
