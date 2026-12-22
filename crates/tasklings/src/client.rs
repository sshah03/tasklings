//! The CLI's side of the daemon socket: plain std, no async runtime, so
//! commands start as fast as before. Connecting starts the daemon if none is
//! running, and replaces one running a different build of this install.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde_json::{Value, json};

use crate::daemon::{self, protocol};
use crate::store;

/// How long to wait for a daemon to start or stop.
const STARTUP: Duration = Duration::from_secs(5);
/// How long a reply may take. Every method returns at once (passes run in
/// the background), so a longer wait means the daemon is stuck.
const REPLY: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(20);

/// An error the daemon answered with, as opposed to a connection failure.
/// Reads like the daemon's message, with its code.
#[derive(Debug)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

/// `ErrorKind::ProtocolMismatch`'s code.
const PROTOCOL_MISMATCH: i64 = -32001;

pub struct Connection {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
    /// The daemon's `hello` reply.
    pub hello: Value,
}

impl Connection {
    /// Sends one request and waits for its reply, however long the daemon
    /// takes: for `run.checkpoint`, which answers when the user decides.
    pub fn call_unbounded(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        self.writer.set_read_timeout(None)?;
        let reply = self.call(method, params);
        self.writer.set_read_timeout(Some(REPLY))?;
        reply
    }

    /// Sends one request and waits for its reply.
    pub fn call(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let line = protocol::request(id, method, params);
        self.writer
            .write_all(format!("{line}\n").as_bytes())
            .context("sending to the daemon")?;
        // Skip pushed notifications (they have no `id`) until our reply.
        let reply = loop {
            let mut line = String::new();
            if self
                .reader
                .read_line(&mut line)
                .context("reading from the daemon")?
                == 0
            {
                bail!("the daemon closed the connection");
            }
            let message: Value =
                serde_json::from_str(&line).context("the daemon's reply isn't JSON")?;
            if message.get("id").is_some() {
                break message;
            }
        };
        if reply["id"] != json!(id) {
            bail!(
                "the daemon answered request {} instead of {id}",
                reply["id"]
            );
        }
        match (reply.get("result"), reply.get("error")) {
            (Some(result), None) => Ok(result.clone()),
            (None, Some(error)) => Err(RpcError {
                code: error["code"].as_i64().unwrap_or_default(),
                message: error["message"]
                    .as_str()
                    .unwrap_or("unknown error")
                    .to_owned(),
            }
            .into()),
            _ => bail!("the daemon's reply has neither a result nor an error"),
        }
    }
}

/// Connects to the running daemon and says hello, or returns `None` if no
/// daemon is running. Never starts one.
pub fn connect_existing(base: &Path) -> anyhow::Result<Option<Connection>> {
    daemon::check_home(base)?;
    let socket = store::daemon_socket_path(base);
    daemon::check_socket_path(&socket)?;
    let stream = match UnixStream::connect(&socket) {
        Ok(stream) => stream,
        Err(err) if is_not_running(&err) => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("connecting to {}", socket.display())),
    };
    stream.set_read_timeout(Some(REPLY))?;
    let mut connection = Connection {
        reader: BufReader::new(stream.try_clone()?),
        writer: stream,
        next_id: 1,
        hello: Value::Null,
    };
    let mut hello = json!({ "protocol": protocol::PROTOCOL });
    // Inside a run, every connection belongs to it: the agent may ask for
    // approval, never give it, whichever way it reaches this binary.
    if let Some(run) = std::env::var("TASKLINGS_RUN")
        .ok()
        .filter(|r| !r.is_empty())
    {
        hello["run"] = Value::from(run);
    }
    match connection.call("hello", hello) {
        Ok(hello) => connection.hello = hello,
        // A daemon speaking another protocol: treat it as another build, so
        // `connect` replaces it (`daemon.stop` works before `hello`).
        Err(err)
            if err
                .downcast_ref::<RpcError>()
                .is_some_and(|e| e.code == PROTOCOL_MISMATCH) =>
        {
            connection.hello = json!({ "build": null });
        }
        Err(err) => return Err(err),
    }
    Ok(Some(connection))
}

/// Connects to the daemon, starting it if needed. A daemon of another build
/// is replaced when it is this install's (the same path: a rebuild or an
/// upgrade in place), when its binary is gone (a package manager's versioned
/// path after an upgrade), when ours is a newer version, or when it doesn't
/// say. A daemon from another install is used, with a warning, so two
/// installs never take turns replacing each other.
pub fn connect(base: &Path) -> anyhow::Result<Connection> {
    if let Some(mut connection) = connect_existing(base)? {
        if connection.hello["build"] == json!(daemon::build_id()) {
            return Ok(connection);
        }
        // A daemon speaking another protocol answers no `hello`: it said
        // who it is in daemon.json.
        let theirs = if connection.hello["build"].is_string() {
            connection.hello.clone()
        } else {
            published(base).unwrap_or(Value::Null)
        };
        if let Some(why) = keep_theirs(&theirs) {
            if !connection.hello["build"].is_string() {
                bail!("{why}, and speaks another protocol; run `tasklings stop` to use this one");
            }
            eprintln!("tasklings: {why}; run `tasklings stop` to switch to this one");
            return Ok(connection);
        }
        connection.call("daemon.stop", json!({}))?;
        // The daemon releases its lock last, after removing its socket.
        wait_until(|| Ok(!daemon::is_running(base)?), "the old daemon to stop")?;
    }
    start(base)?;
    let mut found = None;
    wait_until(
        || {
            found = connect_existing(base)?;
            Ok(found.is_some())
        },
        "the daemon to start",
    )?;
    Ok(found.expect("wait_until returned after a connection"))
}

