//! Claude Code's own transcripts (`<config>/projects/<folder>/<session>.jsonl`),
//! for sessions Tasklings didn't host: the one place that format is decoded
//! (AGENTS.md rule 10, pinned by `fixtures/claude-<version>/transcripts/` and
//! the record shapes in the tests below, seen in real 2.1.328 transcripts).
//!
//! A transcript becomes trace lines, the hook events Tasklings would have
//! recorded, so turns, the sidebar and the distiller read it like any trace.
//! Every line goes through `trace::line` as it's made (redacted, capped), and
//! nothing accumulates but the open tool calls: a transcript can be hundreds
//! of megabytes. What a transcript can't say: whether the user was asked
//! before a tool ran (there is no `PermissionRequest`), so nothing is read as
//! declined.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::trace::{self, TRACE_FORMAT};

/// Record types skipped without parsing: most of a transcript's bytes
/// (request bodies, file history). Matched as Claude Code writes them; a
/// differently spaced one is just parsed and then ignored.
const HEAVY: &[&str] = &[r#""type":"api-request"#, r#""type":"file-history-"#];

/// Prompts that aren't the user's words: background-task notices, a slash
/// command's output, an interrupt marker.
const NOT_PROMPTS: &[&str] = &[
    "<task-notification>",
    "<agent-message from=\"",
    "<local-command-",
    "<bash-stdout>",
    "<bash-stderr>",
    "[Request interrupted by user",
];

/// The longest `cwd` taken from a transcript.
const CWD_MAX: usize = 4096;

/// What a conversion found, besides its lines.
#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    /// The session's ID, from its records.
    pub session: Option<String>,
    /// The Claude Code version that wrote it (bounded, plain characters).
    pub version: String,
    /// Records of the conversation that couldn't be used: not JSON, no
    /// usable time, another session's, or malformed IDs.
    pub skipped: usize,
    /// Trace lines made, the `import` line included.
    pub lines: usize,
}

/// Converts a transcript a line at a time: `feed` each line, then `finish`.
/// Trace lines go to the sink as they're made, in no particular order
/// (`trace::read` orders by time).
#[derive(Default)]
pub struct Converter {
    summary: Summary,
    /// Tool calls waiting for their results: (name, input).
    calls: BTreeMap<String, (String, Value)>,
    prompt: Option<String>,
    /// The turn's latest reply, sent as its `Stop` when the next prompt comes.
    reply: Option<(u64, String)>,
    first_ts: Option<u64>,
}

