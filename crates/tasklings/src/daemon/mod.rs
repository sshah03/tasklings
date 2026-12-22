//! `tasklings serve`: the daemon. One loop owns `State`; see ARCHITECTURE.md.
//!
//! Lifecycle: take the lock, clear a stale socket, bind, publish
//! `daemon.json`, serve, and on the way out remove both. Whoever holds the
//! lock is the daemon; everything else is a hint.

mod automation;
mod hatches;
mod main_loop;
pub mod protocol;
mod publish;
mod replay;
mod runs;
mod sessions;
mod settings;
mod shared;
mod state;
mod tasklings;
mod teach;
mod web;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::store;
use main_loop::{CLIENT_QUEUE, Event};
use state::{ClientId, State};

/// How long connections get to send their last replies when stopping.
const DRAIN: Duration = Duration::from_secs(1);

/// Events queued for the loop before connection tasks wait.
const EVENT_QUEUE: usize = 256;

/// Where this binary is installed, symlinks resolved; `None` if the OS
/// won't say. A client replaces a daemon of another build only when it runs
/// from the same path (a rebuild or an upgrade in place); a daemon from a
/// different install is used with a warning, so two installs don't keep
/// replacing each other.
pub fn exe_path() -> Option<String> {
    let exe = std::env::current_exe().and_then(fs::canonicalize).ok()?;
    Some(exe.to_string_lossy().into_owned())
}

/// Identifies the exact binary: the version plus the executable's size and
/// modification time. A rebuild or an upgrade changes it.
pub fn build_id() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let stamp = std::env::current_exe()
        .and_then(fs::metadata)
        .ok()
        .and_then(|m| {
            let mtime = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            Some(format!("{:x}{:x}", m.len(), mtime.as_secs()))
        })
        .unwrap_or_else(|| "unknown".to_owned());
    format!("{version}+{stamp}")
}

pub fn serve(base: &Path) -> anyhow::Result<ExitCode> {
    store::create_private_dir(base).with_context(|| format!("creating {}", base.display()))?;
    check_home(base)?;
    // A panic is a bug (rule 8): log it and exit, rather than let tokio
    // swallow it or a pass thread die leaving its attempt "running".
    let log = store::daemon_log_path(base);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        let _ = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .and_then(|mut f| {
                std::io::Write::write_all(&mut f, format!("panic: {info}\n").as_bytes())
            });
        std::process::exit(101);
    }));
    let lock_path = store::daemon_lock_path(base);
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&lock_path)
        .with_context(|| format!("opening {}", lock_path.display()))?;
    if !take_lock(&lock).with_context(|| format!("locking {}", lock_path.display()))? {
        eprintln!("tasklings: the daemon is already running");
        return Ok(ExitCode::SUCCESS);
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting the event loop")?;
    let result = runtime.block_on(serve_locked(base));
    // Remove what we published before letting go of the lock, so the next
    // daemon never sees ours.
    let _ = fs::remove_file(store::daemon_json_path(base));
    let _ = fs::remove_file(store::daemon_socket_path(base));
    drop(lock);
    result.map(|()| ExitCode::SUCCESS)
}

/// Runs `doctor` on a thread (each tool's `--version`, so the loop never
/// waits), unless one is running; the loop gets the report as
/// `Event::ToolsChecked`.
pub fn check_tools(state: &mut State) {
    if state.checking_tools {
        state.recheck_tools = true;
        return;
    }
    state.checking_tools = true;
    // Until it's done, the old report would read as the new one.
    state.tools = None;
    let (events, home) = (state.events.clone(), state.home.clone());
    std::thread::spawn(move || {
        let tools = crate::doctor::check(&home).to_json();
        // The loop may have stopped already; nothing to tell then.
        let _ = events.blocking_send(main_loop::Event::ToolsChecked { tools });
    });
}

