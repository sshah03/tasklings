//! The web side of the daemon: static files, the `/rpc` WebSocket (the same
//! JSON-RPC as the unix socket) and `/pty/<session>` (a terminal).
//!
//! Security (checkpoint C): bound to 127.0.0.1 only; `Host` must name us
//! exactly (DNS rebinding); every WebSocket needs our `Origin` (browsers let
//! any page open one) and the token in its first frame, compared in constant
//! time. Plain HTTP only serves files: no JSON endpoints, no CORS, no cookies.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, Request, State as AxumState};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde_json::Value;
use tokio::sync::mpsc;

use super::main_loop::{CLIENT_QUEUE, Event};
use super::protocol;
use crate::tmux::Tmux;
use tasklings_core::trace::is_plain_id;

/// How long a WebSocket gets to send its first, authenticating frame.
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);

/// Bytes read from a terminal at a time, and chunks queued for the browser
/// before the reader waits (so a slow viewer slows tmux, not memory).
const PTY_CHUNK: usize = 64 * 1024;
const PTY_QUEUE: usize = 32;

/// The biggest terminal input frame: a large paste.
const PTY_MESSAGE_LIMIT: usize = 1024 * 1024;

/// Terminal sizes we accept from a client.
const MAX_COLS: u16 = 1000;
const MAX_ROWS: u16 = 500;

pub struct Shared {
    pub port: u16,
    pub token: String,
    pub base: PathBuf,
    pub web_dir: PathBuf,
    pub events: mpsc::Sender<Event>,
    pub next_client: Arc<AtomicU64>,
}

/// Where the web client's files are: `$TASKLINGS_WEB_DIR`; else, inside the
/// desktop app, `Contents/Resources/web` (the bundle puts this binary in
/// `Contents/MacOS`); else the source tree's `web/`, which a build for
/// download leaves out: it would be a path on the Mac that built it.
pub fn web_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("TASKLINGS_WEB_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    // Resolved, so a symlink to the bundled binary still finds the bundle.
    let bundled = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources/web")));
    match (bundled, SOURCE_WEB) {
        (Some(dir), None) => dir,
        (Some(dir), _) if dir.join("index.html").is_file() => dir,
        (_, source) => PathBuf::from(source.unwrap_or("web")),
    }
}

/// `release.sh` sets `TASKLINGS_FOR_DOWNLOAD`.
const SOURCE_WEB: Option<&str> = match option_env!("TASKLINGS_FOR_DOWNLOAD") {
    Some(_) => None,
    None => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web")),
};

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/rpc", get(rpc_socket))
        .route("/pty/{session}", get(pty_socket))
        .fallback(get(static_file))
        .layer(middleware::from_fn_with_state(shared.clone(), check_host))
        .with_state(shared)
}

/// 64 random hex digits, from the OS.
pub fn new_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Equal without leaking how much matched through timing.
fn same_secret(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn ours(shared: &Shared) -> [String; 2] {
    [
        format!("127.0.0.1:{}", shared.port),
        format!("localhost:{}", shared.port),
    ]
}

/// Rejects any request whose `Host` isn't us, so a page on another domain
/// that resolves to 127.0.0.1 (DNS rebinding) gets nothing.
async fn check_host(
    AxumState(shared): AxumState<Arc<Shared>>,
    request: Request,
    next: Next,
) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok());
    if host.is_some_and(|h| ours(&shared).iter().any(|o| o == h)) {
        next.run(request).await
    } else {
        StatusCode::MISDIRECTED_REQUEST.into_response()
    }
}

/// Browsers let any page open a WebSocket to localhost; only ours may.
fn origin_ok(shared: &Shared, headers: &HeaderMap) -> bool {
    let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok());
    origin.is_some_and(|o| ours(shared).iter().any(|h| o == format!("http://{h}")))
}

