//! Traces: the line format the hook writes, and reading a trace back as
//! turns, tool calls and corrections.
//!
//! The hook (in the binary) reads stdin, calls `line`, and appends the result.

use serde_json::{Map, Value, json};

use crate::redact::{clean, is_secret_name};

/// Version of the trace line format (`{"v": 1, "ts_ms": …, "event": …}`).
pub const TRACE_FORMAT: u32 = 1;

/// A line above this many bytes is replaced by a summary that keeps only the
/// envelope, so one huge event can't bloat the trace.
pub const LINE_LIMIT: usize = 256 * 1024;

/// Fields that identify an event rather than describe it. They are stored as
/// they arrive: redacting them would break pairing tool calls with results.
const ENVELOPE: &[&str] = &[
    "session_id",
    "prompt_id",
    "tool_use_id",
    "hook_event_name",
    "tool_name",
    "transcript_path",
    "cwd",
    "permission_mode",
    "source",
    "reason",
];

/// The JSONL line (without the newline) for one hook event. `term` is the
/// terminal the event came from (`TASKLINGS_TERM`): `/clear` starts a new
/// Claude session, and a new trace file, in the same terminal.
pub fn line(event: Value, ts_ms: u64, term: Option<&str>) -> String {
    let mut full = json!({ "v": TRACE_FORMAT, "ts_ms": ts_ms, "event": clean_event(event) });
    let term = term.filter(|t| is_plain_id(t));
    if let Some(term) = term {
        full["term"] = Value::from(term);
    }
    let text = full.to_string();
    if text.len() <= LINE_LIMIT {
        return text;
    }
    let mut envelope = Map::new();
    for key in ENVELOPE {
        if let Some(value) = full["event"].get(*key) {
            envelope.insert((*key).to_owned(), value.clone());
        }
    }
    let mut short = json!({
        "v": TRACE_FORMAT,
        "ts_ms": ts_ms,
        "event": envelope,
        "oversized": { "bytes": text.len() },
    });
    if let Some(term) = term {
        short["term"] = Value::from(term);
    }
    short.to_string()
}

/// Letters, digits, `-` and `_`, at most 128: safe as a file name and in JSON.
pub fn is_plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The line `tasklings claude` writes when it starts or resumes a session.
/// Hook events can't say whether anyone could answer a permission prompt; the
/// launcher knows, because it sees `-p`.
pub fn launch_line(headless: bool, ts_ms: u64) -> String {
    json!({ "v": TRACE_FORMAT, "ts_ms": ts_ms, "launch": { "headless": headless } }).to_string()
}

/// The line the daemon appends to a run's trace when the user sends its
/// work back: the reason is what the agent was told, so it outlives the
/// delivery (Teach reads it, and it makes the run not clean). Redacted and
/// capped like any payload.
pub fn sent_back_line(reason: Option<&str>, ts_ms: u64) -> String {
    json!({ "v": TRACE_FORMAT, "ts_ms": ts_ms, "sent_back": { "reason": reason.map(clean) } })
        .to_string()
}

/// The line `run.remove` appends to a run's terminal: the run is gone, so
/// the sidebar leaves the terminal out; its taskling's page (and Teach)
/// still read the trace.
pub fn run_removed_line(ts_ms: u64) -> String {
    json!({ "v": TRACE_FORMAT, "ts_ms": ts_ms, "run_removed": {} }).to_string()
}

/// The line the guard appends when it refuses a call because nobody can
/// answer (a run started on its own): what was refused and why, so the
/// verdict and the checkpoint card see it whenever it happened. Redacted
/// and capped like any payload.
pub fn refused_line(what: &str, reason: &str, ts_ms: u64) -> String {
    json!({ "v": TRACE_FORMAT, "ts_ms": ts_ms, "refused": { "what": clean(what), "reason": clean(reason) } })
        .to_string()
}

/// The line for input that couldn't be read as an event at all.
pub fn unreadable_line(bytes: usize, ts_ms: u64) -> String {
    json!({ "v": TRACE_FORMAT, "ts_ms": ts_ms, "unreadable": { "bytes": bytes } }).to_string()
}

/// Redacts and caps every string in a hook event, except envelope fields.
pub fn clean_event(event: Value) -> Value {
    match event {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| {
                    let value = if ENVELOPE.contains(&key.as_str()) {
                        value
                    } else {
                        clean_value(value, Some(&key))
                    };
                    (key, value)
                })
                .collect(),
        ),
        other => clean_value(other, None),
    }
}

fn clean_value(value: Value, key: Option<&str>) -> Value {
    match value {
        // Under a secret key, any value goes: a string, a number, an object.
        Value::String(s)
            if key.is_some_and(is_secret_name) && (s.is_empty() || s.starts_with('$')) =>
        {
            Value::String(s)
        }
        ref v if key.is_some_and(is_secret_name) && !v.is_null() => {
            Value::String("[redacted:field]".to_owned())
        }
        Value::String(s) => Value::String(clean(&s)),
        Value::Array(items) => {
            Value::Array(items.into_iter().map(|v| clean_value(v, key)).collect())
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| {
                    let v = clean_value(v, Some(&k));
                    (k, v)
                })
                .collect(),
        ),
        other => other,
    }
}

/// A session read back from its trace.
#[derive(Debug, Default, PartialEq)]
pub struct Session {
    pub id: Option<String>,
    pub cwd: Option<String>,
    pub started_ms: Option<u64>,
    /// The terminal this session ran in, if it was started by Tasklings.
    pub term: Option<String>,
    pub turns: Vec<Turn>,
    /// A tool waiting at a permission prompt with nothing after it: the user
    /// hasn't answered yet (or the session was cut off there).
    pub waiting: Option<String>,
    /// Lines that aren't trace events: partial writes, unreadable hook input.
    pub skipped: usize,
    /// Converted from Claude Code's own transcript: Tasklings didn't watch
    /// it, so whether the user was asked before a tool ran isn't known.
    pub imported: Option<Imported>,
    /// A run's terminal whose run was removed (`run_removed_line`).
    pub run_removed: bool,
    /// Work the user sent back (in a run): after which turn, and why.
    pub sent_back: Vec<SentBack>,
    /// Calls the guard refused because nobody could answer.
    pub refused: Vec<Refusal>,
    /// The permission mode it started in, as Claude Code reports it on its
    /// first event that says.
    pub mode: Option<String>,
    /// Every working directory its events reported, in order, once each
    /// (`cd` moves Claude Code's; `cwd` is only the first).
    pub cwds: Vec<String>,
    /// The IDs of background work whose result Claude Code delivered.
    pub delivered: Vec<String>,
    /// When its last prompt, tool call or stop was traced (a subagent's
    /// calls count), or 0.
    pub last_activity_ms: u64,
}

/// How long background work that hasn't reported back is waited for once
/// the session has gone quiet: a server or watcher left running never
/// reports, and a long test run in the background rarely takes this long.
pub const BACKGROUND_QUIET_MS: u64 = 30 * 60 * 1000;

/// Whether the agent started work in the background whose result hasn't been
/// delivered yet, and the session was active within `BACKGROUND_QUIET_MS`
/// of `now_ms`: its turn may have ended, but it isn't through.
pub fn background_pending(session: &Session, now_ms: u64) -> bool {
    now_ms.saturating_sub(session.last_activity_ms) < BACKGROUND_QUIET_MS
        && session
            .turns
            .iter()
            .flat_map(|t| &t.actions)
            .filter_map(|a| a.background.as_deref())
            .any(|id| !session.delivered.iter().any(|d| d == id))
}