impl Converter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, line: &str, sink: &mut impl FnMut(String)) {
        if line.trim().is_empty() || HEAVY.iter().any(|h| line.contains(h)) {
            return;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            // Only a damaged conversation record counts as skipped.
            if line.contains(r#""type":"user""#) || line.contains(r#""type":"assistant""#) {
                self.summary.skipped += 1;
            }
            return;
        };
        let kind = record["type"].as_str().unwrap_or_default();
        if kind != "user" && kind != "assistant" {
            return;
        }
        if record["isMeta"] == true
            || record["isSidechain"] == true
            || record["isCompactSummary"] == true
        {
            return;
        }
        let Some(ts) = record["timestamp"].as_str().and_then(rfc3339_ms) else {
            self.summary.skipped += 1;
            return;
        };
        // One session per transcript: a record of another is left out.
        let Some(session) = record["sessionId"]
            .as_str()
            .filter(|s| trace::is_plain_id(s))
        else {
            self.summary.skipped += 1;
            return;
        };
        match &self.summary.session {
            None => self.summary.session = Some(session.to_owned()),
            Some(first) if first != session => {
                self.summary.skipped += 1;
                return;
            }
            Some(_) => {}
        }
        if self.summary.version.is_empty() {
            self.summary.version = plain_version(record["version"].as_str().unwrap_or_default());
        }
        self.first_ts = Some(self.first_ts.map_or(ts, |f| f.min(ts)));
        let cwd = record["cwd"]
            .as_str()
            .filter(|c| c.len() <= CWD_MAX)
            .map_or(Value::Null, Value::from);
        let content = &record["message"]["content"];
        if kind == "user" {
            if let Some(typed) = prompt_text(content) {
                let Some(typed) = typed else { return };
                let id = record["promptId"]
                    .as_str()
                    .or(record["uuid"].as_str())
                    .unwrap_or_default();
                if !trace::is_plain_id(id) {
                    self.summary.skipped += 1;
                    return;
                }
                self.close(sink);
                self.prompt = Some(id.to_owned());
                self.emit(sink, ts, json!({ "hook_event_name": "UserPromptSubmit", "session_id": session, "prompt_id": id, "prompt": typed, "cwd": cwd }));
                return;
            }
            let Some(id) = self.prompt.clone() else {
                return;
            };
            let denied = record["toolDenialKind"].is_string()
                || record["permissionDecision"]["decision"] == "reject";
            for part in content
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["type"] == "tool_result")
            {
                let Some(use_id) = part["tool_use_id"]
                    .as_str()
                    .filter(|u| trace::is_plain_id(u))
                else {
                    self.summary.skipped += 1;
                    continue;
                };
                // Its call is answered: nothing more to keep for it.
                let (name, input) = self.calls.remove(use_id).unwrap_or_default();
                let text = result_text(&part["content"]);
                // The text goes in a field that's redacted and capped
                // (`error`, `tool_response`), never in an identifying one.
                let mut event = if denied {
                    json!({ "hook_event_name": "PermissionDenied", "error": text })
                } else if part["is_error"] == true {
                    json!({ "hook_event_name": "PostToolUseFailure", "error": text })
                } else {
                    json!({ "hook_event_name": "PostToolUse", "tool_response": text })
                };
                event["session_id"] = json!(session);
                event["prompt_id"] = json!(id);
                event["tool_use_id"] = json!(use_id);
                event["tool_name"] = json!(name);
                event["tool_input"] = input;
                self.emit(sink, ts, event);
            }
            return;
        }
        let Some(id) = self.prompt.clone() else {
            return;
        };
        for part in content.as_array().into_iter().flatten() {
            match part["type"].as_str() {
                Some("tool_use") => {
                    let use_id = part["id"].as_str().unwrap_or_default();
                    let name = part["name"].as_str().unwrap_or_default();
                    if !trace::is_plain_id(use_id) || !trace::is_plain_id(name) {
                        self.summary.skipped += 1;
                        continue;
                    }
                    self.calls
                        .insert(use_id.to_owned(), (name.to_owned(), part["input"].clone()));
                    self.emit(sink, ts, json!({ "hook_event_name": "PreToolUse", "session_id": session, "prompt_id": id, "tool_use_id": use_id, "tool_name": name, "tool_input": part["input"], "cwd": cwd }));
                }
                Some("text") => {
                    if let Some(text) = part["text"].as_str().filter(|t| !t.trim().is_empty()) {
                        self.reply = Some((ts, text.to_owned()));
                    }
                }
                _ => {}
            }
        }
    }

    /// The last turn's reply, and the `import` line (with what was skipped).
    pub fn finish(mut self, sink: &mut impl FnMut(String)) -> Summary {
        self.close(sink);
        if let Some(ts) = self.first_ts {
            self.summary.lines += 1;
            sink(json!({ "v": TRACE_FORMAT, "ts_ms": ts, "import": { "from": "claude-code", "version": self.summary.version, "skipped": self.summary.skipped } }).to_string());
        }
        self.summary
    }

    fn emit(&mut self, sink: &mut impl FnMut(String), ts: u64, event: Value) {
        self.summary.lines += 1;
        sink(trace::line(event, ts, None));
    }

    /// Sends the open turn's reply as its `Stop`.
    fn close(&mut self, sink: &mut impl FnMut(String)) {
        if let (Some(id), Some((ts, text))) = (self.prompt.clone(), self.reply.take()) {
            let event = json!({ "hook_event_name": "Stop", "session_id": self.summary.session, "prompt_id": id, "last_assistant_message": text });
            self.emit(sink, ts, event);
        }
    }
}

