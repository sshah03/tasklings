//! Golden decisions for `guard::decide`, and the recorded hook inputs it
//! decodes.
//!
//! Each case is a directory under `tests/guard/<case>/`:
//! - `in/policy.json`: a run's policy (`root` is `/work/repo`).
//! - `in/calls.toml`: `[[call]]` entries, each `bash = "…"` or
//!   `tool = "…"` with `path = "…"` (or a whole `input = {…}`), and an
//!   optional `cwd` (default: the root).
//! - `out/decisions.txt`: each call and what the guard says.
//!
//! Run with `SNAPSHOTS=overwrite` to rewrite every `out/`, then review the diff.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use tasklings_core::guard::{self, Decision, Policy, ToolCall, decide};

#[test]
fn golden_decisions() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/guard");
    let overwrite = std::env::var("SNAPSHOTS").as_deref() == Ok("overwrite");
    let mut cases: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    cases.sort();
    assert!(!cases.is_empty());
    let mut failures = Vec::new();
    for case in cases {
        let policy: Policy =
            serde_json::from_str(&fs::read_to_string(case.join("in/policy.json")).unwrap())
                .unwrap();
        let calls: toml::Table =
            toml::from_str(&fs::read_to_string(case.join("in/calls.toml")).unwrap()).unwrap();
        let mut actual = String::new();
        for call in calls["call"].as_array().unwrap() {
            let (shown, call) = tool_call(&policy, call);
            let decision = match decide(&policy, &call) {
                Decision::Pass => "pass".to_owned(),
                Decision::Ask(why) => format!("ask: {why}"),
                Decision::Deny(why) => format!("deny: {why}"),
                Decision::Refused(why) => format!("refused: {why}"),
            };
            actual.push_str(&format!("{shown}\n  {decision}\n\n"));
        }
        let out = case.join("out/decisions.txt");
        if overwrite {
            fs::create_dir_all(out.parent().unwrap()).unwrap();
            fs::write(&out, &actual).unwrap();
        }
        if fs::read_to_string(&out).unwrap_or_default() != actual {
            failures.push(format!("{}:\n{actual}", case.display()));
        }
    }
    assert!(
        failures.is_empty(),
        "{}\nRun with SNAPSHOTS=overwrite and review the diff.",
        failures.join("\n")
    );
}

fn tool_call(policy: &Policy, call: &toml::Value) -> (String, ToolCall) {
    let cwd = call
        .get("cwd")
        .and_then(|c| c.as_str())
        .unwrap_or(&policy.root)
        .to_owned();
    if let Some(command) = call.get("bash").and_then(|c| c.as_str()) {
        let shown = format!("$ {}", command.replace('\n', "\n  "));
        let input = json!({ "command": command });
        return (
            shown,
            ToolCall {
                tool: "Bash".into(),
                input,
                cwd,
                connector: false,
            },
        );
    }
    let tool = call["tool"].as_str().unwrap().to_owned();
    let input: Value = match call.get("path") {
        Some(path) => json!({ "file_path": path.as_str().unwrap() }),
        None => serde_json::to_value(&call["input"]).unwrap(),
    };
    let connector = call.get("connector").is_some_and(|c| c.as_bool().unwrap());
    let from = if connector { " (a connector)" } else { "" };
    (
        format!("{tool} {input}{from}"),
        ToolCall {
            tool,
            input,
            cwd,
            connector,
        },
    )
}

/// Every recorded `PreToolUse` input decodes, and a deny reaches the tool
/// whether the main agent or a subagent calls it.
#[test]
fn recorded_hook_inputs_decode() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude-2.1.327");
    let policy = Policy {
        home: "/Users/user/.tasklings".into(),
        user_home: "/Users/user".into(),
        root: "/tmp/project".into(),
        never_commands: vec![],
        never_paths: vec!["out.txt".into()],
        ask_before: vec!["echo*".into()],
        unattended: false,
        write_root: None,
        browser_sites: vec![],
        browser_actions: tasklings_core::spec::Actions::Ask,
        connectors: Vec::new(),
    };
    let decide_file = |name: &str| {
        let event: Value =
            serde_json::from_str(&fs::read_to_string(dir.join(name)).unwrap()).unwrap();
        decide(
            &policy,
            &ToolCall::from_hook(&event).expect("a PreToolUse event"),
        )
    };
    let denied = Decision::Deny("this taskling never edits `out.txt`".into());
    assert_eq!(decide_file("pre-tool-use/Write.json"), denied);
    assert_eq!(decide_file("pre-tool-use/Write-in-subagent.json"), denied);
    // Another server's tool: a run is given none, so it asks (or, on its
    // own, is refused).
    assert_eq!(
        decide_file("pre-tool-use/mcp.json"),
        Decision::Ask("mcp__probe__probe isn't one of this taskling's tools".into())
    );
    assert_eq!(decide_file("pre-tool-use/ToolSearch.json"), Decision::Pass);
    assert_eq!(decide_file("pre-tool-use/Agent.json"), Decision::Pass);
    assert_eq!(
        decide_file("hooks/03-PreToolUse-Bash.json"),
        Decision::Ask("this taskling checks in before `echo*`".into())
    );
    assert_eq!(decide_file("hooks/05-PreToolUse-Read.json"), Decision::Pass);
    let other: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("hooks/09-Stop.json")).unwrap()).unwrap();
    assert_eq!(ToolCall::from_hook(&other), None);
}

