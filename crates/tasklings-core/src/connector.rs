//! The user's claude.ai connectors (mail, calendar, files…), as a run's
//! recipe and its guard see them: the one place their tool names are read
//! (AGENTS.md rule 10, pinned by
//! `fixtures/claude-2.1.354/pre-tool-use/connector.json`).
//!
//! A recipe keeps the exact connector tools its session read with. Those
//! pass; every other one asks, including anything that sends or changes
//! something, which a recipe can't list. A connector says nothing here about
//! what its tools do, so the name decides, and a doubtful one isn't a read.

use crate::trace::Turn;

/// Every connector tool is named this, then `<server>__<tool>`.
pub const TOOLS: &str = "mcp__claude_ai_";

/// Where Claude Code says such a server comes from (`mcp_server.source`).
/// A repository can name a server of its own alike; it can't say this.
pub const SOURCE: &str = "claudeai";

/// A read's name has one of these words…
const READS: &[&str] = &[
    "fetch", "find", "get", "list", "lookup", "read", "search", "view",
];

/// …and none of these, whatever else it says (`get_or_create`,
/// `mark_as_read`).
const ACTS: &[&str] = &[
    "accept",
    "add",
    "and",
    "append",
    "apply",
    "approve",
    "archive",
    "assign",
    "authenticate",
    "batch",
    "book",
    "call",
    "cancel",
    "clear",
    "close",
    "comment",
    "complete",
    "copy",
    "create",
    "decline",
    "delete",
    "disable",
    "download",
    "draft",
    "duplicate",
    "edit",
    "enable",
    "execute",
    "export",
    "forward",
    "import",
    "insert",
    "install",
    "invite",
    "join",
    "label",
    "leave",
    "make",
    "mark",
    "merge",
    "modify",
    "move",
    "mute",
    "new",
    "open",
    "or",
    "patch",
    "pay",
    "pin",
    "post",
    "publish",
    "purchase",
    "push",
    "put",
    "react",
    "remove",
    "rename",
    "replace",
    "reply",
    "reset",
    "resolve",
    "respond",
    "restore",
    "revoke",
    "run",
    "save",
    "schedule",
    "send",
    "set",
    "share",
    "start",
    "stop",
    "submit",
    "subscribe",
    "sync",
    "trash",
    "trigger",
    "unarchive",
    "unlabel",
    "unmark",
    "unsubscribe",
    "update",
    "upload",
    "upsert",
    "write",
];

/// The words of a tool's name: `searchThreads`, `search_threads` and
/// `notion-search` alike.
fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() || (c.is_ascii_uppercase() && lower) {
            words.push(String::new());
        }
        if c.is_ascii_alphanumeric() {
            let word = words.last_mut().expect("never empty");
            word.push(c.to_ascii_lowercase());
        }
        lower = c.is_ascii_lowercase() || c.is_ascii_digit();
    }
    words.retain(|w| !w.is_empty());
    words
}

/// Whether `tool` is a connector's, and only reads.
pub fn reads(tool: &str) -> bool {
    let Some((server, name)) = tool
        .strip_prefix(TOOLS)
        .and_then(|rest| rest.split_once("__"))
    else {
        return false;
    };
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    };
    let words = words(name);
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    plain(server) && plain(name) && has(READS) && !has(ACTS)
}

/// The connector tools `turns` used, each once, in order: those that read,
/// which its runs get, and the rest, which they ask about.
pub fn used(turns: &[Turn]) -> (Vec<String>, Vec<String>) {
    let (mut read, mut act) = (Vec::new(), Vec::new());
    for action in turns.iter().flat_map(|t| &t.actions) {
        if !action.tool.starts_with(TOOLS) {
            continue;
        }
        let list = if reads(&action.tool) {
            &mut read
        } else {
            &mut act
        };
        if !list.contains(&action.tool) {
            list.push(action.tool.clone());
        }
    }
    (read, act)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_only_reads_is_a_read_and_a_doubtful_one_is_not() {
        for tool in [
            "mcp__claude_ai_Gmail__search_threads",
            "mcp__claude_ai_Gmail__get_thread",
            "mcp__claude_ai_Google_Calendar__list_events",
            "mcp__claude_ai_Google_Drive__read_file_content",
            "mcp__claude_ai_Notion__notion-search",
            "mcp__claude_ai_Linear__getIssue",
            "mcp__claude_ai_Slack__slack_read_channel",
        ] {
            assert!(reads(tool), "{tool}");
        }
        for tool in [
            "mcp__claude_ai_Gmail__create_draft",
            "mcp__claude_ai_Gmail__send_message",
            "mcp__claude_ai_Gmail__mark_as_read",
            "mcp__claude_ai_Gmail__authenticate",
            "mcp__claude_ai_Gmail__get_or_create_label",
            "mcp__claude_ai_Gmail__getAndDeleteThread",
            "mcp__claude_ai_Google_Calendar__respond_to_event",
            "mcp__claude_ai_Database__query",
            "mcp__claude_ai_Claude_Docs__batch",
            "mcp__claude_ai_Gmail__reader",
            // Not a connector's, or not a tool's name.
            "mcp__gmail__search_threads",
            "mcp__claude_ai_Gmail",
            "mcp__claude_ai_Gmail__get thread",
            "mcp__claude_ai___get",
            "Read",
        ] {
            assert!(!reads(tool), "{tool}");
        }
    }

    #[test]
    fn a_recorded_call_is_a_connectors() {
        let event: serde_json::Value = serde_json::from_str(include_str!(
            "../../../fixtures/claude-2.1.354/pre-tool-use/connector.json"
        ))
        .unwrap();
        assert!(event["tool_name"].as_str().unwrap().starts_with(TOOLS));
        assert_eq!(event["mcp_server"]["source"], SOURCE);
    }
}