/// Starts `tasklings serve` in the background, in its own process group so
/// the terminal's signals don't reach it, with output going to its log.
fn start(base: &Path) -> anyhow::Result<()> {
    let exe = std::env::current_exe().context("finding the tasklings binary")?;
    let log = daemon::open_log(base).context("opening the daemon log")?;
    let mut cmd = Command::new(exe);
    cmd.arg("serve")
        .env("TASKLINGS_HOME", base)
        // Started from inside a traced terminal, these would leak into every
        // session the daemon opens.
        .env_remove("TASKLINGS_TERM")
        .env_remove("TASKLINGS_RUN")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0);
    for key in crate::launch::SESSION_MARKERS {
        cmd.env_remove(key);
    }
    cmd.spawn().context("starting the daemon")?;
    Ok(())
}

fn wait_until(mut done: impl FnMut() -> anyhow::Result<bool>, what: &str) -> anyhow::Result<()> {
    let deadline = Instant::now() + STARTUP;
    while Instant::now() < deadline {
        if done()? {
            return Ok(());
        }
        std::thread::sleep(POLL);
    }
    bail!("timed out waiting for {what}; see the daemon log")
}

/// The socket file is missing, or left over from a daemon that died.
fn is_not_running(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
    )
}

/// Why a daemon of another build (described by its `hello` or
/// `daemon.json`) should be left running, or `None` to replace it.
fn keep_theirs(theirs: &Value) -> Option<String> {
    let exe = theirs["exe"].as_str()?;
    let ours = daemon::exe_path()?;
    if exe == ours || !Path::new(exe).exists() {
        return None;
    }
    let (Some(ours), Some(theirs)) = (
        Version::of(&daemon::build_id()),
        theirs["build"].as_str().and_then(Version::of),
    ) else {
        return None;
    };
    (ours <= theirs).then(|| format!("the daemon running is from another install ({exe})"))
}

/// The version in a build ID such as `0.1.0-beta.1+64ae`, in release order:
/// a beta comes before its release. The fields compare in this order.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    numbers: Vec<u64>,
    released: bool,
    pre: Vec<PrePart>,
}

/// Numbers compare as numbers, and before words, as in semver.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum PrePart {
    Number(u64),
    Word(String),
}

impl Version {
    fn of(build: &str) -> Option<Self> {
        let version = build.split('+').next()?;
        let (numbers, pre) = match version.split_once('-') {
            Some((numbers, pre)) => (numbers, Some(pre)),
            None => (version, None),
        };
        let part = |p: &str| {
            p.parse()
                .map_or_else(|_| PrePart::Word(p.into()), PrePart::Number)
        };
        Some(Self {
            numbers: numbers
                .split('.')
                .map(|n| n.parse().ok())
                .collect::<Option<_>>()?,
            released: pre.is_none(),
            pre: pre.map_or_else(Vec::new, |pre| pre.split('.').map(part).collect()),
        })
    }
}

/// What the running daemon published about itself in daemon.json.
fn published(base: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(store::daemon_json_path(base)).ok()?;
    serde_json::from_str(&text).ok()
}

/// The address of the web client, with this daemon's token in the fragment:
/// browsers never send a fragment to the server, and the page moves it into
/// memory and clears it.
pub fn page_url(base: &Path) -> anyhow::Result<String> {
    let path = store::daemon_json_path(base);
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let published: Value = serde_json::from_str(&text).context("daemon.json isn't JSON")?;
    let (Some(port), Some(token)) = (published["port"].as_u64(), published["token"].as_str())
    else {
        bail!("daemon.json has no port or token");
    };
    Ok(format!("http://127.0.0.1:{port}/#t={token}"))
}

#[cfg(test)]
mod tests {
    use super::Version;

    #[test]
    fn versions_compare_in_release_order() {
        let order = [
            "0.0.9+f",
            "0.1.0-beta.1+c",
            "0.1.0-beta.2+b",
            "0.1.0-beta.10+a",
            "0.1.0+e",
            "0.1.1-beta.1+d",
            "0.10.0",
        ];
        for pair in order.windows(2) {
            assert!(Version::of(pair[0]) < Version::of(pair[1]), "{pair:?}");
        }
        assert_eq!(Version::of("0.1.0-beta.1+a"), Version::of("0.1.0-beta.1+b"));
        assert_eq!(Version::of("unknown"), None);
    }
}
