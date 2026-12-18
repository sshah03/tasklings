//! Claude in Chrome's tools, as a run's recipe and its guard see them: the
//! one place their names and inputs are decoded (AGENTS.md rule 10, pinned
//! by `fixtures/claude-2.1.349/pre-tool-use/chrome-*.json`,
//! `fixtures/claude-2.1.351/pre-tool-use/chrome-browser_batch.json` and the
//! tool list in `fixtures/claude-2.1.350/chrome-tools.txt`).
//!
//! A recipe that used the browser keeps the sites its session went to.
//! Reading pages passes; going to a site the session didn't visit asks; an
//! action (a click, typing, a script) asks unless the recipe allows them.
//! Claude in Chrome works only in the tabs it opened, so a page it reads is
//! one it went to.

use crate::trace::Turn;

/// Every Claude in Chrome tool is named this, then the tool.
pub const TOOLS: &str = "mcp__claude-in-chrome__";

/// Tools that only read, or manage tabs Claude in Chrome opened itself.
/// Anything else, including a tool added later, is an action.
const READS: &[&str] = &[
    "find",
    "get_page_text",
    "list_connected_browsers",
    "read_console_messages",
    "read_page",
    "tabs_close_mcp",
    "tabs_context_mcp",
    "tabs_create_mcp",
];

/// What one browser call does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Read,
    /// `navigate` to a site: its host, or None for an address with none
    /// (`back`, `forward`, something unparseable).
    Go(Option<String>),
    /// A click, typing, a script, an upload: anything that can change a page
    /// or act as the user. Also `read_network_requests`, which shows a
    /// signed-in site's own traffic.
    Act,
    /// `browser_batch`: several steps in one call (`{actions: [{name,
    /// input}]}`), each sorted like its own call. None when they can't be
    /// read, or one is itself a batch.
    Batch(Option<Vec<Kind>>),
}

impl Kind {
    /// This call's steps: itself, or a batch's (none when unreadable).
    pub fn steps(&self) -> &[Kind] {
        match self {
            Kind::Batch(Some(steps)) => steps,
            Kind::Batch(None) => &[],
            one => std::slice::from_ref(one),
        }
    }
}

/// `tool` (without `TOOLS`) and its input, sorted.
pub fn kind(tool: &str, input: &serde_json::Value) -> Kind {
    if tool == "navigate" {
        return Kind::Go(input["url"].as_str().and_then(host));
    }
    if tool == "browser_batch" {
        let steps = input["actions"].as_array().and_then(|steps| {
            steps
                .iter()
                .map(|step| match (step["name"].as_str(), step.get("input")) {
                    (Some("browser_batch"), _) | (None, _) | (_, None) => None,
                    (Some(name), Some(input)) => Some(kind(name, input)),
                })
                .collect()
        });
        return Kind::Batch(steps);
    }
    if READS.contains(&tool) {
        Kind::Read
    } else {
        Kind::Act
    }
}