/// The ID a tool's result names as started in the background, if the
/// session's own agent called it (a subagent's events carry `agent_id`,
/// and their background work reports to the subagent).
fn background_id(event: &Value) -> Option<String> {
    if event.get("agent_id").is_some_and(|a| !a.is_null()) {
        return None;
    }
    let response = event.get("tool_response")?;
    let id = match response.get("backgroundTaskId") {
        Some(id) => id,
        None if response["isAsync"] == true => response.get("agentId")?,
        None => return None,
    };
    id.as_str().filter(|id| !id.is_empty()).map(str::to_owned)
}

/// The background work a delivered prompt reports on: a command's
/// `<task-id>`, or the subagent it's `from`.
fn delivered_id(prompt: &str) -> Option<&str> {
    let (start, end) = if prompt.starts_with("<task-notification>") {
        ("<task-id>", "</task-id>")
    } else if prompt.starts_with("<agent-message from=\"") {
        ("from=\"", "\"")
    } else {
        return None;
    };
    let rest = &prompt[prompt.find(start)? + start.len()..];
    Some(&rest[..rest.find(end)?])
}

/// Write tools, by the input key that names the file they write.
const WRITTEN_PATH: &[(&str, &str)] = &[
    ("Write", "file_path"),
    ("Edit", "file_path"),
    ("MultiEdit", "file_path"),
    ("NotebookEdit", "notebook_path"),
];

/// The directories a session worked in: every working directory it reported,
/// and the folder of every file a write tool wrote, by absolute path. Where
/// it ran is decided from all of them, not from the first alone.
pub fn worked_in(session: &Session) -> Vec<String> {
    let mut dirs = session.cwds.clone();
    for action in session.turns.iter().flat_map(|t| &t.actions) {
        let Some((_, key)) = WRITTEN_PATH.iter().find(|(tool, _)| *tool == action.tool) else {
            continue;
        };
        if let Some(path) = action.input[*key].as_str()
            && path.starts_with('/')
            && let Some((dir, _)) = path.rsplit_once('/')
        {
            let dir = if dir.is_empty() { "/" } else { dir };
            if !dirs.iter().any(|d| d == dir) {
                dirs.push(dir.to_owned());
            }
        }
    }
    dirs
}

/// A call refused in a run nobody was watching, as the guard recorded it.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    /// The call, described (`Bash: npm publish`).
    pub what: String,
    pub reason: String,
}

/// Work sent back by the user, as the run's trace recorded it.
#[derive(Debug, Clone, PartialEq)]
pub struct SentBack {
    /// The turn it came in (the last one before it).
    pub turn: usize,
    pub reason: Option<String>,
}

/// What an `import` line says about a converted transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    /// Whose history it came from: `claude-code` or `codex`.
    pub from: String,
    /// The version of the agent that wrote it.
    pub version: String,
    /// Its conversation records that couldn't be used.
    pub skipped: u64,
}

/// Everything that happened in answer to one prompt.
#[derive(Debug, PartialEq)]
pub struct Turn {
    /// 1-based, in the order prompts were sent.
    pub number: usize,
    pub prompt_id: String,
    pub prompt: Option<String>,
    pub actions: Vec<Action>,
    pub reply: Option<String>,
    /// The agent reached `Stop` on its own.
    pub finished: bool,
    /// Started by Claude Code handing the agent a background task's result
    /// (a command, a Monitor, a tool call it moved to the background), not
    /// by the user: fixtures/claude-2.1.348/hooks.
    pub notification: bool,
}

/// One tool call.
#[derive(Debug, PartialEq)]
pub struct Action {
    pub tool_use_id: String,
    pub tool: String,
    pub input: Value,
    pub outcome: Outcome,
    /// What the tool returned, or its error, as stored in the trace.
    pub output: Option<String>,
    /// The ID of work the session's own agent started in the background with
    /// this call (a command's `backgroundTaskId`, an async subagent's
    /// `agentId`: fixtures/claude-2.1.351/hooks), whose result Claude Code
    /// delivers later as a prompt.
    pub background: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Ok,
    Failed(String),
    Interrupted,
    /// Denied by auto mode's classifier (`PermissionDenied`).
    Denied,
    /// The user was asked for permission and said no, or pressed Esc at the
    /// prompt: a `PermissionRequest` with no result after it.
    Declined,
    /// Started and never finished, with no prompt shown: blocked by a
    /// permission rule (as in `claude -p`), or the session was cut short.
    NoResult,
}

/// A moment where the user stepped in. The distiller turns these into rules.
#[derive(Debug, Clone, PartialEq)]
pub enum Correction {
    Interrupted {
        turn: usize,
        tool: String,
    },
    Denied {
        turn: usize,
        tool: String,
    },
    Declined {
        turn: usize,
        tool: String,
    },
    /// A new prompt arrived before the agent finished the previous one.
    Redirect {
        turn: usize,
    },
    /// In a run: the user sent the work back, saying why.
    SentBack {
        turn: usize,
        reason: Option<String>,
    },
}

/// One trace line, by what wrote it.
enum Record {
    /// A hook event.
    Event(Value),
    /// `tasklings claude` started or resumed the session.
    Launch { headless: bool },
    /// The daemon: the user sent a run's work back.
    SentBack { reason: Option<String> },
    /// The guard: it refused a call nobody could answer.
    Refused(Refusal),
}

/// When and where some of a session's turns ran.
#[derive(Debug, PartialEq, Eq)]
pub struct Span {
    /// The first turn's first event.
    pub start_ms: u64,
    /// The last turn's last event.
    pub end_ms: u64,
    /// Where the first turn started.
    pub cwd: String,
}

/// The span of turns `from` to `to` (1-based, inclusive), if they're in the
/// trace and say where they ran.
pub fn span(text: &str, from: usize, to: usize) -> Option<Span> {
    let session = read(text);
    let ids: Vec<&str> = session
        .turns
        .iter()
        .filter(|t| (from..=to).contains(&t.number))
        .map(|t| t.prompt_id.as_str())
        .collect();
    let mut events: Vec<(u64, Value)> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| {
            v["event"]["prompt_id"]
                .as_str()
                .is_some_and(|id| ids.contains(&id))
        })
        .filter_map(|mut v| Some((v["ts_ms"].as_u64()?, v["event"].take())))
        .collect();
    events.sort_by_key(|(ts, _)| *ts);
    let cwd = events.iter().find_map(|(_, e)| e["cwd"].as_str());
    Some(Span {
        start_ms: events.first()?.0,
        end_ms: events.last()?.0,
        cwd: cwd.or(session.cwd.as_deref())?.to_owned(),
    })
}

/// Reads a trace file's contents. Lines are put in time order, because
/// parallel tool calls can append out of order.
pub fn read(text: &str) -> Session {
    read_until(text, u64::MAX)
}

