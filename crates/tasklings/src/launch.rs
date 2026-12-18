//! `tasklings claude [args…]`: start Claude Code in the user's own terminal
//! with the trace hook installed and a known session ID.

use std::convert::Infallible;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use serde_json::{Value, json};
use tasklings_core::trace;

use crate::{hook, store};

/// Flags that pick a session themselves; when present, we don't add our own ID.
const SESSION_FLAGS: &[&str] = &["--session-id", "--resume", "-r", "--continue", "-c"];

/// Claude Code subcommands (from `claude --help`, 2.1.327). These aren't
/// sessions, so they run untouched.
const SUBCOMMANDS: &[&str] = &[
    "agents",
    "attach",
    "auth",
    "auto-mode",
    "doctor",
    "gateway",
    "import",
    "install",
    "logs",
    "mcp",
    "plugin",
    "plugins",
    "purge",
    "respawn",
    "rm",
    "setup-token",
    "stop",
    "kill",
    "ultrareview",
    "update",
    "upgrade",
];

/// Variables Claude Code sets in its own children. A daemon started from a
/// Claude Code session inherits them, and a `claude` started in our panes
/// would take itself for a subprocess of that session (it turns transcript
/// saving off, for one). Seen in 2.1.327.
pub const SESSION_MARKERS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "AI_AGENT",
];

/// The `claude` executable: `$TASKLINGS_CLAUDE_BIN`, else `claude` on PATH.
pub fn claude_bin() -> OsString {
    std::env::var_os("TASKLINGS_CLAUDE_BIN")
        .filter(|bin| !bin.is_empty())
        .unwrap_or_else(|| "claude".into())
}

/// Replaces this process with `claude`. Only returns on error.
pub fn exec_claude(args: Vec<OsString>) -> anyhow::Result<Infallible> {
    let mut cmd = Command::new(claude_bin());
    let is_subcommand = args
        .first()
        .and_then(|a| a.to_str())
        .is_some_and(|a| SUBCOMMANDS.contains(&a));
    if is_subcommand {
        cmd.args(args);
        return Err(exec_error(cmd));
    }
    if args.iter().any(|a| is_flag(a, "--settings")) {
        bail!(
            "tasklings claude adds its own --settings to install the trace hook; \
             put your settings in ~/.claude/settings.json instead"
        );
    }

    let base = store::tasklings_home()?;
    // While a daemon runs it owns the hooks' binary link: a launcher from
    // another checkout mustn't repoint hooks under running sessions.
    let link = store::bin_link_path(&base);
    let bin = if crate::daemon::is_running(&base)? && link.exists() {
        link
    } else {
        store::ensure_bin_link(&base)?
    };
    let settings = store::hooks_settings_path(&base);
    store::write_atomic(&settings, &hooks_settings(&bin))
        .with_context(|| format!("writing {}", settings.display()))?;

    let chosen = args
        .iter()
        .any(|a| SESSION_FLAGS.iter().any(|f| is_flag(a, f)));
    let session = if chosen {
        named_session(&args)
    } else {
        let id = new_session_id()?;
        eprintln!(
            "tasklings: recording session {id} to {}",
            store::trace_path(&base, &id).display()
        );
        cmd.arg("--session-id").arg(&id);
        Some(id)
    };
    // `--continue` picks a session we can't name, so it goes unmarked.
    if let Some(id) = session {
        // The terminal's ID, inherited by every hook, so a `/clear` (a new
        // Claude session in the same terminal) still traces to this terminal.
        if std::env::var_os("TASKLINGS_TERM").is_none() {
            cmd.env("TASKLINGS_TERM", &id);
        }
        let headless = args.iter().any(|a| a == "-p" || a == "--print");
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock is after 1970")
            .as_millis() as u64;
        let line = format!("{}\n", trace::launch_line(headless, ts_ms));
        store::append_trace(&base, &id, line.as_bytes())?;
    }
    cmd.arg("--settings").arg(&settings).args(args);
    Err(exec_error(cmd))
}