/// The site an address is on, as recipes list it: the host, lowercased,
/// without a port or a leading `www.`. An address without a scheme is read
/// as `https://` (Claude in Chrome takes `x.com/search`). None when there is
/// no host to speak of, or when the address has anything a browser reads
/// differently from a plain split: a backslash (Chrome reads
/// `https://evil.com\@x.com` as `evil.com`), whitespace or a control
/// character. `host(site)` is `site` for every site it returns.
pub fn host(url: &str) -> Option<String> {
    let url = url.trim();
    if url
        .chars()
        .any(|c| c == '\\' || c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let rest = match url.split_once("://") {
        Some((scheme, rest)) => {
            if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
                return None;
            }
            rest
        }
        None => url,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    // An IPv6 literal (`[::1]`) isn't a site a recipe can name.
    let host = authority.split(':').next().unwrap_or("");
    let mut host = host.trim_end_matches('.').to_ascii_lowercase();
    while let Some(rest) = host.strip_prefix("www.") {
        host = rest.to_owned();
    }
    let plain = host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        && !host.starts_with('.')
        && !host.contains("..");
    // A bare word (`back`) isn't a site; `localhost` is.
    (plain && (host.contains('.') || host == "localhost")).then_some(host)
}

/// Whether `host` is one of `sites`, or under one (`mobile.x.com` is on
/// `x.com`; `notx.com` isn't).
pub fn on(sites: &[String], host: &str) -> bool {
    sites.iter().any(|site| {
        host == site
            || host
                .strip_suffix(site.as_str())
                .is_some_and(|rest| rest.ends_with('.'))
    })
}

/// The actions Claude in Chrome has today (2.1.350's list): pre-approved by
/// name when a recipe allows actions, never the whole server, so a batch
/// and a tool added later still ask.
const ACTS: &[&str] = &[
    "computer",
    "file_upload",
    "form_input",
    "gif_creator",
    "javascript_tool",
    "read_network_requests",
    "resize_window",
    "select_browser",
    "switch_browser",
    "upload_image",
];

/// The Claude Code permission rules a run of `browser` gets, so what the
/// guard passes isn't prompted for anyway: its reads and `navigate` (the
/// guard asks before an unlisted site), and the known actions when they're
/// allowed. None without sites: the run has no browser.
pub fn permissions(browser: &crate::spec::Browser) -> Vec<String> {
    if browser.sites.is_empty() {
        return Vec::new();
    }
    let acts: &[&str] = match browser.actions {
        crate::spec::Actions::Allow => ACTS,
        crate::spec::Actions::Ask => &[],
    };
    // A batch passes only when each of its steps would (the guard asks
    // otherwise, and its ask beats this rule).
    ["navigate", "browser_batch"]
        .into_iter()
        .chain(READS.iter().copied())
        .chain(acts.iter().copied())
        .map(|tool| format!("{TOOLS}{tool}"))
        .collect()
}

/// The sites `turns` went to, in the order first visited, in a batch or not.
pub fn sites(turns: &[Turn]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for action in turns.iter().flat_map(|t| &t.actions) {
        let Some(tool) = action.tool.strip_prefix(TOOLS) else {
            continue;
        };
        for step in kind(tool, &action.input).steps() {
            if let Kind::Go(Some(site)) = step
                && !found.contains(site)
            {
                found.push(site.clone());
            }
        }
    }
    found
}

/// Whether `turns` clicked, typed or ran a script in the browser, in a
/// batch or not (an unreadable batch counts): Review then offers to let its
/// runs do so without asking.
pub fn acted(turns: &[Turn]) -> bool {
    turns.iter().flat_map(|t| &t.actions).any(|a| {
        a.tool.strip_prefix(TOOLS).is_some_and(|tool| {
            let kind = kind(tool, &a.input);
            kind == Kind::Batch(None) || kind.steps().contains(&Kind::Act)
        })
    })
}

/// Whether `turns` used the browser at all (it may have only read a page
/// it was already on, and gone nowhere).
pub fn used(turns: &[Turn]) -> bool {
    turns
        .iter()
        .flat_map(|t| &t.actions)
        .any(|a| a.tool.starts_with(TOOLS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn fixture(name: &str) -> Value {
        let text = match name {
            "navigate" => {
                include_str!("../../../fixtures/claude-2.1.349/pre-tool-use/chrome-navigate.json")
            }
            "browser_batch" => include_str!(
                "../../../fixtures/claude-2.1.351/pre-tool-use/chrome-browser_batch.json"
            ),
            "get_page_text" => include_str!(
                "../../../fixtures/claude-2.1.349/pre-tool-use/chrome-get_page_text.json"
            ),
            "javascript_tool" => include_str!(
                "../../../fixtures/claude-2.1.349/pre-tool-use/chrome-javascript_tool.json"
            ),
            "tabs_close_mcp" => include_str!(
                "../../../fixtures/claude-2.1.349/pre-tool-use/chrome-tabs_close_mcp.json"
            ),
            other => panic!("no fixture {other}"),
        };
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn recorded_calls_sort() {
        for (name, expected) in [
            ("navigate", Kind::Go(Some("x.com".into()))),
            ("get_page_text", Kind::Read),
            ("javascript_tool", Kind::Act),
            ("tabs_close_mcp", Kind::Read),
            // Four waits (`computer`) and a script, as a real run sent them.
            (
                "browser_batch",
                Kind::Batch(Some(vec![
                    Kind::Act,
                    Kind::Act,
                    Kind::Act,
                    Kind::Act,
                    Kind::Act,
                ])),
            ),
        ] {
            let event = fixture(name);
            let tool = event["tool_name"].as_str().unwrap();
            assert_eq!(tool.strip_prefix(TOOLS), Some(name));
            assert_eq!(kind(name, &event["tool_input"]), expected, "{name}");
        }
    }

    #[test]
    fn every_tool_claude_code_gives_is_sorted_on_purpose() {
        let listed: Vec<&str> = include_str!("../../../fixtures/claude-2.1.350/chrome-tools.txt")
            .lines()
            .map(|l| l.strip_prefix(TOOLS).unwrap())
            .collect();
        // Every read and action is a real tool, and together with navigate
        // and the batch they're the whole list.
        for tool in READS.iter().chain(ACTS) {
            assert!(
                listed.contains(tool),
                "{tool} isn't a Claude in Chrome tool"
            );
        }
        for tool in &listed {
            let expected = match *tool {
                "navigate" => continue,
                "browser_batch" => Kind::Batch(None),
                t if ACTS.contains(&t) => Kind::Act,
                _ => Kind::Read,
            };
            assert_eq!(kind(tool, &json!({})), expected, "{tool}");
        }
        assert_eq!(READS.len() + ACTS.len() + 2, listed.len());
        assert_eq!(kind("a_tool_added_later", &json!({})), Kind::Act);
    }

    #[test]
    fn permissions_follow_the_recipe() {
        use crate::spec::{Actions, Browser};
        assert!(permissions(&Browser::default()).is_empty());
        let mut b = Browser {
            sites: vec!["x.com".into()],
            actions: Actions::Ask,
        };
        let rules = permissions(&b);
        assert!(rules.contains(&"mcp__claude-in-chrome__navigate".to_owned()));
        assert!(rules.contains(&"mcp__claude-in-chrome__get_page_text".to_owned()));
        assert!(!rules.iter().any(|r| r.ends_with("javascript_tool")));
        // A batch is let through by the rules, and decided by the guard.
        assert!(rules.contains(&"mcp__claude-in-chrome__browser_batch".to_owned()));
        b.actions = Actions::Allow;
        let rules = permissions(&b);
        assert!(rules.contains(&"mcp__claude-in-chrome__javascript_tool".to_owned()));
        // Never the whole server: a tool added later still asks.
        assert!(!rules.contains(&"mcp__claude-in-chrome".to_owned()));
    }

    #[test]
    fn hosts() {
        assert_eq!(host("https://x.com/search?q=a"), Some("x.com".into()));
        assert_eq!(host("x.com/search"), Some("x.com".into()));
        assert_eq!(
            host("HTTPS://WWW.Example.COM:8443/a"),
            Some("example.com".into())
        );
        assert_eq!(
            host("https://user:pw@news.ycombinator.com/"),
            Some("news.ycombinator.com".into())
        );
        assert_eq!(host("http://localhost:3000/"), Some("localhost".into()));
        assert_eq!(host("www.www.x.com"), Some("x.com".into()));
        assert_eq!(host("http://127.0.0.1:3000"), Some("127.0.0.1".into()));
        for none in [
            // Chrome reads a backslash as a slash: this is evil.com.
            "https://evil.com\\@x.com",
            "evil.com\\@x.com",
            "https://x.com\\@evil.com",
            "https://evil.com\t@x.com",
            "https://evil.com\n.x.com",
            "http://[::1]:8080/",
            "https://.x.com",
            "https://x..com",
            "back",
            "forward",
            "",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "chrome://settings",
            "https:///x",
            "https://exa mple.com",
        ] {
            assert_eq!(host(none), None, "{none}");
        }
    }

    #[test]
    fn a_batch_is_read_step_by_step() {
        let batch = |steps: serde_json::Value| kind("browser_batch", &json!({ "actions": steps }));
        assert_eq!(
            batch(json!([
                {"name": "navigate", "input": {"url": "https://x.com/home"}},
                {"name": "get_page_text", "input": {"tabId": 1}},
            ])),
            Kind::Batch(Some(vec![Kind::Go(Some("x.com".into())), Kind::Read]))
        );
        // Unreadable, or a batch in a batch: none.
        for bad in [
            json!([{"name": "navigate"}]),
            json!([{"input": {}}]),
            json!([{"name": "browser_batch", "input": {"actions": []}}]),
            json!("navigate"),
        ] {
            assert_eq!(batch(bad.clone()), Kind::Batch(None), "{bad}");
        }
        assert_eq!(kind("browser_batch", &json!({})), Kind::Batch(None));
    }

    #[test]
    fn a_site_is_its_own_host() {
        for url in [
            "https://WWW.www.X.com.:443/a",
            "localhost:3000",
            "127.0.0.1",
            "mobile.x.com/home",
        ] {
            let site = host(url).unwrap();
            assert_eq!(host(&site), Some(site.clone()), "{url}");
        }
    }

    #[test]
    fn on_a_site_or_under_it() {
        let sites = vec!["x.com".to_owned()];
        assert!(on(&sites, "x.com"));
        assert!(on(&sites, "mobile.x.com"));
        assert!(!on(&sites, "notx.com"));
        assert!(!on(&sites, "x.com.evil.example"));
        assert!(!on(&[], "x.com"));
    }

    #[test]
    fn sites_come_from_where_it_went() {
        let lines = [
            fixture("navigate"),
            fixture("get_page_text"),
            json!({"hook_event_name": "PreToolUse", "tool_name": "mcp__claude-in-chrome__navigate", "tool_input": {"url": "https://www.x.com/home"}, "tool_use_id": "t2", "session_id": "s", "cwd": "/tmp/project", "prompt_id": "5b0d2c11-6e7f-4a80-9b1c-2d3e4f5a6b7c"}),
            json!({"hook_event_name": "PreToolUse", "tool_name": "mcp__claude-in-chrome__navigate", "tool_input": {"url": "news.ycombinator.com"}, "tool_use_id": "t3", "session_id": "s", "cwd": "/tmp/project", "prompt_id": "5b0d2c11-6e7f-4a80-9b1c-2d3e4f5a6b7c"}),
        ];
        let mut text = String::new();
        let prompt = json!({"hook_event_name": "UserPromptSubmit", "prompt": "find posts", "session_id": "s", "cwd": "/tmp/project", "prompt_id": "5b0d2c11-6e7f-4a80-9b1c-2d3e4f5a6b7c"});
        for event in std::iter::once(&prompt).chain(&lines) {
            text.push_str(&json!({"v": 1, "ts_ms": 1, "event": event}).to_string());
            text.push('\n');
        }
        let session = crate::trace::read(&text);
        assert!(used(&session.turns));
        // A batch can't hide where it went.
        let batch =
            json!({"actions": [{"name": "navigate", "input": {"url": "https://github.com/x"}}]});
        assert_eq!(
            kind("browser_batch", &batch).steps(),
            [Kind::Go(Some("github.com".into()))]
        );
        assert_eq!(sites(&session.turns), ["x.com", "news.ycombinator.com"]);
        assert!(!used(&[]));
        // Going and reading isn't acting; a script on the page is.
        assert!(!acted(&session.turns));
        text.push_str(
            &json!({"v": 1, "ts_ms": 2, "event": fixture("javascript_tool")}).to_string(),
        );
        assert!(acted(&crate::trace::read(&text).turns));
    }
}