/// How many lines of a transcript's head `head` needs: Claude Code writes a
/// few records without `entrypoint` or `cwd` before the first prompt.
pub const HEAD_LINES: usize = 40;

/// What a transcript's first lines say, without reading the conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    /// A person typed it: Claude Code marks each prompt with how it was
    /// started (`entrypoint`), `cli` in a terminal and `sdk-cli`, `sdk-ts`
    /// or `sdk-py` for `claude -p` and the SDKs, whose sessions are
    /// scripts' work, not the user's. No mark (older versions, or no prompt
    /// yet) counts as typed.
    pub typed: bool,
    /// The folder it started in, as written (the project folder's name
    /// can't say whether a `-` was a `/`).
    pub cwd: Option<String>,
}

pub fn head(head: &str) -> Head {
    let records: Vec<Value> = head
        .lines()
        .take(HEAD_LINES)
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    let entrypoint = records.iter().find_map(|r| r.get("entrypoint")?.as_str());
    let cwd = records.iter().find_map(|r| {
        r.get("cwd")?.as_str().filter(|c| {
            c.starts_with('/') && c.len() <= CWD_MAX && !c.chars().any(char::is_control)
        })
    });
    Head {
        typed: entrypoint.is_none_or(|e| !e.starts_with("sdk-")),
        cwd: cwd.map(str::to_owned),
    }
}

/// Converts a whole transcript held in memory (tests, small files).
pub fn convert(text: &str) -> (Vec<String>, Summary) {
    let mut lines = Vec::new();
    let mut converter = Converter::new();
    let mut sink = |l: String| lines.push(l);
    for line in text.lines() {
        converter.feed(line, &mut sink);
    }
    let summary = converter.finish(&mut sink);
    (lines, summary)
}

/// What the user typed, if this record is a prompt: `Some(Some(text))`;
/// `Some(None)` for a record that looks like one but isn't their words
/// (notices, command output, interrupts); `None` for tool results.
fn prompt_text(content: &Value) -> Option<Option<String>> {
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) if parts.iter().all(|p| p["type"] != "tool_result") => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let trimmed = text.trim_start();
    if trimmed.is_empty() || NOT_PROMPTS.iter().any(|p| trimmed.starts_with(p)) {
        return Some(None);
    }
    // A slash command is recorded as tags: the prompt is what was typed.
    if let Some(name) = between(trimmed, "<command-name>", "</command-name>") {
        let args = between(trimmed, "<command-args>", "</command-args>").unwrap_or_default();
        return Some(Some(format!("{name} {args}").trim_end().to_owned()));
    }
    if let Some(command) = between(trimmed, "<bash-input>", "</bash-input>") {
        return Some(Some(format!("! {command}")));
    }
    Some(Some(text))
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(text[start..end].trim())
}

/// A version string as it may be shown: digits, letters, `.`, `-`, `+`, at
/// most 32 characters; anything else is "unknown".
fn plain_version(text: &str) -> String {
    if !text.is_empty()
        && text.len() <= 32
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
    {
        text.to_owned()
    } else {
        "unknown".to_owned()
    }
}

/// A tool result's text: a string, or the text parts of a list.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// `2026-11-18T22:04:05.123Z` (or with an offset) as Unix milliseconds.
fn rfc3339_ms(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let num = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, s) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    let mut rest = &text[19..];
    let mut ms = 0;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits: String = frac.chars().take_while(char::is_ascii_digit).collect();
        rest = &frac[digits.len()..];
        ms = format!("{digits:0<3}").get(..3)?.parse::<i64>().ok()?;
    }
    let offset_min = match rest {
        "Z" => 0,
        _ if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) => {
            let sign = if rest.starts_with('-') { -1 } else { 1 };
            sign * (rest.get(1..3)?.parse::<i64>().ok()? * 60
                + rest.get(4..6)?.parse::<i64>().ok()?)
        }
        _ => return None,
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let total = ((days * 24 + h) * 60 + mi - offset_min) * 60 + s;
    u64::try_from(total * 1000 + ms).ok()
}