/// The same, leaving out what happened after `until_ms`: a run is judged
/// up to its publication (closing it afterwards isn't a correction).
pub fn read_until(text: &str, until_ms: u64) -> Session {
    let mut session = Session::default();
    // Each line keeps what kind of record it is through sorting: a hook
    // event's own fields can never be read as a launch or a send-back.
    let mut records: Vec<(u64, Record)> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let parsed: Option<Value> = serde_json::from_str(line).ok();
        match parsed {
            Some(mut v) if v["v"] == TRACE_FORMAT && v["event"].is_object() => {
                let ts = v["ts_ms"].as_u64().unwrap_or(0);
                if let Some(term) = v["term"].as_str() {
                    session.term.get_or_insert_with(|| term.to_owned());
                }
                records.push((ts, Record::Event(v["event"].take())));
            }
            Some(v) if v["v"] == TRACE_FORMAT && v["launch"]["headless"].is_boolean() => {
                let ts = v["ts_ms"].as_u64().unwrap_or(0);
                records.push((
                    ts,
                    Record::Launch {
                        headless: v["launch"]["headless"] == true,
                    },
                ));
            }
            Some(v) if v["v"] == TRACE_FORMAT && v["sent_back"].is_object() => {
                let ts = v["ts_ms"].as_u64().unwrap_or(0);
                let reason = v["sent_back"]["reason"].as_str().map(str::to_owned);
                records.push((ts, Record::SentBack { reason }));
            }
            Some(v) if v["v"] == TRACE_FORMAT && v["refused"]["what"].is_string() => {
                let ts = v["ts_ms"].as_u64().unwrap_or(0);
                let field = |k: &str| v["refused"][k].as_str().unwrap_or_default().to_owned();
                records.push((
                    ts,
                    Record::Refused(Refusal {
                        what: field("what"),
                        reason: field("reason"),
                    }),
                ));
            }
            Some(v) if v["v"] == TRACE_FORMAT && v["run_removed"].is_object() => {
                session.run_removed = true;
            }
            Some(v) if v["v"] == TRACE_FORMAT && v["import"].is_object() => {
                session.imported = Some(Imported {
                    from: match v["import"]["from"].as_str() {
                        Some("codex") => "codex",
                        _ => "claude-code",
                    }
                    .to_owned(),
                    version: v["import"]["version"]
                        .as_str()
                        .unwrap_or("unknown")
                        .to_owned(),
                    skipped: v["import"]["skipped"].as_u64().unwrap_or(0),
                });
                let ts = v["ts_ms"].as_u64().unwrap_or(0);
                session.started_ms = Some(session.started_ms.map_or(ts, |s| s.min(ts)));
            }
            _ => session.skipped += 1,
        }
    }
    records.retain(|(ts, _)| *ts <= until_ms);
    records.sort_by_key(|(ts, _)| *ts);

    // Whether anyone could answer a permission prompt; unknown without a
    // launch line (sessions started outside Tasklings).
    let mut headless: Option<bool> = None;
    // Prompts left unanswered, by (prompt_id, tool_use_id, time), and the time
    // of the last sign the session went on after them.
    let mut asked: Vec<(String, String, u64)> = Vec::new();
    let mut last_activity = 0;
    for (ts, record) in records {
        let event = match record {
            Record::SentBack { reason } => {
                session.sent_back.push(SentBack {
                    turn: session.turns.len().max(1),
                    reason,
                });
                continue;
            }
            Record::Refused(refusal) => {
                session.refused.push(refusal);
                continue;
            }
            Record::Launch { headless: h } => {
                headless = Some(h);
                // Launching is when the session started, before any hook fires.
                session.started_ms = session.started_ms.or(Some(ts));
                continue;
            }
            Record::Event(event) => event,
        };
        let text = |key: &str| event.get(key).and_then(Value::as_str).map(str::to_owned);
        session.id = session.id.or_else(|| text("session_id"));
        session.cwd = session.cwd.or_else(|| text("cwd"));
        if let Some(cwd) = text("cwd")
            && !session.cwds.contains(&cwd)
        {
            session.cwds.push(cwd);
        }
        session.mode = session.mode.or_else(|| text("permission_mode"));
        session.started_ms = session.started_ms.or(Some(ts));

        let name = text("hook_event_name").unwrap_or_default();
        // Session-level events carry no prompt, or the last prompt's ID.
        if matches!(name.as_str(), "SessionStart" | "SessionEnd" | "PreCompact") {
            continue;
        }
        let Some(prompt_id) = text("prompt_id") else {
            continue;
        };
        let turn = turn_for(&mut session.turns, &prompt_id);
        let tool_use_id = text("tool_use_id").unwrap_or_default();
        match name.as_str() {
            "UserPromptSubmit" => {
                let prompt = text("prompt");
                let delivered = prompt
                    .as_deref()
                    .is_some_and(|p| DELIVERED.iter().any(|d| p.starts_with(d)));
                let earlier = turn.prompt.is_some() || !turn.actions.is_empty() || turn.finished;
                // The agent is working again, even after a `Stop`.
                turn.finished = false;
                if let Some(id) = prompt.as_deref().and_then(delivered_id) {
                    session.delivered.push(id.to_owned());
                }
                // A subagent's report can arrive inside a turn, with its
                // prompt ID: what started the turn stays (the user's prompt,
                // or a lost line that leaves it unknown).
                if delivered && earlier && !turn.notification {
                    continue;
                }
                turn.prompt = prompt;
                turn.notification = delivered;
            }
            "Stop" => {
                turn.finished = true;
                turn.reply = text("last_assistant_message");
            }
            "PreToolUse" => {
                if !turn.actions.iter().any(|a| a.tool_use_id == tool_use_id) {
                    turn.actions.push(Action {
                        tool_use_id,
                        tool: text("tool_name").unwrap_or_default(),
                        input: event.get("tool_input").cloned().unwrap_or(Value::Null),
                        outcome: Outcome::NoResult,
                        output: None,
                        background: None,
                    });
                }
            }
            // It carries no tool_use_id, so it belongs to the latest call in
            // the turn with the same tool and input that has no result yet.
            // `claude -p` raises it too and refuses it itself, so in a
            // headless session it isn't the user declining.
            "PermissionRequest" if headless != Some(true) => {
                let tool = text("tool_name").unwrap_or_default();
                let input = event.get("tool_input").unwrap_or(&Value::Null);
                if let Some(action) =
                    turn.actions.iter_mut().rev().find(|a| {
                        a.outcome == Outcome::NoResult && a.tool == tool && &a.input == input
                    })
                {
                    asked.push((prompt_id.clone(), action.tool_use_id.clone(), ts));
                }
            }
            "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
                let outcome = match name.as_str() {
                    "PostToolUse" => Outcome::Ok,
                    "PermissionDenied" => Outcome::Denied,
                    _ if event["is_interrupt"] == true => Outcome::Interrupted,
                    _ => Outcome::Failed(text("error").unwrap_or_default()),
                };
                let output = event.get("tool_response").and_then(response_text);
                let background = background_id(&event);
                match turn
                    .actions
                    .iter_mut()
                    .find(|a| a.tool_use_id == tool_use_id)
                {
                    Some(action) => {
                        action.outcome = outcome;
                        action.output = output;
                        action.background = background;
                    }
                    None => turn.actions.push(Action {
                        tool_use_id,
                        tool: text("tool_name").unwrap_or_default(),
                        input: event.get("tool_input").cloned().unwrap_or(Value::Null),
                        outcome,
                        output,
                        background,
                    }),
                }
            }
            _ => {}
        }
        if matches!(name.as_str(), "UserPromptSubmit" | "PreToolUse" | "Stop") {
            last_activity = last_activity.max(ts);
        }
    }
    session.last_activity_ms = last_activity;
    // A prompt with no result was declined only if the session went on after
    // it; if the trace stops there, the session may just have been cut off.
    for (prompt_id, tool_use_id, ts) in asked {
        if last_activity <= ts {
            let tool = session
                .turns
                .iter()
                .flat_map(|t| &t.actions)
                .find(|a| a.tool_use_id == tool_use_id && a.outcome == Outcome::NoResult)
                .map(|a| a.tool.clone());
            session.waiting = tool.or(session.waiting.take());
            continue;
        }
        let action = session
            .turns
            .iter_mut()
            .filter(|t| t.prompt_id == prompt_id)
            .flat_map(|t| t.actions.iter_mut())
            .find(|a| a.tool_use_id == tool_use_id && a.outcome == Outcome::NoResult);
        if let Some(action) = action {
            action.outcome = Outcome::Declined;
        }
    }
    session
}

