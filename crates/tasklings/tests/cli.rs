//! End-to-end tests of the `tasklings` binary. External tools are stub
//! scripts on PATH or named by environment variables, never mocks.

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_tasklings");

fn run(args: &[&str], path: Option<&Path>) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.args(args);
    if let Some(path) = path {
        cmd.env("PATH", path);
    }
    cmd.output().expect("run tasklings")
}

/// `tasklings doctor` with only the tools in `dir`, which is also the
/// user's home: what it says about Codex depends on what's in there.
fn doctor(dir: &Path) -> Output {
    Command::new(BIN)
        .arg("doctor")
        .env("PATH", dir)
        .env("HOME", dir)
        .env_remove("CODEX_HOME")
        .output()
        .expect("run tasklings doctor")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf-8 stdout")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A fresh, empty directory for one test, inside Cargo's target directory.
fn scratch_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn write_script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod script");
}

/// An executable named `name` in `dir` that prints `line`.
fn stub_tool(dir: &Path, name: &str, line: &str) {
    write_script(&dir.join(name), &format!("echo '{line}'"));
}

/// A fake `claude` that writes its arguments, one per line, to the returned file.
fn fake_claude(dir: &Path) -> (PathBuf, PathBuf) {
    let script = dir.join("fake-claude");
    let args = dir.join("claude-args.txt");
    write_script(
        &script,
        &format!(
            "for a in \"$@\"; do echo \"$a\"; done > '{}'\necho \"$TASKLINGS_TERM\" > '{}'",
            args.display(),
            dir.join("claude-term.txt").display()
        ),
    );
    (script, args)
}

fn claude_wrapper(base: &Path, script: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("claude")
        .args(args)
        .env("TASKLINGS_HOME", base)
        .env("TASKLINGS_CLAUDE_BIN", script)
        .output()
        .expect("run tasklings claude")
}

fn core_case(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tasklings-core/tests/compile")
        .join(case)
        .join("in/taskling.toml")
}

fn compile(spec: &Path, home: &Path) -> Output {
    run(
        &[
            "compile",
            spec.to_str().unwrap(),
            "--home",
            home.to_str().unwrap(),
        ],
        None,
    )
}

/// Runs `tasklings hook trace` with `input` on stdin and `base` as TASKLINGS_HOME.
fn hook_trace(base: &Path, input: &[u8]) -> Output {
    let mut child = Command::new(BIN)
        .args(["hook", "trace"])
        .env("TASKLINGS_HOME", base)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn hook");
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().expect("hook output")
}

fn trace_lines(base: &Path, session: &str) -> Vec<Value> {
    let text =
        fs::read_to_string(base.join(format!("traces/{session}.jsonl"))).expect("trace file");
    text.lines()
        .map(|line| serde_json::from_str(line).expect("each line is JSON"))
        .collect()
}