#[cfg(test)]
mod tests {
    use super::{convert, rfc3339_ms};
    use crate::trace::{self, Outcome};

    fn user(ts: &str, id: &str, content: serde_json::Value) -> String {
        serde_json::json!({ "type": "user", "timestamp": ts, "sessionId": "s1", "promptId": id, "uuid": id, "message": { "content": content } }).to_string()
    }

    #[test]
    fn times_are_read_in_utc() {
        assert_eq!(rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            rfc3339_ms("2026-11-18T22:04:05.123Z"),
            Some(1_795_039_445_123)
        );
        assert_eq!(
            rfc3339_ms("2026-11-18T23:04:05.123+01:00"),
            Some(1_795_039_445_123)
        );
        assert_eq!(rfc3339_ms("2026-02-30"), None);
        assert_eq!(rfc3339_ms("not a time at all, no"), None);
    }

    #[test]
    fn a_recorded_transcript_reads_as_turns() {
        let text =
            include_str!("../../../fixtures/claude-2.1.328/transcripts/denied-and-allowed.jsonl");
        let (lines, summary) = convert(text);
        assert_eq!(
            summary.session.as_deref(),
            Some("be9c6326-a49d-45c0-97e8-58b9fad03346")
        );
        assert_eq!(
            (summary.version.as_str(), summary.skipped, summary.lines),
            ("2.1.328", 0, lines.len())
        );
        let session = trace::read(&lines.join("\n"));
        assert_eq!(session.turns.len(), 2);
        let first = &session.turns[0];
        assert!(
            first
                .prompt
                .as_deref()
                .unwrap()
                .starts_with("Create a file hello.txt")
        );
        let tools: Vec<(&str, &Outcome)> = first
            .actions
            .iter()
            .map(|a| (a.tool.as_str(), &a.outcome))
            .collect();
        assert_eq!(
            tools,
            [
                ("Write", &Outcome::Ok),
                ("Bash", &Outcome::Ok),
                ("Bash", &Outcome::Ok)
            ]
        );
        assert!(
            first
                .reply
                .as_deref()
                .is_some_and(|r| r.contains("hello.txt"))
        );
        let second = &session.turns[1];
        assert_eq!(second.actions.len(), 1);
        assert_eq!(
            second.actions[0].outcome,
            Outcome::Denied,
            "permissions refused `touch`"
        );
        assert_eq!(session.cwd.as_deref(), Some("/private/tmp/claude-501/imp1"));
        assert_eq!(
            session.waiting, None,
            "nothing reads as waiting or declined"
        );
        assert_eq!(
            session
                .imported
                .as_ref()
                .map(|i| (i.version.as_str(), i.skipped)),
            Some(("2.1.328", 0))
        );
        assert_eq!(session.skipped, 0);
    }

    #[test]
    fn only_the_users_own_words_are_prompts() {
        // Record shapes seen in real 2.1.328 interactive transcripts.
        let text = [
            user("2026-11-18T22:00:00Z", "p1", serde_json::json!("Fix the tests")),
            user("2026-11-18T22:00:01Z", "p2", serde_json::json!("<task-notification>\n<task-id>b1</task-id>\n</task-notification>")),
            user("2026-11-18T22:00:02Z", "p3", serde_json::json!([{ "type": "text", "text": "[Request interrupted by user for tool use]" }])),
            user("2026-11-18T22:00:03Z", "p4", serde_json::json!("<command-message>greenlight is running…</command-message>\n<command-name>/greenlight</command-name>\n<command-args>main</command-args>")),
            user("2026-11-18T22:00:04Z", "p5", serde_json::json!("<local-command-stdout>ok</local-command-stdout>")),
            user("2026-11-18T22:00:05Z", "p6", serde_json::json!("<bash-input>make test</bash-input>")),
        ]
        .join("\n");
        let (lines, _) = convert(&text);
        let session = trace::read(&lines.join("\n"));
        let prompts: Vec<&str> = session
            .turns
            .iter()
            .filter_map(|t| t.prompt.as_deref())
            .collect();
        assert_eq!(
            prompts,
            ["Fix the tests", "/greenlight main", "! make test"]
        );
    }