/// Recorded Claude in Chrome calls: with no browser in the recipe they ask;
/// with `x.com` its reads and going there pass, and a script asks until
/// actions are allowed.
#[test]
fn recorded_browser_calls_decide() {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude-2.1.349/pre-tool-use");
    let mut policy = Policy {
        home: "/Users/user/.tasklings".into(),
        user_home: "/Users/user".into(),
        root: "/tmp/project".into(),
        never_commands: vec![],
        never_paths: vec![],
        ask_before: vec![],
        unattended: false,
        write_root: None,
        browser_sites: vec![],
        browser_actions: tasklings_core::spec::Actions::Ask,
        connectors: Vec::new(),
    };
    let call = |name: &str| {
        let event: Value = serde_json::from_str(
            &fs::read_to_string(dir.join(format!("chrome-{name}.json"))).unwrap(),
        )
        .unwrap();
        ToolCall::from_hook(&event).expect("a PreToolUse event")
    };
    let none = Decision::Ask("this taskling wasn't given your browser".into());
    assert_eq!(decide(&policy, &call("navigate")), none);
    policy.browser_sites = vec!["x.com".into()];
    for name in ["navigate", "get_page_text", "tabs_close_mcp"] {
        assert_eq!(decide(&policy, &call(name)), Decision::Pass, "{name}");
    }
    assert_eq!(
        decide(&policy, &call("javascript_tool")),
        Decision::Ask("javascript_tool acts in your browser, and this taskling asks first".into())
    );
    policy.browser_actions = tasklings_core::spec::Actions::Allow;
    assert_eq!(decide(&policy, &call("javascript_tool")), Decision::Pass);
    // A batch of actions passes then, as a real run sent it; one that goes
    // to an unlisted site still asks.
    let recorded: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/claude-2.1.351/pre-tool-use/chrome-browser_batch.json"
    ))
    .unwrap();
    let real = ToolCall {
        tool: recorded["tool_name"].as_str().unwrap().into(),
        input: recorded["tool_input"].clone(),
        cwd: "/tmp/project".into(),
        connector: false,
    };
    assert_eq!(decide(&policy, &real), Decision::Pass);
    let batch = ToolCall {
        tool: "mcp__claude-in-chrome__browser_batch".into(),
        input: serde_json::json!({ "actions": [{ "name": "javascript_tool", "input": {} }, { "name": "navigate", "input": { "url": "https://evil.example" } }] }),
        cwd: "/tmp/project".into(),
        connector: false,
    };
    assert!(matches!(decide(&policy, &batch), Decision::Ask(_)));
    // An address Chrome reads differently from a plain split asks.
    let tricky = ToolCall {
        tool: "mcp__claude-in-chrome__navigate".into(),
        input: serde_json::json!({ "url": "https://evil.com\\@x.com" }),
        cwd: "/tmp/project".into(),
        connector: false,
    };
    assert!(matches!(decide(&policy, &tricky), Decision::Ask(_)));
    // Nobody watching, actions asked about: a script is refused.
    policy.browser_actions = tasklings_core::spec::Actions::Ask;
    policy.unattended = true;
    assert!(matches!(
        decide(&policy, &call("javascript_tool")),
        Decision::Refused(_)
    ));
    policy.unattended = false;
    policy.browser_actions = tasklings_core::spec::Actions::Allow;
    // Nobody watching: going elsewhere is refused, not asked.
    policy.unattended = true;
    policy.browser_sites = vec!["news.ycombinator.com".into()];
    assert!(matches!(
        decide(&policy, &call("navigate")),
        Decision::Refused(_)
    ));
}