#[test]
fn version_prints_crate_version() {
    let out = run(&["--version"], None);
    assert!(out.status.success());
    assert_eq!(
        stdout(&out),
        format!("tasklings {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn unknown_command_fails_with_hint() {
    let out = run(&["frobnicate"], None);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("unknown command `frobnicate`"));
}

#[test]
fn doctor_reports_every_tool_when_all_present() {
    let dir = scratch_dir("doctor-all");
    stub_tool(&dir, "claude", "2.1.327 (Claude Code)");
    stub_tool(&dir, "codex", "codex-cli 0.166.0");
    stub_tool(&dir, "tmux", "tmux 3.6a");
    stub_tool(&dir, "git", "git version 2.52.0");
    stub_tool(&dir, "gh", "gh version 2.86.0 (2026-01-21)");

    // Codex isn't run before it has sessions.
    let out = doctor(&dir);
    assert!(out.status.success());
    let codex = "ok       codex   installed (no Codex sessions yet)\n";
    assert!(stdout(&out).contains(codex), "{}", stdout(&out));

    fs::create_dir_all(dir.join(".codex/sessions")).unwrap();
    let out = doctor(&dir);
    assert!(out.status.success());
    assert_eq!(
        stdout(&out),
        "\
ok       claude  2.1.327 (Claude Code)
ok       codex   codex-cli 0.166.0
ok       tmux    tmux 3.6a
ok       git     git version 2.52.0
ok       gh      gh version 2.86.0 (2026-01-21)

Ready.
"
    );
}

#[test]
fn doctor_fails_when_a_required_tool_is_missing() {
    let dir = scratch_dir("doctor-missing");
    stub_tool(&dir, "claude", "2.1.327 (Claude Code)");
    stub_tool(&dir, "git", "git version 2.52.0");

    let out = doctor(&dir);
    assert!(!out.status.success());
    assert_eq!(
        stdout(&out),
        "\
ok       claude  2.1.327 (Claude Code)
missing  codex   optional: used to bring in Codex sessions
missing  tmux    required
ok       git     git version 2.52.0
missing  gh      optional: needed for tasklings that work with GitHub

Install the missing required tools, then run `tasklings doctor` again.
"
    );
}

#[test]
fn doctor_counts_a_tool_that_hangs_as_missing() {
    let dir = scratch_dir("doctor-hangs");
    write_script(&dir.join("claude"), "exec /bin/sleep 60");
    stub_tool(&dir, "tmux", "tmux 3.6a");
    stub_tool(&dir, "git", "git version 2.52.0");
    let started = std::time::Instant::now();
    let out = doctor(&dir);
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    assert!(
        stdout(&out).starts_with("missing  claude  required\n"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn compile_writes_skill_files_under_home() {
    let home = scratch_dir("compile-home");
    let spec = core_case("greenlight");
    let out = compile(&spec, &home);
    assert!(out.status.success(), "{}", stderr(&out));

    let text = fs::read_to_string(home.join(".claude/skills/greenlight/SKILL.md")).unwrap();
    assert!(text.starts_with("---\nname: \"greenlight\"\n"), "{text}");
    assert!(home.join(".claude/skills/greenlight/.tasklings").exists());
    assert!(
        stdout(&out).contains("Bash(git:*)"),
        "reports the dropped tool"
    );

    // Compiling again overwrites the folder Tasklings owns.
    assert!(compile(&spec, &home).status.success());
}

#[test]
fn compile_refuses_to_overwrite_a_hand_written_skill() {
    let home = scratch_dir("compile-refuse");
    let mine = home.join(".claude/skills/greenlight");
    fs::create_dir_all(&mine).unwrap();
    fs::write(mine.join("SKILL.md"), "my own skill\n").unwrap();

    let out = compile(&core_case("greenlight"), &home);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("wasn't created by Tasklings"));
    assert_eq!(
        fs::read_to_string(mine.join("SKILL.md")).unwrap(),
        "my own skill\n"
    );
}

#[test]
fn compile_lists_every_problem_in_a_bad_spec() {
    let home = scratch_dir("compile-bad");
    let out = compile(&core_case("invalid"), &home);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("has problems:"), "{err}");
    assert!(err.contains("description is empty"), "{err}");
    assert!(!home.join(".claude").exists(), "nothing written");
}

#[test]
fn hook_trace_stores_recorded_claude_events_unchanged() {
    let base = scratch_dir("hook-fixtures");
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude-2.1.327/hooks");
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    assert_eq!(files.len(), 10);

    let mut payloads = Vec::new();
    for file in &files {
        let input = fs::read(file).unwrap();
        let out = hook_trace(&base, &input);
        assert!(out.status.success(), "{}", file.display());
        assert!(out.stdout.is_empty(), "hook must print nothing to stdout");
        assert!(out.stderr.is_empty(), "hook must print nothing to stderr");
        payloads.push(serde_json::from_slice::<Value>(&input).unwrap());
    }

    let session = payloads[0]["session_id"].as_str().unwrap();
    let lines = trace_lines(&base, session);
    assert_eq!(lines.len(), payloads.len());
    for (line, payload) in lines.iter().zip(&payloads) {
        assert_eq!(line["v"], 1);
        assert!(line["ts_ms"].as_u64().unwrap() > 0);
        // Nothing in a real session's events looks secret, so redaction must
        // leave them exactly as Claude Code sent them.
        assert_eq!(&line["event"], payload);
    }
}

#[test]
fn hook_trace_redacts_secrets_and_caps_long_output() {
    let base = scratch_dir("hook-redact");
    let input = json!({
        "session_id": "s1",
        "hook_event_name": "PostToolUse",
        "tool_input": { "password": "hunter2hunter2" },
        "tool_response": {
            "stdout": "GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789 done",
            "stderr": "x".repeat(10_000),
        }
    });
    assert!(
        hook_trace(&base, input.to_string().as_bytes())
            .status
            .success()
    );

    let event = &trace_lines(&base, "s1")[0]["event"];
    assert_eq!(event["tool_input"]["password"], "[redacted:field]");
    let stdout = event["tool_response"]["stdout"].as_str().unwrap();
    assert!(
        !stdout.contains("ghp_") && stdout.contains("[redacted:"),
        "{stdout}"
    );
    let stderr = event["tool_response"]["stderr"].as_str().unwrap();
    assert!(stderr.ends_with("…[truncated 6000 chars]"));
}

#[test]
fn hook_trace_never_fails_or_prints_on_bad_input() {
    let base = scratch_dir("hook-bad");
    for input in [
        &b"not json"[..],
        b"",
        b"{\"session_id\": \"../../etc/passwd\"}",
    ] {
        let out = hook_trace(&base, input);
        assert!(out.status.success());
        assert!(out.stdout.is_empty() && out.stderr.is_empty());
    }
    // Unreadable input and the path-like session ID both land in `unknown`.
    let lines = trace_lines(&base, "unknown");
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["unreadable"]["bytes"], 8);
    assert_eq!(lines[2]["event"]["session_id"], "../../etc/passwd");
}

#[test]
fn concurrent_hooks_never_interleave_lines() {
    let base = scratch_dir("hook-concurrent");
    let processes = 50;
    let per_process = 4;
    let filler = "y".repeat(3_000);
    let workers: Vec<_> = (0..processes)
        .map(|p| {
            let base = base.clone();
            let filler = filler.clone();
            std::thread::spawn(move || {
                for i in 0..per_process {
                    let input = json!({
                        "session_id": "busy",
                        "hook_event_name": "PostToolUse",
                        "tool_response": { "stdout": format!("{p}-{i} {filler}") },
                    });
                    assert!(
                        hook_trace(&base, input.to_string().as_bytes())
                            .status
                            .success()
                    );
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(trace_lines(&base, "busy").len(), processes * per_process);
}

#[test]
fn claude_wrapper_installs_hooks_and_passes_a_session_id() {
    let base = scratch_dir("claude-wrapper");
    let (script, args_file) = fake_claude(&base);
    let out = claude_wrapper(&base, &script, &["-p", "hello there"]);
    assert!(out.status.success(), "{}", stderr(&out));

    let args: Vec<String> = fs::read_to_string(&args_file)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(args[0], "--session-id");
    assert_eq!(args[1].len(), 36);
    assert_eq!(args[2], "--settings");
    assert_eq!(args[4..], ["-p", "hello there"]);
    assert!(stderr(&out).contains(&args[1]));

    let settings: Value = serde_json::from_str(&fs::read_to_string(&args[3]).unwrap()).unwrap();
    let command = settings["hooks"]["PostToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert_eq!(
        command,
        format!("'{}' hook trace", base.join("bin/tasklings").display())
    );

    // The trace starts with a launch line saying nobody can answer prompts.
    let launch = &trace_lines(&base, &args[1])[0];
    assert_eq!(launch["launch"], json!({ "headless": true }));
    // Claude, and so every hook, runs with the terminal's ID.
    let term = fs::read_to_string(base.join("claude-term.txt")).unwrap();
    assert_eq!(term.trim(), args[1]);
}

#[test]
fn claude_wrapper_replaces_a_stale_binary_link() {
    let base = scratch_dir("claude-stale-link");
    fs::create_dir_all(base.join("bin")).unwrap();
    std::os::unix::fs::symlink("/nonexistent/tasklings", base.join("bin/tasklings")).unwrap();

    let (script, _) = fake_claude(&base);
    assert!(
        claude_wrapper(&base, &script, &["-p", "hi"])
            .status
            .success()
    );
    let target = fs::read_link(base.join("bin/tasklings")).unwrap();
    assert_eq!(target, fs::canonicalize(BIN).unwrap());
}

#[test]
fn claude_wrapper_leaves_session_choice_to_resume() {
    let base = scratch_dir("claude-resume");
    let (script, args_file) = fake_claude(&base);
    assert!(
        claude_wrapper(&base, &script, &["--resume", RECORDED_SESSION])
            .status
            .success()
    );
    let args = fs::read_to_string(&args_file).unwrap();
    assert!(!args.contains("--session-id"), "{args}");
    assert!(
        args.contains(&format!("--resume\n{RECORDED_SESSION}")),
        "{args}"
    );
    // An interactive resume is marked on the resumed session's trace.
    let launch = &trace_lines(&base, RECORDED_SESSION)[0];
    assert_eq!(launch["launch"], json!({ "headless": false }));
}

#[test]
fn claude_wrapper_passes_subcommands_through_untouched() {
    let base = scratch_dir("claude-subcommand");
    let (script, args_file) = fake_claude(&base);
    let out = claude_wrapper(&base, &script, &["mcp", "list"]);
    assert!(out.status.success());
    assert_eq!(fs::read_to_string(&args_file).unwrap(), "mcp\nlist\n");
    assert!(!stderr(&out).contains("recording"));
}

#[test]
fn claude_wrapper_refuses_a_second_settings_file() {
    let base = scratch_dir("claude-settings");
    let (script, args_file) = fake_claude(&base);
    let out = claude_wrapper(&base, &script, &["--settings", "mine.json"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("adds its own --settings"));
    assert!(!args_file.exists(), "claude was not started");
}

#[test]
fn trace_ls_and_show_read_back_a_recorded_session() {
    let base = scratch_dir("trace-show");
    let empty = Command::new(BIN)
        .args(["trace", "ls"])
        .env("TASKLINGS_HOME", &base)
        .output()
        .unwrap();
    assert!(stdout(&empty).starts_with("No traces yet"));

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude-2.1.327/hooks");
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    for file in &files {
        assert!(hook_trace(&base, &fs::read(file).unwrap()).status.success());
    }
    let session = "fc7b67f3-c2f6-4d55-9bde-87d0357aad2b";

    let ls = Command::new(BIN)
        .args(["trace", "ls"])
        .env("TASKLINGS_HOME", &base)
        .output()
        .unwrap();
    let ls = stdout(&ls);
    assert!(
        ls.contains(session) && ls.contains("1 turn   Do exactly these steps"),
        "{ls}"
    );

    let show = Command::new(BIN)
        .args(["trace", "show", session])
        .env("TASKLINGS_HOME", &base)
        .output()
        .unwrap();
    assert!(show.status.success(), "{}", stderr(&show));
    let text = stdout(&show);
    assert!(text.contains("  ok          Bash   echo hello"), "{text}");
    assert!(text.contains("Corrections: none"), "{text}");

    let missing = Command::new(BIN)
        .args(["trace", "show", "nope"])
        .env("TASKLINGS_HOME", &base)
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(stderr(&missing).contains("no trace for `nope`"));
}

const RECORDED_SESSION: &str = "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5";

/// A Tasklings home holding the recorded fix-on-branch session, and a fake
/// `claude` that saves call N's stdin and arguments as `prompt-N.txt` and
/// `args-N.bin`, then prints `responses[N - 1]`.
fn distill_setup(test: &str, responses: &[String]) -> (PathBuf, PathBuf) {
    let base = scratch_dir(test);
    let trace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tasklings-core/tests/trace/fix-on-branch/trace.jsonl");
    fs::create_dir_all(base.join("traces")).unwrap();
    fs::copy(trace, base.join(format!("traces/{RECORDED_SESSION}.jsonl"))).unwrap();
    for (i, response) in responses.iter().enumerate() {
        fs::write(base.join(format!("response-{}.json", i + 1)), response).unwrap();
    }
    let script = base.join("fake-claude");
    write_script(
        &script,
        &format!(
            "[ \"$1\" = --version ] && {{ echo '2.1.327 (Claude Code)'; exit 0; }}\n\
             cd_to='{dir}'\n\
             pwd > \"$cd_to/cwd.txt\"\n\
             cd \"$cd_to\"\n\
             n=$(($(cat count 2>/dev/null || echo 0) + 1)); echo $n > count\n\
             cat > prompt-$n.txt\n\
             printf '%s\\0' \"$@\" > args-$n.bin\n\
             cat response-$n.json",
            dir = base.display()
        ),
    );
    (base, script)
}

fn distill(base: &Path, script: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("distill")
        .arg(RECORDED_SESSION)
        .args(args)
        .env("TASKLINGS_HOME", base)
        .env("TASKLINGS_CLAUDE_BIN", script)
        .output()
        .expect("run tasklings distill")
}

fn recorded(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/claude-2.1.327/print-json")
        .join(name);
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn recorded_pass1() -> Value {
    recorded("pass1-draft.json")
}

/// Compares `actual` with the golden file `tests/distill/<name>`, or
/// rewrites it when `SNAPSHOTS=overwrite`.
fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/distill")
        .join(name);
    if std::env::var("SNAPSHOTS").as_deref() == Ok("overwrite") {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, actual).unwrap();
    }
    let expected = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        actual == expected,
        "{name} changed; run with SNAPSHOTS=overwrite and review the diff:\n{actual}"
    );
}

fn claude_args(base: &Path) -> Vec<String> {
    let bytes = fs::read(base.join("args-1.bin")).expect("claude was started");
    String::from_utf8(bytes)
        .unwrap()
        .split_terminator('\0')
        .map(String::from)
        .collect()
}

#[test]
fn a_failing_claude_says_why() {
    let (base, _) = distill_setup("distill-fails", &[]);
    let script = base.join("old-claude");
    write_script(
        &script,
        "echo \"error: unknown option '--restricted'\" >&2\nexit 1",
    );
    let out = distill(&base, &script, &[]);
    assert!(!out.status.success());
    assert!(
        stderr(&out)
            .contains("claude exited with exit status: 1: error: unknown option '--restricted'"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn distill_replays_a_recorded_pass_one() {
    let recorded = recorded_pass1();
    let (base, script) = distill_setup("distill-replay", &[recorded.to_string()]);
    let out = distill(&base, &script, &["--describe", "Land fixes my way"]);
    assert!(out.status.success(), "{}", stderr(&out));

    let printed: tasklings_core::distill::Draft = serde_json::from_str(&stdout(&out)).unwrap();
    let expected: tasklings_core::distill::Draft =
        serde_json::from_value(recorded["structured_output"].clone()).unwrap();
    assert_eq!(printed, expected);
    let saved = fs::read_to_string(base.join(format!("drafts/{RECORDED_SESSION}/pass1.json")));
    assert_eq!(saved.unwrap(), stdout(&out));

    let args = claude_args(&base);
    for flag in [
        "-p",
        "--restricted",
        "--safe-mode",
        "--strict-mcp-config",
        "--no-session-persistence",
    ] {
        assert!(args.iter().any(|a| a == flag), "{flag} in {args:?}");
    }
    let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
    // The recorded project (/tmp/demo) is gone, so the distiller gets no
    // file tools and runs in the session's drafts folder.
    assert_eq!(after("--tools"), "");
    let ran_in = fs::read_to_string(base.join("cwd.txt")).unwrap();
    assert!(
        ran_in
            .trim_end()
            .ends_with(&format!("drafts/{RECORDED_SESSION}")),
        "{ran_in}"
    );
    assert_eq!(after("--permission-prompts"), "none");
    assert_eq!(after("--output-format"), "json");
    assert_eq!(
        after("--json-schema"),
        tasklings_core::distill::DRAFT_SCHEMA
    );
    assert!(!args.iter().any(|a| a == "--resume"), "{args:?}");

    // The prompt is a golden file, so prompt changes show up in review.
    golden(
        "pass1-prompt.txt",
        &fs::read_to_string(base.join("prompt-1.txt")).unwrap(),
    );
}

#[test]
fn distill_reads_the_project_only_when_it_still_exists() {
    let (base, script) = distill_setup("distill-project", &[recorded_pass1().to_string()]);
    let project = base.join("project");
    fs::create_dir_all(&project).unwrap();
    let trace = base.join(format!("traces/{RECORDED_SESSION}.jsonl"));
    let text = fs::read_to_string(&trace).unwrap();
    fs::write(
        &trace,
        text.replace("/tmp/demo", &project.display().to_string()),
    )
    .unwrap();

    let out = distill(&base, &script, &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let args = claude_args(&base);
    let tools = args.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(args[tools + 1], "Read,Grep,Glob");
    let ran_in = fs::read_to_string(base.join("cwd.txt")).unwrap();
    assert_eq!(
        ran_in.trim_end(),
        fs::canonicalize(&project).unwrap().display().to_string()
    );
}

#[test]
fn distill_rejects_citations_outside_the_selected_turns() {
    // The recorded draft cites turn 1, which --from 2 leaves out.
    let (base, script) = distill_setup(
        "distill-range",
        &[recorded_pass1().to_string(), recorded_pass1().to_string()],
    );
    let out = distill(&base, &script, &["--from", "2"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("cites turn 1"), "{}", stderr(&out));
    let prompt = fs::read_to_string(base.join("prompt-1.txt")).unwrap();
    assert!(prompt.contains("Turns 2 to 2 of 2"), "{prompt}");
    assert!(!prompt.contains("## Turn 1"), "{prompt}");
}

#[test]
fn distill_rejects_drafts_that_cite_turns_outside_the_session() {
    let mut response = recorded_pass1();
    response["structured_output"]["steps"][0]["turns"] = json!([7]);
    response["structured_output"]["steps"][1]["turns"] = json!([7]);
    let (base, script) = distill_setup(
        "distill-reject",
        &[response.to_string(), response.to_string()],
    );
    let out = distill(&base, &script, &[]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("steps cites turn 7"), "{err}");
    // Each problem once.
    assert_eq!(err.matches("  - steps cites turn 7").count(), 1, "{err}");
    let dir = base.join(format!("drafts/{RECORDED_SESSION}"));
    assert!(dir.join("pass1.rejected.json").is_file());
    assert!(!dir.join("pass1.json").exists());
    // Asked again once, told what was wrong; then it gave up.
    assert_eq!(fs::read_to_string(base.join("count")).unwrap().trim(), "2");
    let again = fs::read_to_string(base.join("prompt-2.txt")).unwrap();
    assert!(
        again.contains("## Your last answer had problems\n\n- steps cites turn 7"),
        "{again}"
    );
}

#[test]
fn distill_asks_again_once_when_a_draft_has_problems() {
    let mut bad = recorded_pass1();
    bad["structured_output"]["steps"][0]["turns"] = json!([7]);
    let (base, script) = distill_setup(
        "distill-again",
        &[bad.to_string(), recorded_pass1().to_string()],
    );
    let out = distill(&base, &script, &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("pass 1 again: steps cites turn 7"),
        "{}",
        stderr(&out)
    );
    let dir = base.join(format!("drafts/{RECORDED_SESSION}"));
    assert!(dir.join("pass1.json").is_file());
}

#[test]
fn distill_reports_claude_failures_and_bad_ranges() {
    let failed = json!({"type": "result", "subtype": "error_max_turns", "is_error": true,
        "result": "ran out of turns"});
    let (base, script) = distill_setup("distill-failed", &[failed.to_string()]);
    let out = distill(&base, &script, &[]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("claude failed"), "{}", stderr(&out));

    let out = distill(&base, &script, &["--from", "2", "--to", "5"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("turns 2 to 5 aren't in the session"),
        "{}",
        stderr(&out)
    );
}

/// The answers given in the recorded hatch: check in before pushing, use the
/// repo's test runner, accept the recommended "done", a "never", and a name.
const RECORDED_ANSWERS: &str =
    "2\n2\n\nnever force-push, and don't touch anything under migrations/\nfix-tests\n";

fn hatch(base: &Path, script: &Path, home: &Path, answers: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(["hatch", RECORDED_SESSION, "--describe", "Land fixes my way"])
        // Skills install into $HOME: a temporary one, never the real one.
        .env("HOME", home)
        .env("TASKLINGS_HOME", base)
        .env("TASKLINGS_CLAUDE_BIN", script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tasklings hatch");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(answers.as_bytes())
        .unwrap();
    let out = child.wait_with_output().expect("hatch output");
    // `hatch` runs through the daemon it started; stop it.
    Command::new(BIN)
        .arg("stop")
        .env("HOME", home)
        .env("TASKLINGS_HOME", base)
        .output()
        .expect("stop the daemon");
    out
}

/// The one hatch attempt's directory under `drafts/`.
fn attempt_dir(base: &Path) -> PathBuf {
    let attempts: Vec<PathBuf> = fs::read_dir(base.join("drafts"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("hatch.json").is_file())
        .collect();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    attempts.into_iter().next().unwrap()
}

fn recorded_hatch() -> Vec<String> {
    [
        "pass1-draft.json",
        "pass2-questions.json",
        "pass3-final.json",
    ]
    .map(|name| recorded(name).to_string())
    .to_vec()
}

#[test]
fn hatch_replays_a_recorded_session_to_an_installed_skill() {
    let (base, script) = distill_setup("hatch-replay", &recorded_hatch());
    let home = base.join("home");
    let out = hatch(&base, &script, &home, RECORDED_ANSWERS);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("Question 3 of 3 · Done"), "{text}");
    assert!(text.contains("Hatched fix-tests."), "{text}");
    // The final policy is shown before the name is asked for.
    let policy = text.find("Final recipe:").expect("policy shown");
    assert!(
        policy < text.find("Name it [").expect("name asked"),
        "{text}"
    );
    assert!(
        text.contains("Run it in Claude Code with /fix-tests"),
        "{text}"
    );

    golden(
        "pass2-prompt.txt",
        &fs::read_to_string(base.join("prompt-2.txt")).unwrap(),
    );
    golden(
        "pass3-prompt.txt",
        &fs::read_to_string(base.join("prompt-3.txt")).unwrap(),
    );
    let spec = base.join("tasklings/fix-tests/taskling.toml");
    golden("hatch-taskling.toml", &fs::read_to_string(&spec).unwrap());

    // The saved spec compiles to the same skill hatch installed.
    let skill = fs::read_to_string(home.join(".claude/skills/fix-tests/SKILL.md")).unwrap();
    let again = base.join("again");
    assert!(compile(&spec, &again).status.success());
    let recompiled = fs::read_to_string(again.join(".claude/skills/fix-tests/SKILL.md"));
    assert_eq!(recompiled.unwrap(), skill);
    assert!(skill.contains("Never run `git push --force*`"), "{skill}");

    // The attempt keeps every step, and where the taskling came from is saved.
    let attempt = attempt_dir(&base);
    for file in [
        "hatch.json",
        "pass1.json",
        "pass2.json",
        "interview.json",
        "pass3.json",
        "installed.json",
    ] {
        assert!(attempt.join(file).is_file(), "{file}");
    }
    let source = fs::read_to_string(base.join("tasklings/fix-tests/source.json")).unwrap();
    let source: Value = serde_json::from_str(&source).unwrap();
    assert_eq!(source["session"], RECORDED_SESSION);
    assert!(source["draft"]["steps"][0]["turns"].is_array());
}

#[test]
fn hatch_installs_nothing_when_the_interview_is_cut_short() {
    let (base, script) = distill_setup("hatch-cut-short", &recorded_hatch());
    let home = base.join("home");
    let out = hatch(&base, &script, &home, "2\n");
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("nothing was hatched"),
        "{}",
        stderr(&out)
    );
    // No skill installed. (HOME itself may exist: the daemon's tool check
    // runs `codex --version`, which makes `~/.codex/tmp`.)
    assert!(!home.join(".claude").exists());
    assert!(!base.join("tasklings").exists());
    let calls = fs::read_to_string(base.join("count")).unwrap();
    assert_eq!(calls.trim(), "2", "pass 3 never ran");
    // The attempt waits at the interview, ready to pick up again.
    assert!(attempt_dir(&base).join("pass2.json").is_file());
    assert!(!attempt_dir(&base).join("interview.json").exists());
}

#[test]
fn hatch_will_not_reuse_a_name() {
    let (base, script) = distill_setup("hatch-name-taken", &recorded_hatch());
    let home = base.join("home");
    fs::create_dir_all(home.join(".claude/skills/fix-tests")).unwrap();
    let answers = RECORDED_ANSWERS.replace("fix-tests\n", "fix-tests\nfix-tests-2\n");
    let out = hatch(&base, &script, &home, &answers);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("already a taskling or skill called fix-tests"));
    assert!(base.join("tasklings/fix-tests-2/taskling.toml").is_file());
    assert!(home.join(".claude/skills/fix-tests-2/SKILL.md").is_file());
}

/// Runs `sh -c <command>` with `input` on stdin, as Claude Code runs a hook.
fn hook_shell(command: &str, input: &[u8]) -> Output {
    let mut child = Command::new("sh")
        .args(["-c", command])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sh");
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().expect("hook output")
}

#[test]
fn guard_denies_asks_passes_and_fails_closed() {
    let dir = scratch_dir("guard");
    let policy = dir.join("policy.json");
    fs::write(
        &policy,
        json!({
            "home": "/Users/user/.tasklings", "user_home": "/Users/user", "root": "/tmp/project",
            "never_commands": [], "never_paths": ["out.txt"], "ask_before": ["echo*"],
        })
        .to_string(),
    )
    .unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude-2.1.327");
    let registered = format!("'{BIN}' guard '{}' || exit 2", policy.display());
    let decision = |out: &Output| -> Value {
        assert_eq!(out.status.code(), Some(0), "{}", stderr(out));
        serde_json::from_str::<Value>(&stdout(out)).expect("one JSON object")["hookSpecificOutput"]
            ["permissionDecision"]
            .clone()
    };

    // A recorded Write from a subagent, into a protected path.
    let write = fs::read(fixtures.join("pre-tool-use/Write-in-subagent.json")).unwrap();
    assert_eq!(decision(&hook_shell(&registered, &write)), "deny");
    // A recorded Bash call that needs the user first.
    let bash = fs::read(fixtures.join("hooks/03-PreToolUse-Bash.json")).unwrap();
    assert_eq!(decision(&hook_shell(&registered, &bash)), "ask");
    // Another MCP server's tool: a run is given none, so it asks.
    let mcp = fs::read(fixtures.join("pre-tool-use/mcp.json")).unwrap();
    assert_eq!(decision(&hook_shell(&registered, &mcp)), "ask");
    // Anything else passes silently: Claude Code's own rules decide.
    let read = fs::read(fixtures.join("hooks/05-PreToolUse-Read.json")).unwrap();
    let passed = hook_shell(&registered, &read);
    assert_eq!(
        (passed.status.code(), stdout(&passed)),
        (Some(0), String::new())
    );
    // Input it can't read is asked about, never allowed.
    assert_eq!(decision(&hook_shell(&registered, b"not json")), "ask");

    // A run nobody watches: the same ask is refused, and the refusal is
    // written into that session's trace in the policy's Tasklings home. The
    // pane has no TASKLINGS_HOME, so the default home must not get it.
    let unattended = dir.join("unattended.json");
    let tl_home = dir.join("tl");
    let mut p: Value = serde_json::from_str(&fs::read_to_string(&policy).unwrap()).unwrap();
    p["unattended"] = json!(true);
    p["home"] = json!(tl_home);
    fs::write(&unattended, p.to_string()).unwrap();
    let user_home = dir.join("user");
    let alone = format!(
        "unset TASKLINGS_HOME; HOME='{}' '{BIN}' guard '{}' || exit 2",
        user_home.display(),
        unattended.display()
    );
    assert_eq!(decision(&hook_shell(&alone, &bash)), "deny");
    let trace =
        fs::read_to_string(tl_home.join("traces/fc7b67f3-c2f6-4d55-9bde-87d0357aad2b.jsonl"))
            .unwrap();
    let line: Value = serde_json::from_str(trace.trim()).unwrap();
    assert_eq!(line["refused"]["what"], "Bash: echo hello", "{trace}");
    assert!(
        line["refused"]["reason"]
            .as_str()
            .unwrap()
            .contains("nobody can answer")
    );
    // A deny that isn't for want of an answer isn't recorded as one.
    assert_eq!(decision(&hook_shell(&alone, &write)), "deny");
    assert_eq!(
        fs::read_to_string(tl_home.join("traces/fc7b67f3-c2f6-4d55-9bde-87d0357aad2b.jsonl"))
            .unwrap(),
        trace
    );
    assert_eq!(fs::read_dir(tl_home.join("traces")).unwrap().count(), 1);
    assert!(!user_home.join(".tasklings").exists());

    // A broken policy, or a missing binary, blocks (exit 2).
    let missing = format!(
        "'{BIN}' guard '{}' || exit 2",
        dir.join("nope.json").display()
    );
    let out = hook_shell(&missing, &mcp);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("nope.json"));
    let gone = format!(
        "'{}' guard '{}' || exit 2",
        dir.join("no-binary").display(),
        policy.display()
    );
    assert_eq!(hook_shell(&gone, &mcp).status.code(), Some(2));
}