    #[test]
    fn denial_text_is_redacted_like_any_payload() {
        let text = [
            user("2026-11-18T22:00:00Z", "p1", serde_json::json!("Call the API")),
            serde_json::json!({ "type": "assistant", "timestamp": "2026-11-18T22:00:01Z", "sessionId": "s1", "message": { "content": [{ "type": "tool_use", "id": "toolu_1", "name": "Bash", "input": { "command": "curl https://example.com" } }] } }).to_string(),
            serde_json::json!({ "type": "user", "timestamp": "2026-11-18T22:00:02Z", "sessionId": "s1", "toolDenialKind": "user-rejected", "message": { "content": [{ "type": "tool_result", "tool_use_id": "toolu_1", "is_error": true, "content": "Refused: curl -H 'Authorization: Bearer sk-ant-api03-SECRETSECRETSECRETSECRET'" }] } }).to_string(),
        ]
        .join("\n");
        let (lines, _) = convert(&text);
        let all = lines.join("\n");
        assert!(!all.contains("SECRETSECRET"), "{all}");
        assert!(!all.contains(r#""reason""#), "{all}");
    }

    #[test]
    fn damaged_other_sessions_and_side_records_are_left_out() {
        let text = [
            r#"{"type":"user","timestamp":"2026-11-18T22:00:00Z", cut off"#.to_owned(),
            r#"{"type":"user","isMeta":true,"timestamp":"2026-11-18T22:00:00Z","sessionId":"s1","message":{"content":"<meta>"}}"#.to_owned(),
            r#"{"type":"user","isSidechain":true,"timestamp":"2026-11-18T22:00:01Z","sessionId":"s1","message":{"content":"subagent"}}"#.to_owned(),
            user("2026-11-18T22:00:02Z", "p1", serde_json::json!("Real prompt")),
            r#"{"type":"user","timestamp":"2026-11-18T22:00:03Z","sessionId":"s2","promptId":"p9","message":{"content":"Another session's"}}"#.to_owned(),
            r#"{"type":"api-request-blob","message":{"content":"huge"}}"#.to_owned(),
        ]
        .join("\n");
        let (lines, summary) = convert(&text);
        assert_eq!(
            summary.skipped, 2,
            "the cut-off line and the other session's"
        );
        let session = trace::read(&lines.join("\n"));
        assert_eq!(session.turns.len(), 1);
        assert_eq!(session.turns[0].prompt.as_deref(), Some("Real prompt"));
    }

    #[test]
    fn sessions_from_scripts_are_not_typed() {
        let typed = include_str!("../../../fixtures/claude-2.1.349/transcripts/interactive.jsonl");
        let print = include_str!("../../../fixtures/claude-2.1.349/transcripts/print.jsonl");
        assert!(super::head(typed).typed);
        assert!(!super::head(print).typed);
        // No mark yet, or a head cut mid-line: counted as typed.
        assert!(super::head("").typed);
        assert!(super::head(&print[..print.len() - 40]).typed);
        assert!(
            super::head(include_str!(
                "../../../fixtures/claude-2.1.328/transcripts/denied-and-allowed.jsonl"
            ))
            .typed
        );
    }

    #[test]
    fn the_head_says_the_folder_as_written() {
        let typed = include_str!("../../../fixtures/claude-2.1.349/transcripts/interactive.jsonl");
        assert_eq!(super::head(typed).cwd.as_deref(), Some("/Users/me/project"));
        assert_eq!(super::head("").cwd, None);
        // Not a path, or one with a control character: left out.
        let odd = r#"{"type":"user","cwd":"project"}
{"type":"user","cwd":"/a\u001b[2Jb"}"#;
        assert_eq!(super::head(odd).cwd, None);
    }
}
