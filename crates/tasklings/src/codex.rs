//! `codex app-server`, run for one job: a request out, its reply back, under
//! one deadline for the whole job. What its messages mean is decoded in
//! `tasklings_core::codex`. Starting it rewrites Codex's caches and may go
//! online (measured with codex-cli 0.166.0), so callers
//! start it rarely: once per listing or import.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use serde_json::Value;
use tasklings_core::codex;

use crate::store;

/// The longest message read: a page of turns with a large diff in it.
const MESSAGE_LIMIT: u64 = 64 * 1024 * 1024;
/// How long it gets to exit once its input closes (it exits on EOF).
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// Messages read ahead of the job: a flood waits on the pipe, not in memory.
const QUEUED: usize = 16;

pub struct AppServer {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<anyhow::Result<String>>,
    deadline: Instant,
    next: u64,
    /// The Codex version that answered.
    pub version: String,
}

impl AppServer {
    /// Starts it in `dir` on the Codex home `codex_home` and says hello;
    /// everything this job asks must be answered within `limit`. `None` when
    /// Codex isn't installed, or has no sessions there: started on a home
    /// without them, it would make a whole new one.
    pub fn start(dir: &Path, codex_home: &Path, limit: Duration) -> anyhow::Result<Option<Self>> {
        use std::os::unix::process::CommandExt;
        if !store::codex_sessions_dir(codex_home).is_dir() {
            return Ok(None);
        }
        let mut cmd = Command::new("codex");
        cmd.arg("app-server")
            .current_dir(dir)
            // The home checked above, whatever its spelling.
            .env("CODEX_HOME", codex_home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        // The daemon's environment, not a pane's: a run's git settings
        // mustn't reach it.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(key);
            }
        }
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context("starting codex app-server"),
        };
        let stdout = child.stdout.take().expect("piped");
        let (tx, lines) = mpsc::sync_channel(QUEUED);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                line.clear();
                match (&mut reader)
                    .take(MESSAGE_LIMIT)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) => break,
                    Ok(n) if n as u64 == MESSAGE_LIMIT && line.last() != Some(&b'\n') => {
                        let _ = tx.send(Err(anyhow!(
                            "codex app-server sent a message over {} MB",
                            MESSAGE_LIMIT / (1024 * 1024)
                        )));
                        break;
                    }
                    Ok(_) => {
                        let text = String::from_utf8_lossy(&line).trim_end().to_owned();
                        if tx.send(Ok(text)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(anyhow!("reading codex app-server: {e}")));
                        break;
                    }
                }
            }
        });
        let mut server = Self {
            stdin: child.stdin.take(),
            child,
            lines,
            deadline: Instant::now() + limit,
            next: 1,
            version: String::new(),
        };
        let hello = server
            .request(
                "initialize",
                codex::initialize_params(env!("CARGO_PKG_VERSION")),
            )
            .context("is Codex 0.166 or later installed?")?;
        server.version = codex::version(&hello);
        server.send(&codex::notification("initialized"))?;
        Ok(Some(server))
    }

    /// Asks `method` and waits for its reply (notifications are passed over).
    pub fn request(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.next;
        self.next += 1;
        self.send(&codex::request(id, method, &params))?;
        loop {
            // Checked before every message: a steady stream of them mustn't
            // keep the job past its time.
            let left = self.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("codex app-server didn't answer {method} in time");
            }
            let line = match self.lines.recv_timeout(left) {
                Ok(line) => line?,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    bail!("codex app-server didn't answer {method} in time")
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("codex app-server ended before answering {method}")
                }
            };
            if let Some(reply) = codex::reply_to(&line, id) {
                return reply.with_context(|| format!("asking {method}"));
            }
        }
    }

    /// One line out. Lines are short (a cursor is capped by the decoder),
    /// so a full pipe can't block here.
    fn send(&mut self, line: &str) -> anyhow::Result<()> {
        let stdin = self.stdin.as_mut().expect("open until dropped");
        writeln!(stdin, "{line}")
            .and_then(|()| stdin.flush())
            .context("writing to codex app-server")
    }
}

impl Drop for AppServer {
    /// Closes its input (it exits on EOF), then kills its process group:
    /// whatever it started is gone too, and if it lingers, so is it.
    fn drop(&mut self) {
        drop(self.stdin.take());
        let until = Instant::now() + EXIT_GRACE;
        let mut exited = false;
        while Instant::now() < until {
            if self.child.try_wait().ok().flatten().is_some() {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // A group's ID stays its members' while any is alive; with none
        // left, this does nothing. By its full path: the daemon's PATH may
        // not have it.
        let _ = Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{}", self.child.id())])
            .status();
        if !exited {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