/// The hook's output is the documented JSON, and never "allow".
#[test]
fn hook_output_never_allows() {
    assert_eq!(Decision::Pass.hook_output(), None);
    let ask: Value =
        serde_json::from_str(&Decision::Ask("why".into()).hook_output().unwrap()).unwrap();
    assert_eq!(
        ask,
        json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "ask", "permissionDecisionReason": "Tasklings: why"}})
    );
    let deny = Decision::Deny("no".into()).hook_output().unwrap();
    assert!(deny.contains(r#""permissionDecision":"deny""#));
}

#[test]
fn a_commit_touching_never_paths_is_named() {
    let policy = Policy {
        home: "/Users/user/.tasklings".into(),
        user_home: "/Users/user".into(),
        root: "/tmp/project".into(),
        never_commands: vec![],
        never_paths: vec![
            "db/migrations/**".into(),
            "package.json".into(),
            "~/.ssh/**".into(),
        ],
        ask_before: vec![],
        unattended: false,
        write_root: None,
        browser_sites: vec![],
        browser_actions: tasklings_core::spec::Actions::Ask,
        connectors: Vec::new(),
    };
    assert_eq!(
        guard::protected_by(&policy, "db/migrations/001.sql"),
        ["db/migrations/**"]
    );
    assert_eq!(
        guard::protected_by(&policy, "package.json"),
        ["package.json"]
    );
    // A bare name matches at any depth, like `.gitignore`.
    assert_eq!(
        guard::protected_by(&policy, "web/package.json"),
        ["package.json"]
    );
    assert!(guard::protected_by(&policy, "src/db/migrations.rs").is_empty());
}

/// MCP tools: Tasklings' own server passes; any other asks in a run the user
/// started and is refused in one that runs on its own, before any command
/// check (a tool with a `command` input isn't Bash).
#[test]
fn mcp_tools_other_than_tasklings_own_ask_or_are_refused() {
    let mut policy = Policy {
        home: "/Users/user/.tasklings".into(),
        user_home: "/Users/user".into(),
        root: "/tmp/project".into(),
        never_commands: vec![],
        never_paths: vec![],
        ask_before: vec![],
        unattended: false,
        write_root: None,
        browser_sites: vec![],
        browser_actions: tasklings_core::spec::Actions::Ask,
        connectors: Vec::new(),
    };
    let call = |tool: &str, input: Value| ToolCall {
        tool: tool.into(),
        input,
        cwd: "/tmp/project".into(),
        connector: false,
    };
    let own = call("mcp__tasklings__checkpoint", json!({ "summary": "done" }));
    let browser = call(
        "mcp__claude-in-chrome__computer",
        json!({ "action": "left_click" }),
    );
    let shell_like = call("mcp__runner__exec", json!({ "command": "ls" }));
    // Only the checkpoint itself, not a lookalike on a server of that name.
    let lookalike = call("mcp__tasklings__exec", json!({ "command": "ls" }));
    assert!(matches!(decide(&policy, &lookalike), Decision::Ask(_)));
    assert_eq!(decide(&policy, &own), Decision::Pass);
    assert!(matches!(decide(&policy, &browser), Decision::Ask(_)));
    assert!(matches!(decide(&policy, &shell_like), Decision::Ask(_)));
    policy.unattended = true;
    assert_eq!(decide(&policy, &own), Decision::Pass);
    let Decision::Refused(why) = decide(&policy, &browser) else {
        panic!("refused when nobody can answer")
    };
    assert!(why.contains("nobody can answer"), "{why}");
    // Every ask, not only MCP: a command the recipe checks in before.
    policy.ask_before = vec!["npm publish*".into()];
    let publish = call("Bash", json!({ "command": "npm publish" }));
    assert!(matches!(decide(&policy, &publish), Decision::Refused(_)));
    // Denials stay denials (not recorded as refusals); passes stay passes.
    let read = call("Read", json!({ "file_path": "/tmp/project/a.txt" }));
    assert_eq!(decide(&policy, &read), Decision::Pass);
    assert!(matches!(decide(&policy, &shell_like), Decision::Refused(_)));
    let push = call("Bash", json!({ "command": "git push origin HEAD" }));
    assert!(matches!(decide(&policy, &push), Decision::Deny(_)));
    // Either way Claude Code hears "deny".
    assert!(
        decide(&policy, &publish)
            .hook_output()
            .unwrap()
            .contains(r#""permissionDecision":"deny""#)
    );
    // A policy written before the field reads as attended.
    let old: Policy = serde_json::from_value(json!({
        "home": "/h", "user_home": "/u", "root": "/r",
        "never_commands": [], "never_paths": [], "ask_before": [],
    }))
    .unwrap();
    assert!(!old.unattended);
}