/// The session ID given with `--session-id` or `--resume`, if it is one.
/// `--resume` also takes a search term, or nothing, and `--fork-session`
/// starts a new session we can't name; none of those get a launch line.
fn named_session(args: &[OsString]) -> Option<String> {
    let args: Vec<&str> = args.iter().filter_map(|a| a.to_str()).collect();
    if args.contains(&"--fork-session") {
        return None;
    }
    for (i, arg) in args.iter().enumerate() {
        for flag in ["--session-id", "--resume", "-r"] {
            let value = if *arg == flag {
                args.get(i + 1).copied()
            } else {
                arg.strip_prefix(flag).and_then(|r| r.strip_prefix('='))
            };
            if let Some(value) = value {
                return is_session_id(value).then(|| value.to_owned());
            }
        }
    }
    None
}

/// A UUID, the only form Claude Code gives session IDs.
fn is_session_id(value: &str) -> bool {
    value.len() == 36
        && value.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn exec_error(mut cmd: Command) -> anyhow::Error {
    let err = cmd.exec();
    anyhow::anyhow!("couldn't start {}: {err}", claude_bin().to_string_lossy())
}

/// `arg` is `flag` or `flag=…`.
fn is_flag(arg: &OsString, flag: &str) -> bool {
    arg.to_str().is_some_and(|a| {
        a == flag
            || a.strip_prefix(flag)
                .is_some_and(|rest| rest.starts_with('='))
    })
}

/// The settings file passed to `claude --settings`: every traced event runs
/// `<bin> hook trace`. Claude Code merges it with the user's own settings.
pub fn hooks_settings(bin: &Path) -> String {
    let command = format!("{} hook trace", shell_quote(&bin.to_string_lossy()));
    let mut text = serde_json::to_string_pretty(&json!({ "hooks": trace_hooks(&command) }))
        .expect("settings JSON serializes");
    text.push('\n');
    text
}

/// The `hooks` settings value that runs `command` on every traced event.
pub fn trace_hooks(command: &str) -> serde_json::Map<String, Value> {
    let mut hooks = serde_json::Map::new();
    for &(event, takes_matcher) in hook::TRACE_EVENTS {
        let mut entry = json!({ "hooks": [{ "type": "command", "command": command }] });
        if takes_matcher {
            entry["matcher"] = Value::from("*");
        }
        hooks.insert(event.to_owned(), json!([entry]));
    }
    hooks
}

/// Single-quotes `s` for `sh`.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A random (version 4) UUID, the form `claude --session-id` requires.
pub fn new_session_id() -> anyhow::Result<String> {
    let mut b = [0u8; 16];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .context("reading /dev/urandom")?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

#[cfg(test)]
mod tests {
    use super::{is_flag, named_session, new_session_id, shell_quote};

    #[test]
    fn session_ids_are_v4_uuids() {
        let id = new_session_id().unwrap();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
        assert_ne!(id, new_session_id().unwrap());
    }

    #[test]
    fn finds_the_session_a_command_names() {
        let args = |list: &[&str]| list.iter().map(|a| a.into()).collect::<Vec<_>>();
        let id = "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5";
        let flag = format!("--session-id={id}");
        assert_eq!(
            named_session(&args(&["-p", "hi", "--resume", id])).as_deref(),
            Some(id)
        );
        assert_eq!(named_session(&args(&[flag.as_str()])).as_deref(), Some(id));
        assert_eq!(named_session(&args(&["--continue"])), None);
        assert_eq!(named_session(&args(&["--resume", "flaky tests"])), None);
        assert_eq!(named_session(&args(&["--resume", "--verbose"])), None);
        assert_eq!(
            named_session(&args(&["--resume", id, "--fork-session"])),
            None
        );
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("/a b/c"), "'/a b/c'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn flags_with_and_without_values() {
        assert!(is_flag(&"--resume".into(), "--resume"));
        assert!(is_flag(&"--resume=abc".into(), "--resume"));
        assert!(!is_flag(&"--resumex".into(), "--resume"));
    }
}