async fn serve_locked(base: &Path) -> anyhow::Result<()> {
    let socket = store::daemon_socket_path(base);
    check_socket_path(&socket)?;
    // We hold the lock, so any socket file left is from a daemon that died.
    match fs::remove_file(&socket) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err).with_context(|| format!("removing {}", socket.display())),
    }
    let listener =
        UnixListener::bind(&socket).with_context(|| format!("binding {}", socket.display()))?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    // The web client's port: loopback only, chosen by the OS.
    let tcp = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .context("binding 127.0.0.1")?;
    let port = tcp.local_addr()?.port();
    // A fresh token every start, so an old one is worthless (checkpoint C).
    let token = web::new_token().context("making a token")?;

    let (events_tx, events) = mpsc::channel(EVENT_QUEUE);
    // A daemon that panicked or was killed may have left passes running.
    hatches::stop_orphans(base);
    teach::stop_orphans(base);
    // The hooks' stable binary path belongs to the running daemon.
    store::ensure_bin_link(base).context("linking bin/tasklings")?;
    let mut state = State {
        base: base.to_path_buf(),
        tmux: crate::tmux::Tmux::new(base),
        seen: sessions::Seen::default(),
        build: build_id(),
        exe: exe_path(),
        pid: std::process::id(),
        started_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock is after 1970")
            .as_millis() as u64,
        clients: BTreeMap::new(),
        stopping: false,
        quitting: Default::default(),
        home: store::home()?,
        jobs: BTreeMap::new(),
        events: events_tx.clone(),
        summaries: BTreeMap::new(),
        costs_due: BTreeMap::new(),
        parked: BTreeMap::new(),
        publishing: Default::default(),
        starting: Default::default(),
        tools: None,
        checking_tools: false,
        codex_threads: None,
        listing_codex: false,
        recheck_tools: false,
        imports: BTreeMap::new(),
        heads: BTreeMap::new(),
        teaching: Default::default(),
        automation_checked: None,
        polls: Default::default(),
    };
    // Every trace summarized before anything judges a run by them (a run's
    // segments after `/clear` are found through these).
    sessions::refresh(&mut state);
    let published = json!({
        "build": state.build,
        "exe": state.exe,
        "protocol": protocol::PROTOCOL,
        "pid": state.pid,
        "socket": socket,
        "port": port,
        "token": token,
    });
    store::write_atomic(&store::daemon_json_path(base), &format!("{published:#}\n"))
        .context("writing daemon.json")?;
    eprintln!(
        "tasklings: daemon {} serving {} and http://127.0.0.1:{port}",
        state.pid,
        socket.display()
    );

    // Client IDs are shared by the unix socket and the web socket.
    let next_client = Arc::new(AtomicU64::new(1));
    let shared = Arc::new(web::Shared {
        port,
        token,
        base: base.to_path_buf(),
        web_dir: web::web_dir(),
        events: events_tx.clone(),
        next_client: next_client.clone(),
    });
    let http = axum::serve(tcp, web::router(shared));
    let mut connections = JoinSet::new();
    let accept = async {
        loop {
            // Finished connections are reaped as we go, not at shutdown.
            while connections.try_join_next().is_some() {}
            let (stream, _) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(err) => {
                    // Out of file descriptors, say: don't spin.
                    eprintln!("tasklings: accept failed: {err}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let client: ClientId = next_client.fetch_add(1, Ordering::Relaxed);
            connections.spawn(connection(stream, client, events_tx.clone()));
        }
    };
    let result = tokio::select! {
        result = main_loop::run(state, events) => result,
        () = accept => unreachable!("the accept loop never ends"),
        served = http => served.context("the web server stopped"),
    };
    // The loop has dropped every client's sender, so each writer sends what
    // it has queued and finishes.
    let _ = tokio::time::timeout(DRAIN, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    result
}

/// Reads lines from one client and forwards them to the loop; writes the
/// loop's replies back. Holds no state of its own.
async fn connection(stream: UnixStream, client: ClientId, events: mpsc::Sender<Event>) {
    let (read, mut write) = stream.into_split();
    let (tx, mut outgoing) = mpsc::channel::<String>(CLIENT_QUEUE);
    if events.send(Event::Connected { client, tx }).await.is_err() {
        return;
    }
    let writer = async {
        while let Some(line) = outgoing.recv().await {
            if write.write_all(line.as_bytes()).await.is_err()
                || write.write_all(b"\n").await.is_err()
            {
                break;
            }
        }
    };
    let reader = async {
        let mut reader = BufReader::new(read);
        let mut line = String::new();
        loop {
            line.clear();
            // Bounded read: take at most the limit, then insist on a newline.
            let read = (&mut reader)
                .take(protocol::MESSAGE_LIMIT as u64 + 1)
                .read_line(&mut line)
                .await;
            match read {
                Ok(0) | Err(_) => break,
                Ok(_) if line.len() > protocol::MESSAGE_LIMIT => break,
                Ok(_) => {
                    let line = line.trim_end().to_owned();
                    if !line.is_empty() && events.send(Event::Line { client, line }).await.is_err()
                    {
                        break;
                    }
                }
            }
        }
        let _ = events.send(Event::Disconnected { client }).await;
        // Keep the writer running until the loop drops this client.
        std::future::pending::<()>().await;
    };
    tokio::select! {
        () = writer => {}
        () = reader => {}
    }
}

/// Socket and hint names are only ours if nobody else can write to the
/// Tasklings home. Checked by the daemon and, before touching anything
/// there, by every client.
pub fn check_home(base: &Path) -> anyhow::Result<()> {
    let Ok(meta) = fs::metadata(base) else {
        return Ok(()); // not created yet: the daemon makes it private
    };
    let mode = meta.permissions().mode();
    if mode & 0o022 != 0 {
        bail!(
            "{} is writable by other users (mode {:o}); run `chmod go-w {}`",
            base.display(),
            mode & 0o777,
            base.display()
        );
    }
    Ok(())
}

/// How long a starting daemon keeps trying for the lock, so a client that
/// is only checking it (`is_running`) can't make it give up.
const LOCK_PATIENCE: Duration = Duration::from_millis(200);

/// Takes the daemon lock, retrying briefly. `false` means another daemon
/// holds it.
fn take_lock(lock: &File) -> io::Result<bool> {
    let deadline = std::time::Instant::now() + LOCK_PATIENCE;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(true),
            Err(fs::TryLockError::Error(err)) => return Err(err),
            Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() >= deadline => {
                return Ok(false);
            }
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// Whether a daemon holds the lock: the one source of truth. Checking takes
/// the lock for an instant if it's free.
pub fn is_running(base: &Path) -> anyhow::Result<bool> {
    let path = store::daemon_lock_path(base);
    let lock = match File::open(&path) {
        Ok(lock) => lock,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).with_context(|| format!("opening {}", path.display())),
    };
    match lock.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(err)) => {
            Err(err).with_context(|| format!("checking {}", path.display()))
        }
    }
}

/// Fails unless `path` is short enough to be a unix socket address (104
/// bytes on macOS), with a clear message instead of a bind error.
pub fn check_socket_path(path: &Path) -> anyhow::Result<()> {
    const SUN_PATH: usize = 104;
    let len = path.as_os_str().len();
    if len >= SUN_PATH {
        bail!(
            "{} is {len} bytes, too long for a unix socket; set TASKLINGS_HOME to a shorter directory",
            path.display()
        );
    }
    Ok(())
}

/// Opens (creating if needed) the background daemon's log for appending.
pub fn open_log(base: &Path) -> io::Result<File> {
    let path = store::daemon_log_path(base);
    if let Some(dir) = path.parent() {
        store::create_private_dir(dir)?;
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}