/// The useful text in a tool response: command output, file contents, or
/// text content blocks. Anything else is shown as its JSON.
fn response_text(response: &Value) -> Option<String> {
    if let Some(text) = response.as_str() {
        return Some(text.to_owned());
    }
    if response.get("stdout").is_some() {
        let parts: Vec<&str> = ["stdout", "stderr"]
            .iter()
            .filter_map(|key| response.get(key).and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .collect();
        return Some(parts.join("\n"));
    }
    if let Some(content) = response.pointer("/file/content").and_then(Value::as_str) {
        return Some(content.to_owned());
    }
    if let Some(blocks) = response.get("content").and_then(Value::as_array) {
        let text: Vec<&str> = blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect();
        if !text.is_empty() {
            return Some(text.join("\n"));
        }
    }
    (!response.is_null()).then(|| response.to_string())
}

fn turn_for<'a>(turns: &'a mut Vec<Turn>, prompt_id: &str) -> &'a mut Turn {
    let index = match turns.iter().position(|t| t.prompt_id == prompt_id) {
        Some(index) => index,
        None => {
            turns.push(Turn {
                number: turns.len() + 1,
                prompt_id: prompt_id.to_owned(),
                prompt: None,
                actions: Vec::new(),
                reply: None,
                finished: false,
                notification: false,
            });
            turns.len() - 1
        }
    };
    &mut turns[index]
}

/// Successful tool calls a session needs before it looks like a job worth
/// repeating, and the tools that count as doing something (not just looking).
/// A first guess from the M0 gate (a read-only Q&A session must not light up
/// the Hatch button); to be measured on the owner's sessions at checkpoint E.
const REPEATABLE_MIN_ACTIONS: usize = 3;
const DOING_TOOLS: &[&str] = &["Edit", "MultiEdit", "Write", "NotebookEdit", "Bash"];

/// Whether the Hatch button should be full: a finished turn, a few tool calls
/// that worked, and at least one that changed something. Pure and cheap: it
/// runs for every session on every change, never with a model.
pub fn looks_repeatable(session: &Session) -> bool {
    let ok: Vec<&Action> = session
        .turns
        .iter()
        .flat_map(|t| &t.actions)
        .filter(|a| a.outcome == Outcome::Ok)
        .collect();
    session.turns.iter().any(|t| t.finished)
        && ok.len() >= REPEATABLE_MIN_ACTIONS
        && ok.iter().any(|a| DOING_TOOLS.contains(&a.tool.as_str()))
}

/// The session as the web client sees it: numbered turns with each tool
/// call described in one line, plus what the sidebar needs.
pub fn to_json(session: &Session) -> Value {
    let cwd = session.cwd.as_deref();
    let turns: Vec<Value> = session
        .turns
        .iter()
        .map(|turn| {
            let actions: Vec<Value> = turn
                .actions
                .iter()
                .map(|a| {
                    let (outcome, error) = match &a.outcome {
                        Outcome::Ok => ("ok", None),
                        Outcome::Failed(error) => ("failed", Some(first_line(error, 200))),
                        Outcome::Interrupted => ("interrupted", None),
                        Outcome::Denied => ("denied", None),
                        Outcome::Declined => ("declined", None),
                        Outcome::NoResult => ("no_result", None),
                    };
                    json!({
                        "tool": a.tool,
                        "what": describe_input(&a.tool, &a.input, cwd),
                        "outcome": outcome,
                        "error": error,
                    })
                })
                .collect();
            json!({
                "number": turn.number,
                "prompt": turn.prompt,
                "reply": turn.reply,
                "finished": turn.finished,
                "actions": actions,
            })
        })
        .collect();
    json!({
        "id": session.id,
        "term": session.term,
        "cwd": session.cwd,
        "started_ms": session.started_ms,
        "waiting": session.waiting,
        "looks_repeatable": looks_repeatable(session),
        "imported": session.imported.as_ref().map(|i| json!({ "from": i.from, "version": i.version, "skipped": i.skipped })),
        "turns": turns,
    })
}

/// How prompts Claude Code delivers, not typed by the user, start: a
/// background task's result, and a subagent's report.
const DELIVERED: &[&str] = &["<task-notification>", "<agent-message from=\""];

/// Characters of a session's title.
const TITLE_LIMIT: usize = 60;

/// A short name for a session: the first line of its first prompt.
pub fn title(session: &Session) -> Option<String> {
    let prompt = session.turns.iter().find_map(|t| t.prompt.as_deref())?;
    let first = prompt.lines().next().unwrap_or("").trim();
    Some(first.chars().take(TITLE_LIMIT).collect())
}

/// Moments where the user stepped in, in turn order.
pub fn corrections(session: &Session) -> Vec<Correction> {
    let sent_back = |turn: usize| {
        session
            .sent_back
            .iter()
            .filter(move |b| b.turn == turn)
            .map(|b| Correction::SentBack {
                turn: b.turn,
                reason: b.reason.clone(),
            })
    };
    let mut found = Vec::new();
    for (i, turn) in session.turns.iter().enumerate() {
        // A background result arriving mid-turn isn't the user cutting in.
        if i > 0 && !session.turns[i - 1].finished && !turn.notification {
            found.push(Correction::Redirect { turn: turn.number });
        }
        for action in &turn.actions {
            let (turn, tool) = (turn.number, action.tool.clone());
            match action.outcome {
                Outcome::Interrupted => found.push(Correction::Interrupted { turn, tool }),
                Outcome::Denied => found.push(Correction::Denied { turn, tool }),
                Outcome::Declined => found.push(Correction::Declined { turn, tool }),
                // Blocked by a rule or cut off: not something the user did.
                Outcome::Ok | Outcome::Failed(_) | Outcome::NoResult => {}
            }
        }
        // A send-back comes after the turn it ended.
        found.extend(sent_back(turn.number));
    }
    if session.turns.is_empty() {
        found.extend(sent_back(1));
    }
    found
}

/// One correction, said to the person who made it.
pub fn correction_line(c: &Correction) -> String {
    match c {
        Correction::Redirect { turn } => {
            format!("turn {turn}: you sent a new prompt before the agent finished")
        }
        Correction::Interrupted { turn, tool } => format!("turn {turn}: you interrupted {tool}"),
        Correction::Denied { turn, tool } => format!("turn {turn}: {tool} was denied"),
        Correction::Declined { turn, tool } => format!("turn {turn}: you declined {tool}"),
        Correction::SentBack { turn, reason } => match reason {
            Some(why) => format!(
                "after turn {turn}: you sent the work back: {}",
                first_line(why, 100)
            ),
            None => format!("after turn {turn}: you sent the work back"),
        },
    }
}

