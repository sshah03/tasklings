//! Codex's app-server (`codex app-server`, JSON-RPC over stdio), for
//! sessions Tasklings didn't host: the one place its messages are made and
//! decoded (AGENTS.md rule 10, pinned by `fixtures/codex-0.166.0/app-server/`).
//! Not Codex's rollout files: their format moves between versions, and
//! their user messages mix injected context with real prompts, while the
//! app-server gives one item per thing that happened, grouped into turns.
//!
//! A thread's turns become trace lines, the hook events Tasklings would have
//! recorded, so turns, the sidebar and the distiller read it like any trace
//! (as `transcript` does for Claude Code). Every line goes through
//! `trace::line` as it's made (redacted, capped). What the history can't
//! say: whether the user was asked before a command ran. A command they
//! declined isn't kept at all (its turn just reads `interrupted`), and a
//! `declined` status needn't be theirs, so nothing is read as declined.

use std::fmt;

use serde_json::{Value, json};

use crate::command::{self, Word};
use crate::trace::{self, TRACE_FORMAT};

/// The longest `cwd` taken from a thread.
const CWD_MAX: usize = 4096;
/// Turns asked for per page: few enough that a page of big diffs stays
/// under the runner's message cap.
const TURNS_PER_PAGE: u32 = 20;
/// The longest page cursor sent back: it's echoed in the next request.
const CURSOR_MAX: usize = 1024;

/// Item types that are known and left out: the model's thinking and plans,
/// what it looked at, sub-agents, and Codex's own bookkeeping.
const IGNORED: &[&str] = &[
    "reasoning",
    "plan",
    "webSearch",
    "imageView",
    "imageGeneration",
    "sleep",
    "hookPrompt",
    "functionCallOutput",
    "dynamicToolCall",
    "collabAgentToolCall",
    "subAgentActivity",
    "enteredReviewMode",
    "exitedReviewMode",
    "contextCompaction",
];

/// What went wrong talking to the app-server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// It answered with an error. Only the code is kept: its message can
    /// carry paths or session content, and it goes to the log and the page.
    Refused { code: i64 },
    /// A reply that isn't the shape this version reads.
    Shape(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Refused { code } => write!(f, "codex app-server refused it (error {code})"),
            Error::Shape(what) => write!(f, "codex app-server sent {what}"),
        }
    }
}

impl std::error::Error for Error {}

/// The line asking request `id`.
pub fn request(id: u64, method: &str, params: &Value) -> String {
    json!({ "id": id, "method": method, "params": params }).to_string()
}

/// The line telling it something, with no reply.
pub fn notification(method: &str) -> String {
    json!({ "method": method }).to_string()
}

/// `initialize`'s params.
pub fn initialize_params(version: &str) -> Value {
    json!({ "clientInfo": { "name": "tasklings", "version": version } })
}

/// `thread/list`'s params: the user's own (interactive) threads, newest
/// first, from Codex's database only (without `useStateDbOnly` it repairs
/// the database from the rollout files, a write).
pub fn list_params(limit: usize) -> Value {
    json!({ "useStateDbOnly": true, "limit": limit, "sortKey": "updated_at" })
}

/// `thread/turns/list`'s params: every item of each turn, oldest first.
pub fn turns_params(thread: &str, cursor: Option<&str>) -> Value {
    json!({ "threadId": thread, "itemsView": "full", "sortDirection": "asc", "limit": TURNS_PER_PAGE, "cursor": cursor })
}

/// If `line` is the reply to request `id`: its result, or its error.
/// Notifications and other replies are `None`.
pub fn reply_to(line: &str, id: u64) -> Option<Result<Value, Error>> {
    let message: Value = serde_json::from_str(line).ok()?;
    if message["id"] != id {
        return None;
    }
    Some(match message.get("error") {
        Some(error) => Err(Error::Refused {
            code: error["code"].as_i64().unwrap_or(0),
        }),
        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
    })
}

/// The Codex version, from `initialize`'s `userAgent`
/// (`<client>/<version> (…)`), bounded to plain characters.
pub fn version(initialized: &Value) -> String {
    let agent = initialized["userAgent"].as_str().unwrap_or_default();
    let version = agent
        .split_whitespace()
        .next()
        .and_then(|first| first.split_once('/'))
        .map_or("", |(_, v)| v);
    if version.len() <= 32
        && !version.is_empty()
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c))
    {
        version.to_owned()
    } else {
        "unknown".to_owned()
    }
}

