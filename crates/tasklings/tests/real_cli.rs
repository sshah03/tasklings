//! Checks against the real Claude Code CLI. They cost a model call, so they
//! run only with `TASKLINGS_REAL_CLI=1`, and they are pinned to the version
//! the fixtures were recorded with: a newer CLI fails here first, so its new
//! behaviour is measured before it is relied on.

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;
use tasklings_core::spec::{Taskling, validate};

const VERSION: &str = "2.1.328";

fn enabled() -> bool {
    if std::env::var("TASKLINGS_REAL_CLI").as_deref() != Ok("1") {
        eprintln!("skipped: set TASKLINGS_REAL_CLI=1 to run against the real claude");
        return false;
    }
    let out = Command::new("claude")
        .arg("--version")
        .output()
        .expect("run claude");
    let version = String::from_utf8_lossy(&out.stdout);
    assert!(
        version.starts_with(VERSION),
        "claude is {version}; these checks are for {VERSION}: re-measure, then update VERSION and fixtures/claude-*"
    );
    true
}

/// Text Claude Code expands when a skill loads (invoked as `/probe alpha
/// beta`), with what it becomes where that's predictable: `validate` must
/// reject each, and each must expand, or the probe isn't working.
const EXPANDS: &[(&str, Option<&str>)] = &[
    ("$ARGUMENTS", Some("alpha beta")),
    ("$0", Some("alpha")),
    ("${CLAUDE_SESSION_ID}", None),
    ("!`echo EXPANDED`", Some("EXPANDED")),
];

/// Text a recipe step might contain: if `validate` accepts it, it must reach
/// the model unchanged.
const CANDIDATES: &[&str] = &[
    "$ARGUMENTS",
    "$0",
    "${CLAUDE_SESSION_ID}",
    "!`echo EXPANDED`",
    "$HOME",
    "${HOME}",
    "$@ $* $#",
    "$CLAUDE_SESSION_ID",
    "$ARGUMENT",
    "@README.md",
    "!!",
    "! `echo SPACED`",
    "{{name}}",
    "%ARGUMENTS%",
    "$(echo SUBSHELL)",
    "`echo BACKTICKS`",
];

fn accepted(text: &str) -> bool {
    let spec = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tasklings-core/tests/compile/greenlight/in/taskling.toml");
    let mut t: Taskling = toml::from_str(&fs::read_to_string(spec).unwrap()).unwrap();
    t.steps = vec![format!("Run it {text}")];
    validate(&t).is_empty()
}

#[test]
fn every_skill_load_expansion_is_rejected_by_validate() {
    if !enabled() {
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("skill-expansions");
    let _ = fs::remove_dir_all(&dir);
    let skill = dir.join(".claude/skills/probe");
    fs::create_dir_all(&skill).unwrap();
    fs::write(dir.join("README.md"), "README CONTENTS\n").unwrap();
    let lines: Vec<String> = CANDIDATES
        .iter()
        .enumerate()
        .map(|(i, c)| format!("L{i}: {c}"))
        .collect();
    fs::write(
        skill.join("SKILL.md"),
        format!(
            "---\nname: probe\ndescription: Repeats some lines.\n---\n\nReply with only the lines between BEGIN and END, exactly as they appear here, one per line, and nothing else.\n\nBEGIN\n{}\nEND\n",
            lines.join("\n")
        ),
    )
    .unwrap();
    let out = Command::new("claude")
        .current_dir(&dir)
        .args([
            "-p",
            "/probe alpha beta",
            "--model",
            "haiku",
            "--output-format",
            "json",
        ])
        // A `!` command needs Bash permission, or the whole skill fails to
        // load (measured on 2.1.327).
        .args(["--setting-sources", "project", "--strict-mcp-config"])
        .args(["--tools", "Bash", "--allowedTools", "Bash(echo:*)"])
        .arg("--no-session-persistence")
        .output()
        .expect("run claude");
    let result: Value = serde_json::from_slice(&out.stdout).expect("claude printed JSON");
    let text = result["result"].as_str().expect("a result");

    let mut wrong = Vec::new();
    for (i, candidate) in CANDIDATES.iter().enumerate() {
        // A missing line is the model's slip, not an expansion: re-run.
        let Some(got) = text
            .lines()
            .find_map(|l| l.trim().strip_prefix(&format!("L{i}: ")))
        else {
            wrong.push(format!(
                "line L{i} ({candidate:?}) is missing from the reply"
            ));
            continue;
        };
        let unchanged = got == *candidate;
        if let Some((_, expected)) = EXPANDS.iter().find(|(c, _)| c == candidate) {
            if accepted(candidate) {
                wrong.push(format!("{candidate:?} expands but validate accepts it"));
            }
            if unchanged || expected.is_some_and(|e| got != e) {
                wrong.push(format!(
                    "control {candidate:?} came back as {got:?}: is the probe working?"
                ));
            }
        } else if accepted(candidate) && !unchanged {
            wrong.push(format!(
                "{candidate:?} is accepted but came back as {got:?}"
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{}\n\nfull reply:\n{text}",
        wrong.join("\n")
    );
}