async fn rpc_socket(
    AxumState(shared): AxumState<Arc<Shared>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !origin_ok(&shared, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .max_message_size(protocol::MESSAGE_LIMIT)
        .max_frame_size(protocol::MESSAGE_LIMIT)
        .on_upgrade(move |socket| rpc_connection(socket, shared))
}

/// The first frame must be `hello` with the token; it's then passed to the
/// loop like any other line. After that the socket is a unix-socket client.
async fn rpc_connection(mut socket: WebSocket, shared: Arc<Shared>) {
    let Some(hello) = first_text(&mut socket).await else {
        return;
    };
    let token_ok = serde_json::from_str::<Value>(&hello)
        .ok()
        .and_then(|v| {
            v["params"]["token"]
                .as_str()
                .map(|t| same_secret(t, &shared.token))
        })
        .unwrap_or(false);
    if !token_ok {
        let _ = socket.send(Message::Close(None)).await;
        return;
    }
    let client = shared.next_client.fetch_add(1, Ordering::Relaxed);
    let (tx, mut outgoing) = mpsc::channel::<String>(CLIENT_QUEUE);
    let events = &shared.events;
    if events.send(Event::Connected { client, tx }).await.is_err()
        || events
            .send(Event::Line {
                client,
                line: hello,
            })
            .await
            .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            line = outgoing.recv() => match line {
                Some(line) => {
                    if socket.send(Message::Text(line.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) => {
                    let line = text.as_str().to_owned();
                    if events.send(Event::Line { client, line }).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
    let _ = events.send(Event::Disconnected { client }).await;
}

async fn first_text(socket: &mut WebSocket) -> Option<String> {
    match tokio::time::timeout(AUTH_TIMEOUT, socket.recv()).await {
        Ok(Some(Ok(Message::Text(text)))) => Some(text.as_str().to_owned()),
        _ => None,
    }
}

async fn pty_socket(
    AxumState(shared): AxumState<Arc<Shared>>,
    UrlPath(session): UrlPath<String>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !origin_ok(&shared, &headers) || !is_plain_id(&session) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .max_message_size(PTY_MESSAGE_LIMIT)
        .max_frame_size(PTY_MESSAGE_LIMIT)
        .on_upgrade(move |socket| pty_connection(socket, shared, session))
}

/// `{token, cols, rows}` first; then binary frames are terminal bytes both
/// ways and a text frame `{"resize":[cols,rows]}` resizes. One `tmux attach`
/// per viewer; tmux redraws on attach, so we keep no screen state.
async fn pty_connection(mut socket: WebSocket, shared: Arc<Shared>, session: String) {
    let Some(first) = first_text(&mut socket).await else {
        return;
    };
    let first: Value = serde_json::from_str(&first).unwrap_or(Value::Null);
    let token_ok = first["token"]
        .as_str()
        .is_some_and(|t| same_secret(t, &shared.token));
    let size = size_from(&first["cols"], &first["rows"]);
    // Authenticate and check the request before doing any work for it.
    let (Some(size), true) = (size, token_ok) else {
        let _ = socket.send(Message::Close(None)).await;
        return;
    };
    let tmux = Tmux::new(&shared.base);
    // A tmux error refuses the terminal, like an unknown session would.
    if !tmux.has(&session).unwrap_or(false) {
        let _ = socket.send(Message::Close(None)).await;
        return;
    }
    if let Err(err) = pump(&mut socket, &tmux, &session, size).await {
        eprintln!("tasklings: terminal {session}: {err:#}");
    }
    let _ = socket.send(Message::Close(None)).await;
}

fn size_from(cols: &Value, rows: &Value) -> Option<PtySize> {
    let cols = u16::try_from(cols.as_u64()?)
        .ok()
        .filter(|c| (1..=MAX_COLS).contains(c))?;
    let rows = u16::try_from(rows.as_u64()?)
        .ok()
        .filter(|r| (1..=MAX_ROWS).contains(r))?;
    Some(PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    })
}

async fn pump(
    socket: &mut WebSocket,
    tmux: &Tmux,
    session: &str,
    size: PtySize,
) -> anyhow::Result<()> {
    let pair = native_pty_system().openpty(size)?;
    let argv: Vec<OsString> = tmux.attach_argv(session);
    let mut command = CommandBuilder::new(&argv[0]);
    command.args(&argv[1..]);
    command.env("TERM", "xterm-256color");
    // Both ends of the PTY before the child exists, so an error here can't
    // leave an attach process behind.
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let mut child = pair.slave.spawn_command(command)?;
    drop(pair.slave);

    // The one blocking reader this connection needs (rule 5).
    let (bytes_tx, mut bytes) = mpsc::channel::<Vec<u8>>(PTY_QUEUE);
    std::thread::spawn(move || {
        let mut buf = vec![0u8; PTY_CHUNK];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || bytes_tx.blocking_send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    // Input goes through its own thread too: a blocking write on the loop's
    // one thread would freeze the whole daemon if tmux stopped reading.
    let (input, mut keys) = mpsc::channel::<Vec<u8>>(PTY_QUEUE);
    std::thread::spawn(move || {
        while let Some(data) = keys.blocking_recv() {
            if writer.write_all(&data).is_err() {
                break;
            }
        }
    });

    let master = pair.master;
    let keys_in = input.clone();
    let result: anyhow::Result<()> = async move {
        loop {
            tokio::select! {
                chunk = bytes.recv() => match chunk {
                    Some(chunk) => socket.send(Message::Binary(chunk.into())).await?,
                    None => break, // tmux attach exited: detached or session ended
                },
                message = socket.recv() => match message {
                    // Waits (without blocking the thread) if the writer is behind.
                    Some(Ok(Message::Binary(data))) => {
                        if keys_in.send(data.to_vec()).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        let resize: Value =
                            serde_json::from_str(text.as_str()).unwrap_or(Value::Null);
                        if let Some(size) = size_from(&resize["resize"][0], &resize["resize"][1]) {
                            master.resize(size)?;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                },
            }
        }
        Ok(())
    }
    .await;
    // Whatever ended the loop, the attach process goes with it. Only then is
    // the input closed: portable-pty's writer sends Enter and Ctrl-D when it's
    // dropped, which a live `tmux attach` would pass on to the session.
    let _ = child.kill();
    let _ = child.wait();
    drop(input);
    result
}

/// Serves `web/index.html` at `/`, `web/style.css`, and files under
/// `web/dist` and `web/vendor`. Nothing else, and no path that could climb out.
async fn static_file(AxumState(shared): AxumState<Arc<Shared>>, request: Request) -> Response {
    let path = request.uri().path();
    let relative = match path {
        "/" => "index.html".to_owned(),
        _ => path.trim_start_matches('/').to_owned(),
    };
    let allowed = relative == "index.html"
        || relative == "style.css"
        || relative.starts_with("dist/")
        || relative.starts_with("vendor/");
    let safe = relative
        .split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
        && relative
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'));
    if !allowed || !safe {
        return StatusCode::NOT_FOUND.into_response();
    }
    // Only regular files that really are inside web/: a symlink must not
    // lead out of it.
    let resolved = std::fs::canonicalize(shared.web_dir.join(&relative)).ok();
    let root = std::fs::canonicalize(&shared.web_dir).ok();
    let inside = match (&resolved, &root) {
        (Some(file), Some(root)) => file.starts_with(root) && file.is_file(),
        _ => false,
    };
    let contents = match (inside, &resolved) {
        (true, Some(file)) => std::fs::read(file).ok(),
        _ => None,
    };
    let Some(contents) = contents else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let port = shared.port;
    let csp = format!(
        // Inline styles only: xterm's DOM renderer injects its theme as a
        // <style> element. Scripts stay 'self'.
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
         connect-src 'self' ws://127.0.0.1:{port} ws://localhost:{port}; \
         frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    );
    Response::builder()
        .header(header::CONTENT_TYPE, content_type(&relative))
        .header(header::CONTENT_SECURITY_POLICY, csp)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::REFERRER_POLICY, "no-referrer")
        .body(Body::from(contents))
        .expect("static response headers are valid")
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("map" | "json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::same_secret;

    #[test]
    fn secrets_compare_whole() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("abc", "abcd"));
        assert!(!same_secret("", "a"));
    }
}