/// One of the user's Codex threads, as listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    pub cwd: String,
    pub updated_ms: u64,
}

/// `thread/list`'s result. Its `preview` (the first prompt) and `name` are
/// never read. A row without a plain ID or a usable folder is left out.
pub fn threads(listed: &Value) -> Result<Vec<Thread>, Error> {
    let rows = listed["data"]
        .as_array()
        .ok_or(Error::Shape("a thread list without its list"))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = row["id"].as_str().filter(|i| trace::is_plain_id(i))?;
            let cwd = row["cwd"]
                .as_str()
                .filter(|c| c.starts_with('/') && c.len() <= CWD_MAX)?;
            Some(Thread {
                id: id.to_owned(),
                cwd: cwd.to_owned(),
                updated_ms: row["updatedAt"].as_u64().unwrap_or(0) * 1000,
            })
        })
        .collect())
}

/// What a conversion found, besides its lines.
#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    /// Turns or items that couldn't be used: no prompt, malformed IDs, a
    /// type this version doesn't know.
    pub skipped: usize,
    /// Trace lines made, the `import` line included.
    pub lines: usize,
}

/// Converts a thread's turns a page at a time: `page` each
/// `thread/turns/list` result, then `finish`.
pub struct Converter {
    session: String,
    cwd: String,
    version: String,
    summary: Summary,
    first_ts: Option<u64>,
    /// The latest time used: times never go backwards (the trace is read in
    /// time order, and a turn's or item's time can be missing).
    last_ts: u64,
}

/// A tool call made from an item, waiting for its outcome.
struct Call {
    id: String,
    tool: String,
    input: Value,
}

impl Converter {
    pub fn new(session: &str, cwd: &str, version: &str) -> Self {
        Self {
            session: session.to_owned(),
            cwd: cwd.to_owned(),
            version: version.to_owned(),
            summary: Summary::default(),
            first_ts: None,
            last_ts: 0,
        }
    }

    /// One page of turns; the cursor of the next, if any.
    pub fn page(
        &mut self,
        result: &Value,
        sink: &mut impl FnMut(String),
    ) -> Result<Option<String>, Error> {
        let turns = result["data"]
            .as_array()
            .ok_or(Error::Shape("a page of turns without its turns"))?;
        for turn in turns {
            self.turn(turn, sink);
        }
        match result["nextCursor"].as_str() {
            Some(cursor) if cursor.len() > CURSOR_MAX => {
                Err(Error::Shape("an overlong page cursor"))
            }
            cursor => Ok(cursor.map(str::to_owned)),
        }
    }

    /// The `import` line (with what was skipped).
    pub fn finish(mut self, sink: &mut impl FnMut(String)) -> Summary {
        if let Some(ts) = self.first_ts {
            self.summary.lines += 1;
            sink(json!({ "v": TRACE_FORMAT, "ts_ms": ts, "import": { "from": "codex", "version": self.version, "skipped": self.summary.skipped } }).to_string());
        }
        self.summary
    }

    /// `ms` if given and not before the last time used; else the last time.
    fn at(&mut self, ms: Option<u64>) -> u64 {
        self.last_ts = self.last_ts.max(ms.unwrap_or(0));
        self.last_ts
    }