/// Something the user did to put a run right: what makes it worth teaching
/// from. `text` is their own words (a prompt, why they sent work back), or
/// the tool they stopped or declined.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Steer {
    pub kind: SteerKind,
    pub text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerKind {
    Typed,
    SentBack,
    Interrupted,
    Declined,
}

/// Characters of the user's words shown in a steer.
const STEER_LIMIT: usize = 200;

/// What the user did in a run to put it right, in order, by the rules of
/// `verdict`: up to its last publication, and every send-back.
pub fn steers(text: &str, published_ms: Option<u64>) -> Vec<Steer> {
    let whole = read(text);
    let judged = read_until(text, published_ms.unwrap_or(u64::MAX));
    let sent_back = |turn: usize| {
        whole
            .sent_back
            .iter()
            .filter(move |b| b.turn == turn)
            .map(|b| Steer {
                kind: SteerKind::SentBack,
                text: b.reason.as_deref().map(|r| first_line(r, STEER_LIMIT)),
            })
    };
    let mut found = Vec::new();
    for (i, turn) in whole.turns.iter().enumerate() {
        if let Some(turn) = judged.turns.get(i) {
            // The run's own prompt is the first. A new prompt before the
            // agent finished is one of these too, so it isn't said twice.
            if i > 0 && !turn.notification {
                found.push(Steer {
                    kind: SteerKind::Typed,
                    text: turn.prompt.as_deref().map(|p| first_line(p, STEER_LIMIT)),
                });
            }
            found.extend(turn.actions.iter().filter_map(|a| {
                let kind = match a.outcome {
                    Outcome::Interrupted => SteerKind::Interrupted,
                    Outcome::Declined => SteerKind::Declined,
                    Outcome::Denied | Outcome::Ok | Outcome::Failed(_) | Outcome::NoResult => {
                        return None;
                    }
                };
                Some(Steer {
                    kind,
                    text: Some(a.tool.clone()),
                })
            }));
        }
        found.extend(sent_back(turn.number));
    }
    if whole.turns.is_empty() {
        found.extend(sent_back(1));
    }
    found
}

/// Why a finished run isn't clean (the spec: it met "done when", which the
/// user judged by approving it, and they approved every checkpoint without
/// correcting it). A denial by Claude Code's classifier or a rule isn't
/// the user's, so it doesn't count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unclean {
    /// Nothing was published.
    NotPublished,
    /// The user stopped it.
    Stopped,
    SentBack,
    /// The user typed a prompt after the run's own (a correction or a
    /// question: either way, nobody answers one in an unattended run).
    Typed,
    Interrupted,
    Declined,
    Redirect,
    /// In a run nobody was watching, something it tried was refused (by
    /// the guard, for want of an answer, or by auto mode): a step skipped.
    Refused,
}

/// Whether a finished run was clean, from its trace (`text`, every segment
/// of its terminal) and its record: `None` when there's no evidence to judge
/// by (no trace of its own prompt) or the evidence is incomplete (a line
/// that couldn't be read might have been a correction); else an empty list for clean, or each
/// reason it isn't. Corrections count up to its last publication
/// (`published_ms`; stopping it or typing in it after that is closing up),
/// except send-backs, which count wherever they are.
pub fn verdict(
    text: &str,
    published_ms: Option<u64>,
    stopped_ms: Option<u64>,
    unattended: bool,
) -> Option<Vec<Unclean>> {
    let until = published_ms.unwrap_or(u64::MAX);
    let whole = read(text);
    if whole.skipped > 0 {
        return None;
    }
    let judged = read_until(text, until);
    judged.turns.first().and_then(|t| t.prompt.as_ref())?;
    let mut why = unclean(
        &judged,
        published_ms.is_some(),
        stopped_ms.is_some_and(|s| s < until),
    );
    if !why.contains(&Unclean::SentBack) && !whole.sent_back.is_empty() {
        why.push(Unclean::SentBack);
    }
    // Refusals are judged up to the publication like any correction; the
    // guard's are timestamped when they happen, well before it. Auto mode's
    // denials count only where nobody saw them as they happened.
    let denied = judged
        .turns
        .iter()
        .flat_map(|t| &t.actions)
        .any(|a| a.outcome == Outcome::Denied);
    if !judged.refused.is_empty() || (unattended && denied) {
        why.push(Unclean::Refused);
    }
    why.sort_by_key(|u| *u as u8);
    Some(why)
}

/// Whether a run was clean, from its trace and what its record says: an
/// empty list is clean, each entry a reason it isn't (in a fixed order).
pub fn unclean(session: &Session, published: bool, stopped: bool) -> Vec<Unclean> {
    let mut why = Vec::new();
    if !published {
        why.push(Unclean::NotPublished);
    }
    if stopped {
        why.push(Unclean::Stopped);
    }
    let corrections = corrections(session);
    let has = |f: fn(&Correction) -> bool| corrections.iter().any(f);
    if has(|c| matches!(c, Correction::SentBack { .. })) {
        why.push(Unclean::SentBack);
    }
    // The run's own prompt is the first; any other is the user's, unless
    // Claude Code sent it with a background task's result.
    if session.turns.iter().skip(1).any(|t| !t.notification) {
        why.push(Unclean::Typed);
    }
    if has(|c| matches!(c, Correction::Interrupted { .. })) {
        why.push(Unclean::Interrupted);
    }
    if has(|c| matches!(c, Correction::Declined { .. })) {
        why.push(Unclean::Declined);
    }
    if has(|c| matches!(c, Correction::Redirect { .. })) {
        why.push(Unclean::Redirect);
    }
    why
}

/// A one-line description of a tool call's input, with paths shown relative
/// to the session's working directory.
pub fn describe_input(tool: &str, input: &Value, cwd: Option<&str>) -> String {
    let field = |key: &str| input.get(key).and_then(Value::as_str);
    let relative = |path: &str| -> String {
        cwd.and_then(|cwd| path.strip_prefix(cwd))
            .map(|rest| rest.trim_start_matches('/').to_owned())
            .unwrap_or_else(|| path.to_owned())
    };
    let text = match tool {
        "Bash" => field("command").map(str::to_owned),
        "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            field("file_path").or(field("notebook_path")).map(relative)
        }
        "Grep" | "Glob" => field("pattern").map(str::to_owned),
        "WebFetch" => field("url").map(str::to_owned),
        "Task" | "Agent" => field("description").map(str::to_owned),
        _ => None,
    };
    let text = text.unwrap_or_else(|| {
        if input.is_null() {
            String::new()
        } else {
            input.to_string()
        }
    });
    first_line(&text, 100)
}

/// The first line of `text`, cut to `limit` characters, with `…` when cut.
fn first_line(text: &str, limit: usize) -> String {
    let line = text.lines().next().unwrap_or("");
    let cut = line.chars().count() > limit || text.lines().nth(1).is_some();
    let mut out: String = line.chars().take(limit).collect();
    if cut {
        out.push('…');
    }
    out
}

