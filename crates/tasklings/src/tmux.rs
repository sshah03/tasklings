//! Our private tmux server: one per Tasklings home (`-S <home>/tmux.sock`),
//! started with our own config. Terminal sessions live here, so they outlive
//! the daemon, and tmux redraws on attach, so the daemon keeps no
//! terminal state.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::store;

/// Our tmux config. Status bar off (the app draws its own chrome), no Esc
/// delay, truecolor and extended keys for Claude Code's UI, passthrough for
/// its OSC sequences, focus events (Claude Code asks for them), and the
/// window follows the most recently used client.
///
/// The mouse is tmux's: without it, the terminal turns the wheel into ↑ and
/// ↓, which Claude Code reads as its prompt history. The wheel scrolls the
/// pane's history instead; a drag selects and copies to the clipboard on
/// release (`pbcopy`; the app is macOS only), and right-click does nothing,
/// as tmux's own menu means nothing here.
const CONF: &str = "\
set -g status off
set -sg escape-time 0
set -g default-terminal \"tmux-256color\"
set -as terminal-features \",xterm-256color:RGB\"
set -s extended-keys on
set -g allow-passthrough on
set -g focus-events on
set -g history-limit 50000
set -g window-size latest
set -g mouse on
set -s copy-command pbcopy
unbind -n MouseDown3Pane
unbind -n M-MouseDown3Pane
";

/// Size a session starts at before any client attaches.
const INITIAL_SIZE: (u16, u16) = (120, 32);

pub struct Tmux {
    socket: PathBuf,
    conf: PathBuf,
}

/// A live tmux session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub name: String,
    pub cwd: String,
}

impl Tmux {
    pub fn new(base: &Path) -> Tmux {
        Tmux {
            socket: store::tmux_socket_path(base),
            conf: store::tmux_conf_path(base),
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new("tmux");
        // `-u`: UTF-8 whatever the locale says. An app started from the Dock
        // has none, and tmux would draw `café ── ✓` as `caf_ … _`.
        cmd.arg("-u")
            .arg("-S")
            .arg(&self.socket)
            .arg("-f")
            .arg(&self.conf);
        cmd
    }

    /// Starts a detached session named `name` running `argv` in `cwd`, with
    /// `env` set for it. Writes our config first, in case this starts the
    /// server.
    pub fn new_session(
        &self,
        name: &str,
        cwd: &Path,
        env: &[(String, String)],
        argv: &[&OsStr],
    ) -> anyhow::Result<()> {
        store::write_atomic(&self.conf, CONF)
            .with_context(|| format!("writing {}", self.conf.display()))?;
        // A server started by an older build keeps its old settings: give it
        // ours (no server yet is fine, it reads the file when it starts).
        let mut source = self.command();
        source.arg("source-file").arg(&self.conf);
        let _ = bounded(source);
        let mut cmd = self.command();
        cmd.args(["new-session", "-d", "-s", name, "-c"])
            .arg(cwd)
            .args([
                "-x",
                &INITIAL_SIZE.0.to_string(),
                "-y",
                &INITIAL_SIZE.1.to_string(),
            ]);
        for (key, value) in env {
            cmd.arg("-e").arg(format!("{key}={value}"));
        }
        cmd.arg("--").args(argv);
        run(cmd, "starting a tmux session").map(|_| ())
    }

    /// Ends a session. `false` if there was no such session.
    pub fn kill_session(&self, name: &str) -> anyhow::Result<bool> {
        let mut cmd = self.command();
        cmd.args(["kill-session", "-t", &exact(name)]);
        let out = bounded(cmd)?;
        Ok(out.status.success())
    }

    /// Every live session. None when the server isn't running.
    pub fn live(&self) -> anyhow::Result<Vec<Live>> {
        let mut cmd = self.command();
        cmd.args([
            "list-sessions",
            "-F",
            "#{session_name}\t#{pane_current_path}",
        ]);
        let out = bounded(cmd)?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            if no_server(&err) {
                return Ok(Vec::new());
            }
            bail!("tmux list-sessions failed: {}", err.trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                let (name, cwd) = line.split_once('\t')?;
                Some(Live {
                    name: name.to_owned(),
                    cwd: cwd.to_owned(),
                })
            })
            .collect())
    }

    /// Whether session `name` is running.
    pub fn has(&self, name: &str) -> anyhow::Result<bool> {
        Ok(self.live()?.iter().any(|l| l.name == name))
    }

    /// The program and arguments that attach a terminal to session `name`,
    /// for the CLI (exec'd in place) and for the web terminal (in a PTY).
    pub fn attach_argv(&self, name: &str) -> Vec<OsString> {
        vec![
            "tmux".into(),
            "-u".into(),
            "-S".into(),
            self.socket.clone().into(),
            "-f".into(),
            self.conf.clone().into(),
            "attach-session".into(),
            "-t".into(),
            exact(name).into(),
        ]
    }

    /// The command that attaches this terminal to session `name`.
    pub fn attach(&self, name: &str) -> Command {
        let argv = self.attach_argv(name);
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]);
        cmd
    }
}

/// `=name` makes tmux match the session name exactly, not as a prefix.
fn exact(name: &str) -> String {
    format!("={name}")
}

/// tmux's ways of saying no server is listening on the socket: none
/// running, no socket file, or a socket left by one that's gone. Any other
/// failure to connect (permission denied, say) is an error: a server may be
/// running with sessions that count.
fn no_server(stderr: &str) -> bool {
    stderr.contains("no server running")
        || (stderr.contains("error connecting to")
            && (stderr.contains("No such file or directory")
                || stderr.contains("Connection refused")))
}

/// How long one tmux command may take: it answers at once when it works,
/// and the daemon's loop waits on it (every tick lists sessions).
const TMUX_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);
/// The most of a tmux command's output kept.
const OUTPUT_CAP: usize = 1024 * 1024;

/// Runs a tmux command within `TMUX_LIMIT`: a wedged server costs the loop
/// seconds, never the rest of its life.
fn bounded(cmd: Command) -> anyhow::Result<std::process::Output> {
    let (out, _) =
        crate::git::output_within(cmd, TMUX_LIMIT, OUTPUT_CAP).context("running tmux")?;
    Ok(out)
}

fn run(cmd: Command, what: &str) -> anyhow::Result<String> {
    let out = bounded(cmd).with_context(|| format!("{what}: running tmux"))?;
    if !out.status.success() {
        bail!("{what}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::no_server;

    #[test]
    fn only_an_absent_server_reads_as_none() {
        assert!(no_server("no server running on /tmp/t/tmux.sock"));
        assert!(no_server(
            "error connecting to /tmp/t/tmux.sock (No such file or directory)"
        ));
        assert!(no_server(
            "error connecting to /tmp/t/tmux.sock (Connection refused)"
        ));
        assert!(!no_server(
            "error connecting to /tmp/t/tmux.sock (Permission denied)"
        ));
    }
}
