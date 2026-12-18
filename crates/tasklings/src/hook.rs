//! Hooks that agent CLIs call on every event. They run before any argument
//! parsing or runtime setup, so they start fast.
//!
//! `hook trace` fails open: it never blocks a session, never prints (output
//! from some hooks is injected into the agent's context), and always exits 0.
//!
//! `guard` fails closed: any error or panic exits 2, which Claude Code treats
//! as a block (it is registered as `'<bin>' guard '<policy>' || exit 2`, so a
//! missing binary blocks too). Input it can't read becomes "ask", never
//! "allow".
//!
//! Both rely on panics unwinding; never set `panic = "abort"` in a profile.

use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tasklings_core::guard::{self, Decision, Policy, ToolCall, decide};
use tasklings_core::trace;

use crate::store;

/// Claude Code events the trace hook subscribes to, and whether each takes a
/// tool matcher.
pub const TRACE_EVENTS: &[(&str, bool)] = &[
    ("SessionStart", false),
    ("UserPromptSubmit", false),
    ("PreToolUse", true),
    ("PostToolUse", true),
    ("PostToolUseFailure", true),
    ("PermissionRequest", true),
    ("PermissionDenied", true),
    ("PreCompact", false),
    ("Stop", false),
    ("SessionEnd", false),
];

/// Hook input is read up to this size. Anything bigger is recorded as
/// unreadable, with its size, rather than parsed.
const STDIN_LIMIT: usize = 8 * 1024 * 1024;

/// Entry point for `tasklings hook <name>`.
pub fn main(name: Option<OsString>) -> ExitCode {
    match name.as_deref().and_then(|n| n.to_str()) {
        Some("trace") => trace_main(),
        // Unknown hooks do nothing: a hook must never break the agent.
        _ => ExitCode::SUCCESS,
    }
}

/// Entry point for `tasklings guard <policy.json>`, a run's `PreToolUse`
/// hook. Prints a decision (or nothing, to pass) and exits 0, or exits 2.
pub fn guard_main(policy: Option<OsString>) -> ExitCode {
    std::panic::set_hook(Box::new(|info| eprintln!("tasklings guard: {info}")));
    match std::panic::catch_unwind(|| guard(policy)) {
        Ok(Ok(Some(output))) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Ok(Ok(None)) => ExitCode::SUCCESS,
        Ok(Err(err)) => {
            eprintln!("tasklings guard: {err:#}");
            ExitCode::from(2)
        }
        Err(_) => ExitCode::from(2),
    }
}

fn guard(policy: Option<OsString>) -> anyhow::Result<Option<String>> {
    use anyhow::Context;
    let path = policy.context("usage: tasklings guard <policy.json>")?;
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("reading {}", Path::new(&path).display()))?;
    let policy: Policy = serde_json::from_str(&text).context("the run's policy isn't valid")?;
    let mut input = Vec::new();
    std::io::stdin()
        .take(STDIN_LIMIT as u64 + 1)
        .read_to_end(&mut input)?;
    let event = (input.len() <= STDIN_LIMIT)
        .then(|| serde_json::from_slice::<Value>(&input).ok())
        .flatten();
    let call = event.as_ref().and_then(ToolCall::from_hook);
    let decision = match &call {
        Some(call) => decide(&policy, call),
        None => guard::unattended(
            &policy,
            Decision::Ask("couldn't read this tool call".into()),
        ),
    };
    // A refusal goes in the session's trace, so the run isn't judged clean
    // and its checkpoint card lists what was skipped.
    if let Decision::Refused(why) = &decision {
        let what = match &call {
            Some(c) => format!(
                "{}: {}",
                c.tool,
                trace::describe_input(&c.tool, &c.input, Some(&c.cwd))
            ),
            None => "a tool call it couldn't read".to_owned(),
        };
        let session = event
            .as_ref()
            .and_then(|e| e.get("session_id"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after 1970")
            .as_millis() as u64;
        let mut line = trace::refused_line(&what, why, ts_ms);
        line.push('\n');
        // The policy's home, not the environment's: the pane has no
        // TASKLINGS_HOME, so a home other than the default would be missed.
        store::append_trace(Path::new(&policy.home), session, line.as_bytes())?;
    }
    Ok(decision.hook_output())
}

fn trace_main() -> ExitCode {
    let Ok(base) = store::tasklings_home() else {
        return ExitCode::SUCCESS;
    };
    // A panic must not print into the agent's context; note it in the log.
    let log_base = base.clone();
    std::panic::set_hook(Box::new(move |info| {
        store::log_hook_error(&log_base, &format!("trace: {info}"));
    }));
    if let Ok(Err(err)) = std::panic::catch_unwind(|| record(&base)) {
        store::log_hook_error(&base, &format!("trace: {err:#}"));
    }
    ExitCode::SUCCESS
}

fn record(base: &Path) -> anyhow::Result<()> {
    let mut input = Vec::new();
    std::io::stdin()
        .take(STDIN_LIMIT as u64 + 1)
        .read_to_end(&mut input)?;
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after 1970")
        .as_millis() as u64;

    let parsed = (input.len() <= STDIN_LIMIT)
        .then(|| serde_json::from_slice::<Value>(&input).ok())
        .flatten();
    let (session, mut line) = match parsed {
        Some(event) => {
            let session = event
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let term = std::env::var("TASKLINGS_TERM").ok();
            (session, trace::line(event, ts_ms, term.as_deref()))
        }
        None => (
            "unknown".to_owned(),
            trace::unreadable_line(input.len(), ts_ms),
        ),
    };
    line.push('\n');
    store::append_trace(base, &session, line.as_bytes())
}