    fn turn(&mut self, turn: &Value, sink: &mut impl FnMut(String)) {
        let Some(items) = turn["items"].as_array() else {
            self.summary.skipped += 1;
            return;
        };
        // Seconds; items carry milliseconds.
        self.at(turn["startedAt"].as_u64().map(|s| s * 1000));
        let mut prompt: Option<String> = None;
        // The reply: the final answer, else a partial one, else (in a
        // finished turn) the last message with no phase. Commentary never is.
        let mut answer: Option<(u64, String)> = None;
        let mut partial: Option<(u64, String)> = None;
        let mut unphased: Option<(u64, String)> = None;
        // A tool call still running when the turn ended (the last item).
        let mut running: Option<Call> = None;
        for item in items {
            let ts = self.at(item["startedAtMs"].as_u64());
            let done_ts = self.at(item["completedAtMs"].as_u64());
            let kind = item["type"].as_str().unwrap_or_default();
            if IGNORED.contains(&kind) {
                continue;
            }
            if kind == "userMessage" {
                let Some(id) = item["id"].as_str().filter(|i| trace::is_plain_id(i)) else {
                    self.summary.skipped += 1;
                    prompt = None;
                    continue;
                };
                // A second message in one turn is the user steering it
                // before the agent finished: a new prompt, and the earlier
                // one gets no `Stop` (that's what a redirect is).
                let parts = item["content"].as_array().map_or(&[][..], Vec::as_slice);
                let text: Vec<&str> = parts
                    .iter()
                    .filter(|p| p["type"] == "text")
                    .filter_map(|p| p["text"].as_str())
                    .collect();
                let typed = if text.is_empty() && !parts.is_empty() {
                    "[an image or file]".to_owned()
                } else {
                    text.join("\n")
                };
                prompt = Some(id.to_owned());
                (answer, partial, unphased, running) = (None, None, None, None);
                self.emit(sink, ts, json!({ "hook_event_name": "UserPromptSubmit", "session_id": self.session, "prompt_id": id, "prompt": typed, "cwd": self.cwd }));
                continue;
            }
            let Some(prompt_id) = prompt.clone() else {
                // Before any prompt: nothing to hang it on.
                self.summary.skipped += 1;
                continue;
            };
            match kind {
                "agentMessage" => {
                    let text = item["text"].as_str().unwrap_or_default();
                    if text.trim().is_empty() {
                        continue;
                    }
                    let said = Some((done_ts, text.to_owned()));
                    match item["phase"].as_str() {
                        Some("final_answer") => answer = said,
                        Some("partial_answer") => partial = said,
                        None => unphased = said,
                        Some(_) => {}
                    }
                }
                "commandExecution" => {
                    // The user's own `!` command isn't the agent's; input
                    // to a command already running isn't a new command.
                    if matches!(
                        item["source"].as_str(),
                        Some("userShell" | "unifiedExecInteraction")
                    ) {
                        continue;
                    }
                    let (Some(id), Some(line)) = (
                        item["id"].as_str().filter(|i| trace::is_plain_id(i)),
                        item["command"].as_str(),
                    ) else {
                        self.summary.skipped += 1;
                        continue;
                    };
                    let call = Call {
                        id: id.to_owned(),
                        tool: "Bash".to_owned(),
                        input: json!({ "command": unwrapped(line) }),
                    };
                    self.call(sink, &prompt_id, ts, &call);
                    let failed = item["status"] == "failed"
                        || item["exitCode"].as_i64().is_some_and(|code| code != 0);
                    let output = item["aggregatedOutput"].as_str().unwrap_or_default();
                    running = self.settle(
                        sink,
                        &prompt_id,
                        done_ts,
                        call,
                        &item["status"],
                        (failed, output),
                    );
                }
                "fileChange" => {
                    let Some(id) = item["id"].as_str().filter(|i| trace::is_plain_id(i)) else {
                        self.summary.skipped += 1;
                        continue;
                    };
                    for (n, change) in item["changes"].as_array().into_iter().flatten().enumerate()
                    {
                        let Some(path) = change["path"].as_str() else {
                            self.summary.skipped += 1;
                            continue;
                        };
                        // Adding writes a file; anything else (an update, a
                        // move, a delete) edits one. Never an invented command.
                        let tool = if change["kind"]["type"] == "add" {
                            "Write"
                        } else {
                            "Edit"
                        };
                        let mut input = json!({ "file_path": path, "diff": change["diff"] });
                        if let Some(to) = change["kind"]["move_path"].as_str() {
                            input["move_to"] = json!(to);
                        }
                        let call = Call {
                            id: format!("{id}-{n}"),
                            tool: tool.to_owned(),
                            input,
                        };
                        self.call(sink, &prompt_id, ts, &call);
                        let failed = item["status"] == "failed";
                        running = self.settle(
                            sink,
                            &prompt_id,
                            done_ts,
                            call,
                            &item["status"],
                            (failed, ""),
                        );
                    }
                }
                "mcpToolCall" => {
                    let (Some(id), Some(server), Some(tool)) = (
                        item["id"].as_str().filter(|i| trace::is_plain_id(i)),
                        item["server"].as_str().filter(|s| trace::is_plain_id(s)),
                        item["tool"].as_str().filter(|t| trace::is_plain_id(t)),
                    ) else {
                        self.summary.skipped += 1;
                        continue;
                    };
                    let call = Call {
                        id: id.to_owned(),
                        tool: format!("mcp__{server}__{tool}"),
                        input: item["arguments"].clone(),
                    };
                    self.call(sink, &prompt_id, ts, &call);
                    let failed = item["status"] == "failed";
                    let said = if failed {
                        item["error"]["message"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned()
                    } else {
                        result_text(&item["result"])
                    };
                    running = self.settle(
                        sink,
                        &prompt_id,
                        done_ts,
                        call,
                        &item["status"],
                        (failed, &said),
                    );
                }
                _ => self.summary.skipped += 1,
            }
        }
        let Some(prompt_id) = prompt else {
            return;
        };
        let end = self.at(turn["completedAt"].as_u64().map(|s| s * 1000));
        match turn["status"].as_str() {
            // Stopped by the user: a call still running was interrupted, and
            // the turn didn't finish (so the next prompt redirects it).
            Some("interrupted") => {
                if let Some(call) = running {
                    let mut event = self.tool_event("PostToolUseFailure", &prompt_id, &call);
                    event["is_interrupt"] = json!(true);
                    event["error"] = json!("interrupted");
                    self.emit(sink, end, event);
                }
            }
            // The agent finished, with or without a reply (a failed turn,
            // say a usage limit, isn't the user's doing).
            Some("completed" | "failed") => {
                let reply = answer.or(partial).or(unphased);
                let ts = reply.as_ref().map_or(end, |(ts, _)| *ts);
                let mut event = json!({ "hook_event_name": "Stop", "session_id": self.session, "prompt_id": prompt_id });
                if let Some((_, text)) = reply {
                    event["last_assistant_message"] = json!(text);
                }
                self.emit(sink, ts, event);
            }
            // Still running, or a status this version doesn't know: not
            // finished.
            _ => {}
        }
    }

    fn call(&mut self, sink: &mut impl FnMut(String), prompt: &str, ts: u64, call: &Call) {
        let mut event = self.tool_event("PreToolUse", prompt, call);
        event["cwd"] = json!(self.cwd);
        self.emit(sink, ts, event);
    }

    /// A call's outcome from its item's status: a result when it completed
    /// or failed; still running (returned, for an interrupt); otherwise
    /// (`declined`, or a status this version doesn't know) no result, never
    /// success.
    fn settle(
        &mut self,
        sink: &mut impl FnMut(String),
        prompt: &str,
        ts: u64,
        call: Call,
        status: &Value,
        (failed, said): (bool, &str),
    ) -> Option<Call> {
        match status.as_str() {
            Some("completed" | "failed") => {
                // The text goes in a field that's redacted and capped
                // (`error`, `tool_response`), never in an identifying one.
                let event = if failed {
                    let mut e = self.tool_event("PostToolUseFailure", prompt, &call);
                    e["error"] = json!(said);
                    e
                } else {
                    let mut e = self.tool_event("PostToolUse", prompt, &call);
                    e["tool_response"] = json!(said);
                    e
                };
                self.emit(sink, ts, event);
                None
            }
            Some("inProgress") => Some(call),
            _ => None,
        }
    }

    fn tool_event(&self, name: &str, prompt: &str, call: &Call) -> Value {
        json!({ "hook_event_name": name, "session_id": self.session, "prompt_id": prompt, "tool_use_id": call.id, "tool_name": call.tool, "tool_input": call.input })
    }

    fn emit(&mut self, sink: &mut impl FnMut(String), ts: u64, event: Value) {
        self.first_ts = Some(self.first_ts.map_or(ts, |f| f.min(ts)));
        self.summary.lines += 1;
        sink(trace::line(event, ts, None));
    }
}

/// Codex runs each command through the user's shell: `/bin/zsh -lc '<cmd>'`.
/// When the whole line is exactly that, it's `<cmd>`, what the agent asked
/// for (else permissions learned from it would all be `zsh`); anything else
/// (`… && git push` after it, a redirect) is kept whole.
fn unwrapped(line: &str) -> String {
    let parsed = command::parse(line);
    if parsed.opaque.is_none()
        && let Some((first, nested)) = parsed.commands.split_first()
        && first.writes.is_empty()
        && let [Word::Lit(shell), Word::Lit(flag), Word::Lit(inner)] = first.words.as_slice()
        && ["sh", "bash", "zsh"].contains(&shell.rsplit('/').next().unwrap_or_default())
        && (flag == "-lc" || flag == "-c")
    {
        // The parser also finds the commands inside the wrapper: those must
        // be everything else on the line.
        // (Their words and writes: inside the wrapper they're nested.)
        let inside = command::parse(inner);
        let said = |c: &[command::Simple]| -> Vec<(Vec<Word>, Vec<Word>)> {
            c.iter()
                .map(|c| (c.words.clone(), c.writes.clone()))
                .collect()
        };
        if inside.opaque.is_none() && said(&inside.commands) == said(nested) {
            return inner.clone();
        }
    }
    line.to_owned()
}

/// An MCP result's text parts.
fn result_text(result: &Value) -> String {
    result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Converter, Error, Summary, reply_to, threads, unwrapped, version};
    use crate::trace;