/// Characters of each tool's output shown to the distiller: enough to see what
/// happened, while keeping long sessions within the prompt.
const TRANSCRIPT_OUTPUT_LIMIT: usize = 300;
/// Characters of each prompt and reply shown to the distiller.
const TRANSCRIPT_TEXT_LIMIT: usize = 1_500;
/// Characters of each shell command shown to the distiller: commands are
/// what a recipe is made of, so they're shown whole up to this, not cut to
/// a one-line summary (checkpoint E: a cut install command had to be
/// guessed at).
const TRANSCRIPT_COMMAND_LIMIT: usize = 1_200;

/// Turns `from..=to` written out for the distiller, numbered so it can cite
/// them. Tool calls are numbered `turn.call`.
pub fn transcript(session: &Session, from: usize, to: usize) -> String {
    use std::fmt::Write;
    let cwd = session.cwd.as_deref();
    let mut out = String::new();
    for (i, turn) in session.turns.iter().enumerate() {
        if turn.number < from || turn.number > to {
            continue;
        }
        let _ = writeln!(out, "## Turn {}", turn.number);
        if turn.notification {
            let _ = writeln!(
                out,
                "(Sent by Claude Code with a background task's result, not by the user.)"
            );
        } else if i > 0 && !session.turns[i - 1].finished {
            let _ = writeln!(
                out,
                "(Sent before the agent had finished the previous turn.)"
            );
        }
        let prompt = turn.prompt.as_deref().unwrap_or("(no prompt recorded)");
        let _ = writeln!(out, "User: {}", cap(prompt, TRANSCRIPT_TEXT_LIMIT));
        for (n, action) in turn.actions.iter().enumerate() {
            let input = match action.input.get("command").and_then(Value::as_str) {
                Some(command) if action.tool == "Bash" => {
                    cap(command.trim(), TRANSCRIPT_COMMAND_LIMIT).replace('\n', " ⏎ ")
                }
                _ => describe_input(&action.tool, &action.input, cwd),
            };
            let result = match &action.outcome {
                Outcome::Ok => "ok".to_owned(),
                Outcome::Failed(error) => {
                    format!("failed: {}", cap(error, TRANSCRIPT_OUTPUT_LIMIT))
                }
                Outcome::Interrupted => "interrupted by the user".to_owned(),
                Outcome::Denied => "permission denied".to_owned(),
                Outcome::Declined => "declined by the user at the permission prompt".to_owned(),
                Outcome::NoResult => {
                    "no result (blocked by a permission rule, or cut off)".to_owned()
                }
            };
            let _ = writeln!(
                out,
                "  [{}.{}] {}: {input} -> {result}",
                turn.number,
                n + 1,
                action.tool
            );
            let shown = match &action.outcome {
                Outcome::Ok => change(action).or_else(|| action.output.clone()),
                _ => None,
            };
            if let Some(shown) = shown {
                let shown = cap(shown.trim(), TRANSCRIPT_OUTPUT_LIMIT);
                if !shown.is_empty() {
                    let _ = writeln!(out, "      | {}", shown.replace('\n', "\n      | "));
                }
            }
        }
        if let Some(reply) = &turn.reply {
            let _ = writeln!(out, "Agent: {}", cap(reply, TRANSCRIPT_TEXT_LIMIT));
        }
        out.push('\n');
    }
    out
}