    fn fixture(name: &str) -> String {
        let path = format!(
            "{}/../../fixtures/codex-0.166.0/app-server/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(path).unwrap()
    }

    fn convert(pages: &[Value]) -> (trace::Session, Summary) {
        let mut lines = Vec::new();
        let mut sink = |l: String| lines.push(l);
        let mut converter = Converter::new("t1", "/Users/me/project", "0.166.0");
        for page in pages {
            converter.page(page, &mut sink).unwrap();
        }
        let summary = converter.finish(&mut sink);
        (trace::read(&lines.join("\n")), summary)
    }

    #[test]
    fn a_recorded_thread_reads_as_its_turns() {
        let init = reply_to(fixture("initialize.json").trim(), 1)
            .unwrap()
            .unwrap();
        assert_eq!(version(&init), "0.166.0");
        assert!(reply_to(fixture("notification.json").trim(), 1).is_none());
        let listed = reply_to(fixture("thread-list.json").trim(), 2)
            .unwrap()
            .unwrap();
        let rows = threads(&listed).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].cwd, "/Users/me/project");
        assert!(rows[0].updated_ms > 1_700_000_000_000);
        let page = reply_to(fixture("turns-list.json").trim(), 3)
            .unwrap()
            .unwrap();
        let (session, summary) = convert(&[page]);
        assert_eq!(summary.skipped, 0);
        assert_eq!(session.turns.len(), 2);
        let first = &session.turns[0];
        assert!(
            first
                .prompt
                .as_deref()
                .unwrap()
                .starts_with("Run git status --short")
        );
        // The declined command isn't in the history; the one that ran is,
        // unwrapped from Codex's shell.
        assert_eq!(first.actions.len(), 1);
        assert_eq!(first.actions[0].input["command"], "git status --short");
        assert_eq!(
            first.reply, None,
            "an interrupted turn's commentary isn't a reply"
        );
        let second = &session.turns[1];
        assert_eq!(second.actions[0].input["command"], "ls -la");
        assert_eq!(second.actions[0].outcome, trace::Outcome::Ok);
        assert_eq!(second.reply.as_deref(), Some("done"));
        let imported = session.imported.unwrap();
        assert_eq!(
            (imported.from.as_str(), imported.version.as_str()),
            ("codex", "0.166.0")
        );
    }

    #[test]
    fn items_map_to_the_tool_calls_claude_code_would_have_made() {
        let page = json!({ "data": [
            { "status": "completed", "startedAt": 1, "items": [
                json!({ "type": "userMessage", "id": "p1", "content": [{ "type": "text", "text": "go" }], "startedAtMs": 1000 }),
                json!({ "type": "commandExecution", "id": "c1", "command": "/bin/zsh -lc 'cargo test'", "source": "unifiedExecStartup", "status": "failed", "exitCode": 101, "aggregatedOutput": "1 failed", "startedAtMs": 1001 }),
                json!({ "type": "commandExecution", "id": "c2", "command": "ls", "source": "userShell", "status": "completed", "exitCode": 0, "startedAtMs": 1002 }),
                json!({ "type": "commandExecution", "id": "c3", "command": "/bin/zsh -lc 'rm -rf x'", "status": "declined", "startedAtMs": 1003 }),
                json!({ "type": "fileChange", "id": "f1", "status": "completed", "startedAtMs": 1004, "changes": [
                    { "path": "/Users/me/project/a.rs", "kind": { "type": "update", "move_path": null }, "diff": "@@\n-a\n+b\n" },
                    { "path": "/Users/me/project/new.rs", "kind": { "type": "add" }, "diff": "fn main() {}\n" },
                    { "path": "/Users/me/project/old.rs", "kind": { "type": "delete" }, "diff": "" },
                ] }),
                json!({ "type": "mcpToolCall", "id": "m1", "server": "docs", "tool": "search", "arguments": { "q": "x" }, "status": "completed", "result": { "content": [{ "type": "text", "text": "found" }] }, "startedAtMs": 1005 }),
                json!({ "type": "mcpToolCall", "id": "m2", "server": "bad server", "tool": "x", "status": "completed", "startedAtMs": 1006 }),
                json!({ "type": "reasoning", "id": "r1" }),
                json!({ "type": "somethingNew", "id": "n1" }),
                json!({ "type": "agentMessage", "id": "a1", "text": "working", "phase": "commentary", "completedAtMs": 1007 }),
                json!({ "type": "agentMessage", "id": "a2", "text": "fixed it", "phase": null, "completedAtMs": 1008 }),
            ] },
            { "status": "interrupted", "startedAt": 2, "completedAt": 3, "items": [
                json!({ "type": "userMessage", "id": "p2", "content": [{ "type": "text", "text": "and push" }], "startedAtMs": 2000 }),
                json!({ "type": "commandExecution", "id": "c4", "command": "git push", "status": "inProgress", "startedAtMs": 2001 }),
                json!({ "type": "userMessage", "id": "p3", "content": [{ "type": "text", "text": "no, stop" }], "startedAtMs": 2002 }),
            ] },
        ] });
        let (session, summary) = convert(&[page]);
        assert_eq!(summary.skipped, 2, "the bad MCP name and the unknown item");
        let t = &session.turns[0];
        let tools: Vec<(&str, &Value)> = t
            .actions
            .iter()
            .map(|a| (a.tool.as_str(), &a.input))
            .collect();
        assert_eq!(tools[0], ("Bash", &json!({ "command": "cargo test" })));
        assert!(
            matches!(t.actions[0].outcome, trace::Outcome::Failed(_)),
            "a nonzero exit is a failure"
        );
        assert_eq!(t.actions[1].input["command"], "rm -rf x");
        assert_eq!(
            t.actions[1].outcome,
            trace::Outcome::NoResult,
            "declined is never read as the user's no"
        );
        assert_eq!(
            t.actions[2..5]
                .iter()
                .map(|a| a.tool.as_str())
                .collect::<Vec<_>>(),
            ["Edit", "Write", "Edit"],
            "no invented rm for a delete"
        );
        assert_eq!(t.actions[2].input["diff"], "@@\n-a\n+b\n");
        assert_eq!(t.actions[5].tool, "mcp__docs__search");
        assert_eq!(t.actions.len(), 6, "the user's ! command isn't the agent's");
        assert_eq!(t.reply.as_deref(), Some("fixed it"));
        // Steered mid-turn: two prompts; the running push was interrupted.
        assert_eq!(session.turns.len(), 3);
        assert_eq!(session.turns[1].prompt.as_deref(), Some("and push"));
        assert_eq!(session.turns[2].prompt.as_deref(), Some("no, stop"));
        assert!(session.turns[2].actions.is_empty() && session.turns[1].actions.len() == 1);
    }

    #[test]
    fn a_turn_that_ended_without_a_reply_is_still_finished_and_times_never_go_back() {
        // No times at all (older threads may lack them), a failed turn (a
        // usage limit), a turn with only commentary, then a partial answer.
        let turn = |id: &str, status: &str, said: Value| {
            json!({ "status": status, "items": [
                { "type": "userMessage", "id": id, "content": [{ "type": "text", "text": id }] },
                { "type": "agentMessage", "id": format!("a{id}"), "text": said["text"], "phase": said["phase"] },
            ] })
        };
        let page = json!({ "data": [
            turn("p1", "failed", json!({ "text": "", "phase": null })),
            turn("p2", "completed", json!({ "text": "looking", "phase": "commentary" })),
            turn("p3", "completed", json!({ "text": "half of it", "phase": "partial_answer" })),
            turn("p4", "completed", json!({ "text": "done", "phase": "final_answer" })),
        ] });
        let (session, _) = convert(&[page]);
        let prompts: Vec<_> = session
            .turns
            .iter()
            .map(|t| t.prompt.clone().unwrap())
            .collect();
        assert_eq!(
            prompts,
            ["p1", "p2", "p3", "p4"],
            "in order, though no times were given"
        );
        assert!(session.turns.iter().all(|t| t.finished));
        assert_eq!(session.turns[1].reply, None, "commentary isn't a reply");
        assert_eq!(session.turns[2].reply.as_deref(), Some("half of it"));
        assert!(
            trace::corrections(&session).is_empty(),
            "{:?}",
            trace::corrections(&session)
        );
    }

    #[test]
    fn only_a_call_still_running_when_the_user_stopped_is_interrupted() {
        let page = json!({ "data": [
            { "status": "interrupted", "items": [
                { "type": "userMessage", "id": "p1", "content": [{ "type": "text", "text": "go" }] },
                { "type": "commandExecution", "id": "c1", "command": "sleep 9", "status": "inProgress" },
                { "type": "commandExecution", "id": "c2", "command": "ls", "status": "completed", "exitCode": 0 },
            ] },
            { "status": "interrupted", "items": [
                { "type": "userMessage", "id": "p2", "content": [{ "type": "text", "text": "again" }] },
                { "type": "commandExecution", "id": "c3", "command": "sleep 9", "status": "inProgress" },
            ] },
            { "status": "completed", "items": [
                { "type": "userMessage", "id": "p3", "content": [{ "type": "image", "url": "x" }] },
            ] },
        ] });
        let (session, _) = convert(&[page]);
        assert_eq!(
            session.turns[0].actions[0].outcome,
            trace::Outcome::NoResult
        );
        assert_eq!(session.turns[0].actions[1].outcome, trace::Outcome::Ok);
        assert_eq!(
            session.turns[1].actions[0].outcome,
            trace::Outcome::Interrupted
        );
        assert_eq!(
            session.turns[2].prompt.as_deref(),
            Some("[an image or file]")
        );
        let mut sink = |_: String| {};
        let mut converter = Converter::new("t1", "/", "0");
        let long = json!({ "data": [], "nextCursor": "x".repeat(2000) });
        assert_eq!(
            converter.page(&long, &mut sink),
            Err(Error::Shape("an overlong page cursor"))
        );
    }

    #[test]
    fn only_codex_s_own_shell_wrapper_is_peeled() {
        assert_eq!(
            unwrapped("/bin/zsh -lc 'git status' && git push"),
            "/bin/zsh -lc 'git status' && git push",
            "a command after the wrapper is part of what ran"
        );
        assert_eq!(
            unwrapped("/bin/zsh -lc 'git status && git push'"),
            "git status && git push"
        );
        assert_eq!(
            unwrapped("/bin/zsh -lc 'git status --short'"),
            "git status --short"
        );
        assert_eq!(unwrapped(r#"/bin/bash -c "echo 'hi'""#), "echo 'hi'");
        assert_eq!(
            unwrapped("/bin/zsh -lc 'a' > out"),
            "/bin/zsh -lc 'a' > out"
        );
        assert_eq!(unwrapped("python -c 'print(1)'"), "python -c 'print(1)'");
        assert_eq!(unwrapped("git status"), "git status");
    }

    #[test]
    fn a_reply_is_an_error_or_a_result_for_its_own_id() {
        assert_eq!(
            reply_to(r#"{"id":4,"result":{"a":1}}"#, 4),
            Some(Ok(json!({ "a": 1 })))
        );
        assert_eq!(
            reply_to(
                r#"{"id":4,"error":{"code":-32600,"message":"no thread at /Users/me/secret"}}"#,
                4
            ),
            Some(Err(Error::Refused { code: -32600 })),
            "its message is never kept"
        );
        assert_eq!(reply_to(r#"{"id":3,"result":{}}"#, 4), None);
        assert_eq!(reply_to("not json", 4), None);
        assert_eq!(version(&json!({ "userAgent": "x/$(rm) y" })), "unknown");
    }
}