/// For tools that change files, the change itself, which says more than the
/// tool's response (Edit's echoes the whole original file).
fn change(action: &Action) -> Option<String> {
    let input = |key: &str| action.input.get(key).and_then(Value::as_str);
    match action.tool.as_str() {
        // Imported from Codex: the change is a diff already.
        "Edit" | "Write" if input("diff").is_some() => input("diff").map(str::to_owned),
        "Edit" => {
            let old = input("old_string")?;
            let new = input("new_string")?;
            let lines = |sign: char, text: &str| -> String {
                text.lines()
                    .map(|l| format!("{sign} {l}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Some(format!("{}\n{}", lines('-', old), lines('+', new)))
        }
        "Write" => input("content").map(str::to_owned),
        _ => None,
    }
}

fn cap(text: &str, limit: usize) -> String {
    let total = text.chars().count();
    if total <= limit {
        return text.to_owned();
    }
    let kept: String = text.chars().take(limit).collect();
    format!("{kept}… ({} more characters)", total - limit)
}

/// Human-readable view of a session, for `tasklings trace show`.
pub fn render(session: &Session) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let cwd = session.cwd.as_deref();
    let calls: usize = session.turns.iter().map(|t| t.actions.len()).sum();
    // `writeln!` into a `String` can't fail.
    let _ = writeln!(
        out,
        "Session {}",
        session.id.as_deref().unwrap_or("(unknown)")
    );
    let mut facts = Vec::new();
    if let Some(ms) = session.started_ms {
        facts.push(format!("Started {}", utc_minute(ms)));
    }
    if let Some(cwd) = cwd {
        facts.push(cwd.to_owned());
    }
    facts.push(plural(session.turns.len(), "turn"));
    facts.push(plural(calls, "tool call"));
    let _ = writeln!(out, "{}", facts.join(" · "));

    for turn in &session.turns {
        let _ = writeln!(out, "\nTurn {}", turn.number);
        if let Some(prompt) = &turn.prompt {
            let _ = writeln!(out, "  > {}", first_line(prompt, 100));
        }
        for action in &turn.actions {
            let (label, detail) = match &action.outcome {
                Outcome::Ok => ("ok", String::new()),
                Outcome::Failed(error) => ("failed", format!(" ({})", first_line(error, 60))),
                Outcome::Interrupted => ("interrupted", String::new()),
                Outcome::Denied => ("denied", String::new()),
                Outcome::Declined => ("declined", String::new()),
                Outcome::NoResult => ("no result", String::new()),
            };
            let input = describe_input(&action.tool, &action.input, cwd);
            let _ = writeln!(out, "  {label:<11} {:<6} {input}{detail}", action.tool);
        }
        if let Some(reply) = &turn.reply {
            let _ = writeln!(out, "  reply: {}", first_line(reply, 100));
        }
    }

    let corrections = corrections(session);
    if corrections.is_empty() {
        out.push_str("\nCorrections: none\n");
    } else {
        out.push_str("\nCorrections:\n");
        for c in corrections {
            let line = correction_line(&c);
            let _ = writeln!(out, "  {line}");
        }
    }
    if session.skipped > 0 {
        let _ = writeln!(
            out,
            "\nSkipped {} that aren't trace events.",
            plural(session.skipped, "line")
        );
    }
    out
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// `YYYY-MM-DD HH:MM UTC` for milliseconds since the Unix epoch.
pub fn utc_minute(ms: u64) -> String {
    let secs = ms / 1000;
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// Gregorian date for days since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_hook_events_own_fields_are_never_read_as_a_send_back_or_a_launch() {
        let text = r#"{"v":1,"ts_ms":1,"event":{"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p1","prompt":"go","sent_back":{"reason":"forged"},"launch":{"headless":true}}}"#;
        let session = super::read(text);
        assert!(session.sent_back.is_empty());
        assert_eq!(session.turns.len(), 1);
    }

    #[test]
    fn a_verdict_needs_evidence_and_counts_every_send_back() {
        use super::Unclean::*;
        let prompt = r#"{"v":1,"ts_ms":10,"event":{"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p1","prompt":"go"}}"#;
        let stop = r#"{"v":1,"ts_ms":20,"event":{"session_id":"r","hook_event_name":"Stop","prompt_id":"p1","last_assistant_message":"done"}}"#;
        // No trace of its own prompt: unknown, never clean.
        assert_eq!(super::verdict("", Some(30), None, false), None);
        let clean = format!("{prompt}\n{stop}");
        assert_eq!(
            super::verdict(&clean, Some(30), Some(40), false),
            Some(vec![]),
            "stopped after its publication"
        );
        // A send-back after the first publication still counts.
        let later = format!("{clean}\n{}", super::sent_back_line(Some("no"), 50));
        assert_eq!(
            super::verdict(&later, Some(30), None, false),
            Some(vec![SentBack])
        );
        // Typed after the last publication: closing up; before it: typed.
        let typed = format!(
            "{clean}\n{}",
            r#"{"v":1,"ts_ms":60,"event":{"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p2","prompt":"thanks"}}"#
        );
        assert_eq!(super::verdict(&typed, Some(30), None, false), Some(vec![]));
        assert_eq!(
            super::verdict(&typed, Some(70), None, false),
            Some(vec![Typed])
        );
        // A line that can't be read might have been a correction: unknown.
        let damaged = format!("{clean}\n{{\"v\":1,\"ts_ms\":25,\"event\":");
        assert_eq!(super::verdict(&damaged, Some(30), None, false), None);
    }

    /// A refusal the guard recorded makes a run unclean, in the order a
    /// real run writes it: refused, then checkpoint, publication, and only
    /// then `Stop` (the checkpoint tool returns after the user decides).
    #[test]
    fn a_refusal_the_guard_recorded_makes_a_run_unclean() {
        use super::Unclean::*;
        let ev = |ts: u64, body: &str| {
            format!(
                r#"{{"v":1,"ts_ms":{ts},"event":{{"session_id":"r","prompt_id":"p1",{body}}}}}"#
            )
        };
        let prompt = ev(10, r#""hook_event_name":"UserPromptSubmit","prompt":"go""#);
        let call = ev(
            12,
            r#""hook_event_name":"PreToolUse","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"npm publish"}"#,
        );
        let refused = super::refused_line(
            "Bash: npm publish",
            "npm publish needs you first; nobody can answer",
            12,
        );
        let checkpoint = ev(
            14,
            r#""hook_event_name":"PreToolUse","tool_name":"mcp__tasklings__checkpoint","tool_use_id":"t2","tool_input":{"summary":"done"}"#,
        );
        let returned = ev(
            40,
            r#""hook_event_name":"PostToolUse","tool_name":"mcp__tasklings__checkpoint","tool_use_id":"t2","tool_input":{},"tool_response":"published""#,
        );
        let stop = ev(
            41,
            r#""hook_event_name":"Stop","last_assistant_message":"skipped publishing to npm""#,
        );
        let text = [
            prompt.as_str(),
            &call,
            &refused,
            &checkpoint,
            &returned,
            &stop,
        ]
        .join("\n");
        // Published at 30, between the checkpoint call and its return.
        assert_eq!(
            super::verdict(&text, Some(30), None, true),
            Some(vec![Refused])
        );
        let session = super::read(&text);
        assert_eq!(session.refused.len(), 1);
        assert_eq!(session.refused[0].what, "Bash: npm publish");
        // Without the guard's line, the same calls are clean.
        let without = [prompt.as_str(), &call, &checkpoint, &returned, &stop].join("\n");
        assert_eq!(super::verdict(&without, Some(30), None, true), Some(vec![]));
    }

    #[test]
    fn a_send_back_line_is_redacted_and_reads_back_as_a_correction() {
        let line =
            super::sent_back_line(Some("use sk-ant-api03-SECRETSECRETSECRETSECRET instead"), 5);
        assert!(!line.contains("SECRETSECRET"), "{line}");
        let session = super::read(&line);
        assert_eq!(session.sent_back.len(), 1);
        assert!(matches!(
            super::corrections(&session)[0],
            super::Correction::SentBack { .. }
        ));
    }

    #[test]
    fn a_run_is_clean_only_when_published_and_uncorrected() {
        use super::Unclean::*;
        let one_turn = super::read(concat!(
            r#"{"v":1,"ts_ms":1,"event":{"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p1","prompt":"go"}}"#,
            "\n",
            r#"{"v":1,"ts_ms":2,"event":{"session_id":"r","hook_event_name":"Stop","prompt_id":"p1","last_assistant_message":"done"}}"#,
        ));
        assert_eq!(super::unclean(&one_turn, true, false), []);
        assert_eq!(
            super::unclean(&one_turn, false, true),
            [NotPublished, Stopped]
        );
        let typed = super::read(concat!(
            r#"{"v":1,"ts_ms":1,"event":{"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p1","prompt":"go"}}"#,
            "\n",
            r#"{"v":1,"ts_ms":2,"event":{"session_id":"r","hook_event_name":"Stop","prompt_id":"p1","last_assistant_message":"done"}}"#,
            "\n",
            r#"{"v":1,"ts_ms":3,"event":{"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p2","prompt":"why?"}}"#,
            "\n",
            r#"{"v":1,"ts_ms":4,"sent_back":{"reason":"no"}}"#,
        ));
        assert_eq!(super::unclean(&typed, true, false), [SentBack, Typed]);
    }

    /// Teach is offered with the user's own words, by the rules a run is
    /// judged clean by: not what Claude Code delivered, nor what they typed
    /// once it had published, but every send-back.
    #[test]
    fn steers_quote_the_user_by_the_rules_of_the_verdict() {
        use super::SteerKind::*;
        use super::Unclean;
        let line = |ts: u64, prompt: &str, text: &str| {
            serde_json::json!({ "v": 1, "ts_ms": ts, "event": { "session_id": "r", "hook_event_name": "UserPromptSubmit", "prompt_id": prompt, "prompt": text } })
                .to_string()
        };
        let text = [
            line(1, "p1", "the recipe"),
            line(2, "p2", "<task-notification><task-id>b1</task-id>"),
            line(3, "p3", "use the driest hour\nnot the warmest"),
            super::sent_back_line(Some("add a test"), 4),
            line(6, "p4", "thanks"),
            super::sent_back_line(None, 7),
        ]
        .join("\n");
        let said = |published| -> Vec<_> {
            super::steers(&text, published)
                .into_iter()
                .map(|s| (s.kind, s.text))
                .collect()
        };
        let typed = |t: &str| (Typed, Some(t.to_owned()));
        let until_published = [
            typed("use the driest hour…"),
            (SentBack, Some("add a test".to_owned())),
            (SentBack, None),
        ];
        assert_eq!(said(Some(5)), until_published);
        assert_eq!(said(None)[2], typed("thanks"));
        assert_eq!(
            super::verdict(&text, Some(5), None, false),
            Some(vec![Unclean::SentBack, Unclean::Typed, Unclean::Redirect])
        );
        assert_eq!(super::steers(&line(1, "p1", "the recipe"), None), []);
    }

    /// Claude Code hands the agent a background task's result as a prompt
    /// (fixtures/claude-2.1.348/hooks): not typed by the user, and not a
    /// redirect even when it arrives mid-turn.
    #[test]
    fn a_background_tasks_result_is_not_the_user_stepping_in() {
        use super::Unclean::*;
        let recorded: serde_json::Value = serde_json::from_str(include_str!(
            "../../../fixtures/claude-2.1.348/hooks/UserPromptSubmit-task-notification.json"
        ))
        .unwrap();
        let line = |ts: u64, event: serde_json::Value| {
            serde_json::json!({ "v": 1, "ts_ms": ts, "event": event }).to_string()
        };
        let prompt = line(
            1,
            serde_json::json!({"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p1","prompt":"go"}),
        );
        let stop = line(
            2,
            serde_json::json!({"session_id":"r","hook_event_name":"Stop","prompt_id":"p1","last_assistant_message":"waiting"}),
        );
        let notice = line(3, recorded.clone());
        // After a finished turn, and cutting into an unfinished one.
        for text in [
            format!("{prompt}\n{stop}\n{notice}"),
            format!("{prompt}\n{notice}"),
        ] {
            let session = super::read(&text);
            assert_eq!(session.turns.len(), 2);
            assert!(session.turns[1].notification);
            assert_eq!(super::unclean(&session, true, false), []);
        }
        // Typed by the user after it still counts.
        let typed = line(
            4,
            serde_json::json!({"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p3","prompt":"why?"}),
        );
        let session = super::read(&format!("{prompt}\n{stop}\n{notice}\n{typed}"));
        assert_eq!(super::unclean(&session, true, false), [Typed, Redirect]);
        // The mode Claude Code reported first.
        assert_eq!(super::read(&notice).mode.as_deref(), Some("auto"));
    }

    /// A subagent's report came in the middle of the user's turn, with its
    /// prompt ID: it replaced the user's prompt, which then titled the
    /// session and was what the hatch read as asked.
    #[test]
    fn a_subagents_report_is_not_the_users_prompt() {
        let mut report: serde_json::Value = serde_json::from_str(include_str!(
            "../../../fixtures/claude-2.1.351/hooks/UserPromptSubmit-agent-message.json"
        ))
        .unwrap();
        let line = |ts: u64, event: serde_json::Value| {
            serde_json::json!({ "v": 1, "ts_ms": ts, "event": event }).to_string()
        };
        let prompt = line(
            1,
            serde_json::json!({"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p1","prompt":"Gather this week's news"}),
        );
        let stop = line(
            3,
            serde_json::json!({"session_id":"r","hook_event_name":"Stop","prompt_id":"p1","last_assistant_message":"Done"}),
        );
        let alone = line(2, report.clone());
        report["prompt_id"] = "p1".into();
        let inside = line(2, report);
        let session = super::read(&format!("{prompt}\n{inside}\n{stop}"));
        assert_eq!(session.turns.len(), 1);
        assert_eq!(
            session.turns[0].prompt.as_deref(),
            Some("Gather this week's news")
        );
        assert!(!session.turns[0].notification);
        assert_eq!(
            super::title(&session).as_deref(),
            Some("Gather this week's news")
        );
        // In a turn of its own, it's delivered, not typed.
        let session = super::read(&format!("{prompt}\n{stop}\n{alone}"));
        assert!(session.turns[1].notification);
        assert_eq!(super::unclean(&session, true, false), []);
    }

    /// Work started in the background: its turn ends before its result comes
    /// back as a prompt (fixtures/claude-2.1.351/hooks), and until then the
    /// agent isn't through.
    #[test]
    fn background_work_is_pending_until_its_result_is_delivered() {
        let fixture = |name: &str| -> serde_json::Value {
            let path = format!(
                "{}/../../fixtures/claude-2.1.351/hooks/{name}.json",
                env!("CARGO_MANIFEST_DIR")
            );
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        let mut ts = 0;
        let mut line = |mut event: serde_json::Value, prompt_id: &str| {
            ts += 1;
            event["session_id"] = "r".into();
            event["prompt_id"] = prompt_id.into();
            serde_json::json!({ "v": 1, "ts_ms": ts, "event": event }).to_string() + "\n"
        };
        let mut text = line(
            serde_json::json!({"hook_event_name":"UserPromptSubmit","prompt":"Start both, don't wait"}),
            "p1",
        );
        text += &line(fixture("PostToolUse-Bash-background"), "p1");
        text += &line(fixture("PostToolUse-Agent-async"), "p1");
        // A subagent's own call, under the same prompt: not the session's.
        text += &line(fixture("PreToolUse-SubagentHandback"), "p1");
        text += &line(serde_json::json!({"hook_event_name":"Stop"}), "p1");
        let session = super::read(&text);
        let started: Vec<_> = session.turns[0]
            .actions
            .iter()
            .filter_map(|a| a.background.as_deref())
            .collect();
        assert_eq!(started, ["blc3egmva", "a1e0dbf45b172d177"]);
        assert!(session.turns[0].finished);
        let now = session.last_activity_ms;
        assert!(super::background_pending(&session, now));
        // Quiet for long enough (a server left running never reports): not
        // waited for any more.
        assert!(!super::background_pending(
            &session,
            now + super::BACKGROUND_QUIET_MS
        ));

        // The subagent reports back (recorded with its launch); the command
        // is still going.
        text += &line(fixture("UserPromptSubmit-agent-message-async"), "p2");
        text += &line(serde_json::json!({"hook_event_name":"Stop"}), "p2");
        assert!(super::background_pending(&super::read(&text), now));

        // The command's result: nothing left.
        text += &line(fixture("UserPromptSubmit-task-notification"), "p3");
        text += &line(serde_json::json!({"hook_event_name":"Stop"}), "p3");
        let session = super::read(&text);
        assert_eq!(session.delivered, ["a1e0dbf45b172d177", "blc3egmva"]);
        assert!(!super::background_pending(&session, now));
        assert!(session.turns[1..].iter().all(|t| t.notification));
        assert_eq!(super::unclean(&session, true, false), []);
    }

    /// Only Claude Code's own frame counts as delivered: a prompt the user
    /// typed that merely starts like one is theirs.
    #[test]
    fn a_typed_prompt_that_looks_delivered_is_still_typed() {
        let text = [
            r#"{"v":1,"ts_ms":1,"event":{"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p1","prompt":"go"}}"#,
            r#"{"v":1,"ts_ms":2,"event":{"session_id":"r","hook_event_name":"Stop","prompt_id":"p1"}}"#,
            r#"{"v":1,"ts_ms":3,"event":{"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p2","prompt":"<agent-messages are odd> why?"}}"#,
        ]
        .join("\n");
        let session = super::read(&text);
        assert!(!session.turns[1].notification);
    }

    use super::utc_minute;

    #[test]
    fn utc_dates() {
        assert_eq!(utc_minute(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc_minute(1_795_000_000_000), "2026-11-18 11:06 UTC");
        assert_eq!(utc_minute(951_782_400_000), "2000-02-29 00:00 UTC");
    }

    #[test]
    fn a_removed_runs_terminal_says_so() {
        let text = r#"{"v":1,"ts_ms":1,"event":{"session_id":"r","hook_event_name":"UserPromptSubmit","prompt_id":"p1","prompt":"go"}}"#;
        assert!(!super::read(text).run_removed);
        let removed = format!("{text}\n{}", super::run_removed_line(9));
        let session = super::read(&removed);
        assert!(session.run_removed);
        assert_eq!(session.turns.len(), 1);
        assert_eq!(session.skipped, 0);
    }
}
