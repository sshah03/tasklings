//! The daemon's wire format: JSON-RPC 2.0, one message per line on the unix
//! socket (and, from slice 3, one per WebSocket frame). This is the one place
//! that decodes and encodes it; `fixtures/protocol/` pins every message, and
//! the TypeScript twin in `web/` will be checked against the same files.

use std::fmt;

use serde_json::{Value, json};

/// Bumped on any breaking change. `hello` and `daemon.stop` never change, so
/// any client can always replace any daemon.
pub const PROTOCOL: u32 = 1;

/// Longest message accepted, so one bad client can't make the daemon hold an
/// unbounded line in memory.
pub const MESSAGE_LIMIT: usize = 1024 * 1024;

/// A decoded request.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    /// Must be the first message on every connection. `events` asks for
    /// pushed notifications (the web client does; the CLI doesn't).
    Hello {
        protocol: u32,
        events: bool,
        /// Scopes the connection to one run: it may then call only
        /// `run.checkpoint`, and only for that run. `tasklings` always sends
        /// it from inside a run (`TASKLINGS_RUN`), so an agent can't approve
        /// its own commit.
        run: Option<String>,
    },
    DaemonStatus,
    /// Checks the tools again (after installing one); `daemon.status` has the result.
    DaemonCheck,
    DaemonStop,
    SessionList,
    /// Starts Claude Code in a new terminal in `cwd`, with extra `args`.
    SessionOpen {
        cwd: String,
        args: Vec<String>,
    },
    /// Claude Code sessions Tasklings didn't host, by file metadata.
    SessionImportable,
    /// Converts one of them into a trace, by session ID (never a path).
    SessionImport {
        id: String,
    },
    SessionClose {
        id: String,
    },
    /// Takes an ended session off the list (`sessions::remove`).
    SessionRemove {
        id: String,
    },
    /// One session's numbered turns, for the hatch flow's transcript.
    SessionTurns {
        id: String,
    },
    /// Hatch attempts: see `daemon::hatches`.
    HatchStart {
        session: String,
        from: Option<usize>,
        to: Option<usize>,
        describe: Option<String>,
    },
    HatchGet {
        id: String,
    },
    HatchList,
    HatchEdit {
        id: String,
        draft: Value,
    },
    HatchQuestions {
        id: String,
    },
    /// Back to `review` (the recipe) or `interview` (the questions).
    HatchBack {
        id: String,
        to: String,
    },
    HatchAnswer {
        id: String,
        answers: Value,
    },
    HatchInstall {
        id: String,
        name: String,
        /// The mascot: `{species, body, shell, pattern, eyes}`.
        look: Option<Value>,
        /// Whether its runs may click, type and run scripts on its sites
        /// without asking (`"ask"` when absent).
        browser_actions: tasklings_core::spec::Actions,
    },
    HatchDiscard {
        id: String,
    },
    /// The library: see `daemon::tasklings`.
    TasklingList,
    TasklingGet {
        name: String,
    },
    /// What a replay of it would start from (`daemon::replay`).
    TasklingOrigin {
        name: String,
    },
    TasklingSave {
        name: String,
        taskling: Value,
    },
    TasklingLook {
        name: String,
        look: Value,
    },
    TasklingRemove {
        name: String,
    },
    /// Pauses (refuses new runs) or resumes a taskling.
    TasklingPause {
        name: String,
        paused: bool,
    },
    /// Restores version `to` as a new version; `version` is the one the
    /// user saw, refused if it changed.
    TasklingRollback {
        name: String,
        to: u32,
        version: u32,
    },
    /// The recipes shared by repositories the user has worked in.
    ShareList,
    /// One of them in full, to look over.
    ShareGet {
        repo: String,
        name: String,
    },
    /// Adds it to the library, or updates the library's copy: exactly the
    /// `text` the user was shown.
    ShareAdd {
        repo: String,
        name: String,
        text: String,
    },
    /// What sharing `name` through `repo` would write.
    SharePreview {
        name: String,
        repo: String,
    },
    /// Writes it, as previewed, over the file seen there (`replaces`).
    ShareWrite {
        name: String,
        repo: String,
        text: String,
        replaces: Option<String>,
    },
    /// Starts a suggested change to `name` from the user's corrections in
    /// `session` (turns `from` to `to`).
    TeachStart {
        name: String,
        session: String,
        from: Option<usize>,
        to: Option<usize>,
    },
    /// Applies a ready suggestion as a new version (from the version it was
    /// made from).
    TeachApply {
        name: String,
        id: String,
    },
    TeachDismiss {
        name: String,
        id: String,
    },
    /// Puts a taskling on a schedule: when, where, with which inputs, and
    /// the recipe version the user agrees to run unattended.
    AutomationSet {
        name: String,
        automation: Value,
    },
    AutomationClear {
        name: String,
    },
    /// The user looked at the taskling's page: what needed them is seen.
    AutomationSeen {
        name: String,
    },
    SettingsGet,
    /// Changes the settings given, leaving the rest.
    SettingsSet {
        settings: Value,
    },
    HatchRetry {
        id: String,
    },
    HatchCancel {
        id: String,
    },
    /// Runs: see `daemon::runs`. `inputs` by name; the rest take defaults.
    RunStart {
        taskling: String,
        /// For a repository taskling; `folder` for a folder one.
        repo: Option<String>,
        folder: Option<String>,
        base: Option<String>,
        inputs: Vec<(String, String)>,
        /// Added to the run's prompt (`runs::Start::note`).
        note: Option<String>,
        /// The version the user was looking at; refused if it changed.
        version: Option<u32>,
        /// `manual` (the default), `test` (the hatch flow's Test run) or
        /// `replay` (from where the hatched session started).
        started_by: super::runs::StartedBy,
    },
    RunList,
    RunGet {
        id: String,
    },
    /// A text file a folder run wrote, by its path in the run's own folder
    /// (as `run.get` lists it), for its card.
    RunFile {
        id: String,
        path: String,
    },
    RunStop {
        id: String,
    },
    /// The user says the run did its job without publishing.
    RunDone {
        id: String,
    },
    /// From the run's MCP bridge: the agent's work is committed and ready to
    /// publish. Answered when the user decides, so the reply may take hours.
    RunCheckpoint {
        summary: String,
        /// The name to publish the work under, when the taskling's steps
        /// name one (`fix/…`); the run's own branch otherwise.
        branch: Option<String>,
    },
    /// Publish `oid`, which must be the commit the user was shown; `from`
    /// must be where the range they were shown started, and `to` where it
    /// said the work goes (the base branch, or the PR's branch).
    RunApprove {
        id: String,
        oid: String,
        from: String,
        to: String,
    },
    /// Turn down `oid`, which must be the commit the user was shown.
    RunReject {
        id: String,
        oid: String,
        reason: Option<String>,
    },
    /// The diff of the commit waiting for approval, against where the run
    /// started: what the user approves.
    RunDiff {
        id: String,
    },
    /// How a replay's result compares with its session's.
    RunCompare {
        id: String,
    },
    /// Removes a finished run's worktree, directory and (when nothing would
    /// be lost) its branch; `force` discards uncommitted work.
    RunRemove {
        id: String,
        force: bool,
    },
}

impl Call {
    /// Whether this call may change the library, so clients can be told.
    pub fn changes_library(&self) -> bool {
        matches!(
            self,
            Call::HatchInstall { .. }
                | Call::TasklingSave { .. }
                | Call::TasklingLook { .. }
                | Call::TasklingRemove { .. }
                | Call::TasklingPause { .. }
                | Call::TasklingRollback { .. }
                | Call::ShareAdd { .. }
                | Call::TeachStart { .. }
                | Call::TeachApply { .. }
                | Call::TeachDismiss { .. }
                | Call::AutomationSet { .. }
                | Call::AutomationClear { .. }
                | Call::AutomationSeen { .. }
                // A taskling's runs are on its row (its stats).
                | Call::RunStart { .. }
                | Call::RunStop { .. }
                | Call::RunDone { .. }
                | Call::RunRemove { .. }
        )
    }

    /// The run this call may change, so clients can be told: `Some("")` for
    /// `run.start`, whose ID is only known afterwards.
    pub fn run_changed(&self) -> Option<String> {
        match self {
            Call::RunStart { .. } => Some(String::new()),
            Call::RunApprove { id, .. }
            | Call::RunReject { id, .. }
            | Call::RunStop { id }
            | Call::RunDone { id }
            | Call::RunRemove { id, .. } => Some(id.clone()),
            _ => None,
        }
    }

    /// The hatch attempt this call may change, so clients can be told:
    /// `Some("")` for `hatch.start`, whose ID is only known afterwards.
    pub fn hatch_changed(&self) -> Option<String> {
        match self {
            Call::HatchStart { .. } => Some(String::new()),
            Call::HatchEdit { id, .. }
            | Call::HatchQuestions { id }
            | Call::HatchBack { id, .. }
            | Call::HatchAnswer { id, .. }
            | Call::HatchInstall { id, .. }
            | Call::HatchRetry { id }
            | Call::HatchCancel { id }
            | Call::HatchDiscard { id } => Some(id.clone()),
            _ => None,
        }
    }
}

/// Why a request failed. Callers branch on the kind; the code and message
/// are derived in one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    Parse,
    InvalidRequest,
    MethodNotFound(String),
    InvalidParams(String),
    HelloRequired,
    ProtocolMismatch {
        ours: u32,
        theirs: u32,
    },
    /// The request was fine but doing it failed (tmux, the file system).
    Failed(String),
    /// Not allowed on this connection (a run's, or not a run's).
    Forbidden(String),
    /// Would discard work; the same call with `force` does it.
    NeedsForce(String),
}

impl ErrorKind {
    /// JSON-RPC's codes, and our own in the server range.
    pub fn code(&self) -> i64 {
        match self {
            ErrorKind::Parse => -32700,
            ErrorKind::InvalidRequest => -32600,
            ErrorKind::MethodNotFound(_) => -32601,
            ErrorKind::InvalidParams(_) => -32602,
            ErrorKind::HelloRequired => -32000,
            ErrorKind::ProtocolMismatch { .. } => -32001,
            ErrorKind::Failed(_) => -32002,
            ErrorKind::Forbidden(_) => -32003,
            ErrorKind::NeedsForce(_) => -32004,
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorKind::Parse => write!(f, "the message isn't valid JSON"),
            ErrorKind::InvalidRequest => write!(f, "the message isn't a JSON-RPC 2.0 request"),
            ErrorKind::MethodNotFound(method) => write!(f, "no method `{method}`"),
            // Said to the user as it is: the code says what kind it is.
            ErrorKind::InvalidParams(why) => write!(f, "{why}"),
            ErrorKind::HelloRequired => write!(f, "send `hello` first"),
            ErrorKind::ProtocolMismatch { ours, theirs } => {
                write!(f, "the daemon speaks protocol {ours}, the client {theirs}")
            }
            ErrorKind::Failed(why) | ErrorKind::Forbidden(why) | ErrorKind::NeedsForce(why) => {
                write!(f, "{why}")
            }
        }
    }
}

/// A request's ID and what it asks for, or the ID (if any) and why it can't
/// be served.
pub fn decode(line: &str) -> Result<(Value, Call), (Value, ErrorKind)> {
    let value: Value = serde_json::from_str(line).map_err(|_| (Value::Null, ErrorKind::Parse))?;
    let id = value.get("id").cloned().unwrap_or(Value::Null);
    let method = match (&value["jsonrpc"], value["method"].as_str()) {
        (Value::String(v), Some(method)) if v == "2.0" && !id.is_null() => method,
        _ => return Err((id, ErrorKind::InvalidRequest)),
    };
    let params = &value["params"];
    let call = match method {
        "hello" => {
            let protocol = params["protocol"]
                .as_u64()
                .and_then(|p| u32::try_from(p).ok())
                .ok_or_else(|| {
                    (
                        id.clone(),
                        ErrorKind::InvalidParams("`protocol` must be a number".into()),
                    )
                })?;
            Call::Hello {
                protocol,
                events: params["events"] == true,
                run: optional_string(&id, params, "run")?,
            }
        }
        "daemon.status" => Call::DaemonStatus,
        "daemon.check" => Call::DaemonCheck,
        "daemon.stop" => Call::DaemonStop,
        "session.list" => Call::SessionList,
        "session.importable" => Call::SessionImportable,
        "session.import" => Call::SessionImport {
            id: string(&id, params, "id")?,
        },
        "session.open" => {
            let bad = |why: &str| (id.clone(), ErrorKind::InvalidParams(why.to_owned()));
            let cwd = params["cwd"]
                .as_str()
                .ok_or_else(|| bad("`cwd` must be a string"))?
                .to_owned();
            let args = match &params["args"] {
                Value::Null => Vec::new(),
                Value::Array(items) => items
                    .iter()
                    .map(|a| a.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| bad("`args` must be strings"))?,
                _ => return Err(bad("`args` must be a list")),
            };
            Call::SessionOpen { cwd, args }
        }
        "session.turns" => {
            let session = params["id"].as_str().ok_or_else(|| {
                (
                    id.clone(),
                    ErrorKind::InvalidParams("`id` must be a string".into()),
                )
            })?;
            Call::SessionTurns {
                id: session.to_owned(),
            }
        }
        "hatch.start" => Call::HatchStart {
            session: string(&id, params, "session")?,
            from: optional_number(&id, params, "from")?,
            to: optional_number(&id, params, "to")?,
            describe: optional_string(&id, params, "describe")?,
        },
        "hatch.get" => Call::HatchGet {
            id: string(&id, params, "id")?,
        },
        "hatch.list" => Call::HatchList,
        "hatch.edit" => Call::HatchEdit {
            id: string(&id, params, "id")?,
            draft: params["draft"].clone(),
        },
        "hatch.questions" => Call::HatchQuestions {
            id: string(&id, params, "id")?,
        },
        "hatch.back" => Call::HatchBack {
            id: string(&id, params, "id")?,
            to: string(&id, params, "to")?,
        },
        "hatch.answer" => Call::HatchAnswer {
            id: string(&id, params, "id")?,
            answers: params["answers"].clone(),
        },
        "hatch.install" => Call::HatchInstall {
            id: string(&id, params, "id")?,
            name: string(&id, params, "name")?,
            look: params.get("look").cloned(),
            browser_actions: match params.get("browser_actions") {
                None => Default::default(),
                Some(v) => serde_json::from_value(v.clone()).map_err(|_| {
                    (
                        id.clone(),
                        ErrorKind::InvalidParams(
                            "`browser_actions` must be \"ask\" or \"allow\"".into(),
                        ),
                    )
                })?,
            },
        },
        "hatch.discard" => Call::HatchDiscard {
            id: string(&id, params, "id")?,
        },
        "taskling.list" => Call::TasklingList,
        "taskling.get" => Call::TasklingGet {
            name: string(&id, params, "name")?,
        },
        "taskling.origin" => Call::TasklingOrigin {
            name: string(&id, params, "name")?,
        },
        "taskling.save" => Call::TasklingSave {
            name: string(&id, params, "name")?,
            taskling: params["taskling"].clone(),
        },
        "taskling.look" => Call::TasklingLook {
            name: string(&id, params, "name")?,
            look: params["look"].clone(),
        },
        "taskling.remove" => Call::TasklingRemove {
            name: string(&id, params, "name")?,
        },
        "taskling.pause" => Call::TasklingPause {
            name: string(&id, params, "name")?,
            paused: params["paused"].as_bool().ok_or_else(|| {
                (
                    id.clone(),
                    ErrorKind::InvalidParams("`paused` must be true or false".into()),
                )
            })?,
        },
        "taskling.rollback" => {
            let version = |key: &str| -> Result<u32, Bad> {
                optional_number(&id, params, key)?
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| {
                        (
                            id.clone(),
                            ErrorKind::InvalidParams(format!("`{key}` must be a version number")),
                        )
                    })
            };
            Call::TasklingRollback {
                name: string(&id, params, "name")?,
                to: version("to")?,
                version: version("version")?,
            }
        }
        "share.list" => Call::ShareList,
        "share.get" => Call::ShareGet {
            repo: string(&id, params, "repo")?,
            name: string(&id, params, "name")?,
        },
        "share.add" => Call::ShareAdd {
            repo: string(&id, params, "repo")?,
            name: string(&id, params, "name")?,
            text: string(&id, params, "text")?,
        },
        "share.preview" => Call::SharePreview {
            name: string(&id, params, "name")?,
            repo: string(&id, params, "repo")?,
        },
        "share.write" => Call::ShareWrite {
            name: string(&id, params, "name")?,
            repo: string(&id, params, "repo")?,
            text: string(&id, params, "text")?,
            replaces: params["replaces"].as_str().map(str::to_owned),
        },
        "teach.start" => Call::TeachStart {
            name: string(&id, params, "name")?,
            session: string(&id, params, "session")?,
            from: optional_number(&id, params, "from")?,
            to: optional_number(&id, params, "to")?,
        },
        "teach.apply" => Call::TeachApply {
            name: string(&id, params, "name")?,
            id: string(&id, params, "id")?,
        },
        "teach.dismiss" => Call::TeachDismiss {
            name: string(&id, params, "name")?,
            id: string(&id, params, "id")?,
        },
        "automation.set" => Call::AutomationSet {
            name: string(&id, params, "name")?,
            automation: params["automation"].clone(),
        },
        "automation.clear" => Call::AutomationClear {
            name: string(&id, params, "name")?,
        },
        "automation.seen" => Call::AutomationSeen {
            name: string(&id, params, "name")?,
        },
        "settings.get" => Call::SettingsGet,
        "settings.set" => Call::SettingsSet {
            settings: params["settings"].clone(),
        },
        "hatch.retry" => Call::HatchRetry {
            id: string(&id, params, "id")?,
        },
        "hatch.cancel" => Call::HatchCancel {
            id: string(&id, params, "id")?,
        },
        "run.start" => Call::RunStart {
            taskling: string(&id, params, "taskling")?,
            repo: optional_string(&id, params, "repo")?,
            folder: optional_string(&id, params, "folder")?,
            base: optional_string(&id, params, "base")?,
            note: optional_string(&id, params, "note")?,
            version: optional_number(&id, params, "version")?
                .map(|v| u32::try_from(v).unwrap_or(u32::MAX)),
            // Only the daemon's automation starts `schedule` or `event` runs.
            started_by: match &params["started_by"] {
                Value::Null => super::runs::StartedBy::Manual,
                Value::String(s) if s == "manual" => super::runs::StartedBy::Manual,
                Value::String(s) if s == "test" => super::runs::StartedBy::Test,
                Value::String(s) if s == "replay" => super::runs::StartedBy::Replay,
                _ => {
                    return Err((
                        id,
                        ErrorKind::InvalidParams(
                            "`started_by` is `manual`, `test` or `replay`".into(),
                        ),
                    ));
                }
            },
            inputs: match &params["inputs"] {
                Value::Null => Vec::new(),
                Value::Object(map) => map
                    .iter()
                    .map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| {
                        (
                            id.clone(),
                            ErrorKind::InvalidParams("`inputs` values must be strings".into()),
                        )
                    })?,
                _ => {
                    return Err((
                        id,
                        ErrorKind::InvalidParams("`inputs` must be an object".into()),
                    ));
                }
            },
        },
        "run.list" => Call::RunList,
        "run.get" => Call::RunGet {
            id: string(&id, params, "id")?,
        },
        "run.file" => Call::RunFile {
            id: string(&id, params, "id")?,
            path: string(&id, params, "path")?,
        },
        "run.stop" => Call::RunStop {
            id: string(&id, params, "id")?,
        },
        "run.done" => Call::RunDone {
            id: string(&id, params, "id")?,
        },
        "run.checkpoint" => Call::RunCheckpoint {
            summary: string(&id, params, "summary")?,
            branch: optional_string(&id, params, "branch")?,
        },
        "run.approve" => Call::RunApprove {
            id: string(&id, params, "id")?,
            oid: string(&id, params, "oid")?,
            // Both, always: an approval names what the user was shown.
            from: string(&id, params, "from")?,
            to: string(&id, params, "to")?,
        },
        "run.remove" => Call::RunRemove {
            id: string(&id, params, "id")?,
            force: params["force"] == true,
        },
        "run.diff" => Call::RunDiff {
            id: string(&id, params, "id")?,
        },
        "run.compare" => Call::RunCompare {
            id: string(&id, params, "id")?,
        },
        "run.reject" => Call::RunReject {
            id: string(&id, params, "id")?,
            oid: string(&id, params, "oid")?,
            reason: optional_string(&id, params, "reason")?,
        },
        "session.close" => {
            let session = params["id"].as_str().ok_or_else(|| {
                (
                    id.clone(),
                    ErrorKind::InvalidParams("`id` must be a string".into()),
                )
            })?;
            Call::SessionClose {
                id: session.to_owned(),
            }
        }
        "session.remove" => Call::SessionRemove {
            id: string(&id, params, "id")?,
        },
        other => return Err((id, ErrorKind::MethodNotFound(other.to_owned()))),
    };
    Ok((id, call))
}

type Bad = (Value, ErrorKind);

fn string(id: &Value, params: &Value, key: &str) -> Result<String, Bad> {
    params[key].as_str().map(str::to_owned).ok_or_else(|| {
        (
            id.clone(),
            ErrorKind::InvalidParams(format!("`{key}` must be a string")),
        )
    })
}

fn optional_string(id: &Value, params: &Value, key: &str) -> Result<Option<String>, Bad> {
    match &params[key] {
        Value::Null => Ok(None),
        _ => string(id, params, key).map(Some),
    }
}

fn optional_number(id: &Value, params: &Value, key: &str) -> Result<Option<usize>, Bad> {
    match &params[key] {
        Value::Null => Ok(None),
        value => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| {
                (
                    id.clone(),
                    ErrorKind::InvalidParams(format!("`{key}` must be a whole number")),
                )
            }),
    }
}

/// A request line, as a client sends it.
pub fn request(id: u64, method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

/// A message the daemon pushes without being asked (a JSON-RPC
/// notification): `sessions`, and later `hatch`, `run`, `tasklings`.
pub fn notification(method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string()
}

/// The `hatch` notification for an attempt that no longer exists: not a
/// snapshot, just its ID and the stage `discarded`.
pub fn hatch_discarded(attempt: &str) -> String {
    notification("hatch", json!({ "id": attempt, "stage": "discarded" }))
}

/// A success response line.
/// Tells clients a run was removed (anywhere).
pub fn run_removed(run: &str) -> String {
    notification("run", json!({ "id": run, "status": "removed" }))
}

pub fn result(id: &Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

/// An error response line.
pub fn error(id: &Value, kind: &ErrorKind) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": kind.code(), "message": kind.to_string() },
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    /// One sample of every message, pinned in `fixtures/protocol/`.
    fn samples() -> Vec<(&'static str, String)> {
        let id = json!(1);
        vec![
            (
                "hello.request.json",
                request(1, "hello", json!({ "protocol": PROTOCOL })),
            ),
            (
                "hello.result.json",
                result(
                    &id,
                    json!({
                        "protocol": PROTOCOL,
                        "build": "0.1.0+1a2b",
                        "exe": "/Applications/Tasklings.app/Contents/MacOS/tasklings",
                        "pid": 4242,
                    }),
                ),
            ),
            (
                "daemon.status.request.json",
                request(2, "daemon.status", json!({})),
            ),
            (
                "daemon.status.result.json",
                result(
                    &json!(2),
                    json!({
                        "protocol": PROTOCOL,
                        "build": "0.1.0+1a2b",
                        "exe": "/Applications/Tasklings.app/Contents/MacOS/tasklings",
                        "pid": 4242,
                        "started_ms": 1_795_000_000_000u64,
                        "clients": 1,
                        "tools": [
                            {"name": "claude", "version": "2.1.328 (Claude Code)", "required": true, "why": null},
                            {"name": "codex", "version": null, "required": false, "why": "Codex support arrives in M2"},
                            {"name": "tmux", "version": "tmux 3.5a", "required": true, "why": null},
                            {"name": "git", "version": "git version 2.50.1", "required": true, "why": null},
                            {"name": "gh", "version": "gh version 2.80.0 (2026-10-01)", "required": false, "why": "needed for tasklings that work with GitHub"},
                        ],
                        "claude_settings": {
                            "path": "/Users/me/.claude/settings.json",
                            "problem": "turns on disableAllHooks, which would switch off the checks on every run; runs won't start until it's removed",
                        },
                    }),
                ),
            ),
            (
                "daemon.check.request.json",
                request(4, "daemon.check", json!({})),
            ),
            (
                "daemon.check.result.json",
                result(&json!(4), json!({ "checking": true })),
            ),
            (
                "daemon.stop.request.json",
                request(3, "daemon.stop", json!({})),
            ),
            (
                "daemon.stop.result.json",
                result(&json!(3), json!({ "stopping": true })),
            ),
            (
                "error.hello-required.json",
                error(&id, &ErrorKind::HelloRequired),
            ),
            (
                "error.method-not-found.json",
                error(&id, &ErrorKind::MethodNotFound("x.y".into())),
            ),
            ("error.parse.json", error(&Value::Null, &ErrorKind::Parse)),
            (
                "session.open.request.json",
                request(
                    4,
                    "session.open",
                    json!({ "cwd": "/Users/me/project", "args": ["--model", "opus"] }),
                ),
            ),
            (
                "session.open.result.json",
                result(
                    &json!(4),
                    json!({ "id": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5" }),
                ),
            ),
            (
                "session.importable.result.json",
                result(
                    &json!(40),
                    json!({
                        "sessions": [
                            {
                                "id": "00000000-0000-7000-8000-000000000001",
                                "from": "codex",
                                "folder": "~/project",
                                "modified_ms": 1_795_078_341_000u64,
                                "bytes": null,
                                "importing": false,
                                "error": null,
                            },
                            {
                                "id": "be9c6326-a49d-45c0-97e8-58b9fad03346",
                                "from": "claude",
                                "folder": "~/code-project",
                                "modified_ms": 1_795_039_445_123u64,
                                "bytes": 48_213,
                                "importing": false,
                                "error": null,
                            },
                        ],
                        "codex": { "listing": false, "error": null },
                    }),
                ),
            ),
            (
                "session.import.request.json",
                request(41, "session.import", json!({ "id": "be9c6326-a49d-45c0-97e8-58b9fad03346" })),
            ),
            (
                "session.import.result.json",
                result(&json!(41), json!({ "id": "be9c6326-a49d-45c0-97e8-58b9fad03346" })),
            ),
            (
                "session.list.request.json",
                request(5, "session.list", json!({})),
            ),
            (
                "sessions.notification.json",
                notification(
                    "sessions",
                    json!({ "sessions": [{
                        "id": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5",
                        "term": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5",
                        "live": true,
                        "cwd": "/Users/me/project",
                        "started_ms": 1_795_000_000_000u64,
                        "turns": 2,
                        "replies": 1,
                        "title": "Fix the failing tests",
                        "waiting": null,
                        "looks_repeatable": true,
                        "imported": false,
                    }] }),
                ),
            ),
            (
                "session.close.request.json",
                request(
                    6,
                    "session.close",
                    json!({ "id": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5" }),
                ),
            ),
            (
                "session.close.result.json",
                result(&json!(6), json!({ "closed": true })),
            ),
            (
                "session.remove.request.json",
                request(
                    32,
                    "session.remove",
                    json!({ "id": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5" }),
                ),
            ),
            (
                "session.remove.result.json",
                result(&json!(32), json!({ "removed": true })),
            ),
            (
                "session.turns.request.json",
                request(
                    7,
                    "session.turns",
                    json!({ "id": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5" }),
                ),
            ),
            (
                "session.turns.result.json",
                result(
                    &json!(7),
                    json!({
                        "id": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5",
                        "term": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5",
                        "cwd": "/Users/me/project",
                        "started_ms": 1_795_000_000_000u64,
                        "waiting": "Bash",
                        "looks_repeatable": false,
                        "imported": { "from": "codex", "version": "0.166.0", "skipped": 0 },
                        "turns": [{
                            "number": 1,
                            "prompt": "Fix the failing tests",
                            "reply": null,
                            "finished": false,
                            "actions": [
                                { "tool": "Read", "what": "src/totals.ts", "outcome": "ok", "error": null },
                                { "tool": "Bash", "what": "git push", "outcome": "no_result", "error": null },
                            ],
                        }],
                    }),
                ),
            ),
            (
                "hatch.start.request.json",
                request(
                    8,
                    "hatch.start",
                    json!({ "session": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5", "from": 1, "to": 2, "describe": "Land fixes my way" }),
                ),
            ),
            (
                "hatch.start.result.json",
                result(
                    &json!(8),
                    json!({ "id": "9b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4" }),
                ),
            ),
            (
                "hatch.notification.json",
                notification("hatch", hatch_sample()),
            ),
            (
                "hatch.discarded.notification.json",
                hatch_discarded("9b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4"),
            ),
            (
                "hatch.edit.request.json",
                request(
                    9,
                    "hatch.edit",
                    json!({ "id": "9b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4", "draft": hatch_sample()["draft"] }),
                ),
            ),
            (
                "hatch.back.request.json",
                request(
                    9,
                    "hatch.back",
                    json!({ "id": "9b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4", "to": "review" }),
                ),
            ),
            (
                "hatch.answer.request.json",
                request(
                    10,
                    "hatch.answer",
                    json!({
                        "id": "9b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4",
                        "answers": { "answers": [{ "option": 2 }, { "other": "only on Fridays" }], "never": "never force-push" },
                    }),
                ),
            ),
            (
                "hatch.install.request.json",
                request(
                    11,
                    "hatch.install",
                    json!({
                        "id": "9b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4",
                        "name": "fix-tests",
                        "look": { "species": "moth", "body": "#3E8E86", "shell": "#E2B13C", "pattern": "dots", "eyes": "round" },
                        "browser_actions": "allow",
                    }),
                ),
            ),
            (
                "hatch.install.result.json",
                result(
                    &json!(11),
                    json!({
                        "name": "fix-tests",
                        "spec": "/Users/me/.tasklings/tasklings/fix-tests/taskling.toml",
                        "files": ["/Users/me/.claude/skills/fix-tests/.tasklings", "/Users/me/.claude/skills/fix-tests/SKILL.md"],
                        "dropped_tools": [],
                    }),
                ),
            ),
            (
                "error.invalid-params.json",
                error(
                    &id,
                    &ErrorKind::InvalidParams("the hatch is at `review`, not `interview`".into()),
                ),
            ),
            (
                "hatch.get.result.json",
                result(&json!(12), {
                    // At step 4: the final recipe and what pass 3 changed.
                    let mut naming = hatch_sample();
                    let mut final_draft = sample_draft();
                    final_draft.steps.push(tasklings_core::distill::Step {
                        text: "Report back".into(),
                        turns: vec![2],
                    });
                    // A reworded step, and the publishing mode set.
                    final_draft.steps[0].text.push_str(" with unittest");
                    final_draft.publish = Some(tasklings_core::spec::Publish::Pr);
                    naming["stage"] = json!("naming");
                    naming["answers"] = json!({ "answers": [{ "option": 1 }], "never": null });
                    naming["changes"] = serde_json::to_value(tasklings_core::distill::changes(
                        &sample_draft(),
                        &final_draft,
                    ))
                    .unwrap();
                    // With a final recipe come what a run of it could and
                    // couldn't do, as `hatch.get` sends them.
                    let final_taskling =
                        final_draft.to_taskling(tasklings_core::spec::Engine::Claude);
                    naming["gh_writes"] =
                        json!(tasklings_core::spec::gh_writes(&final_taskling));
                    naming["allowed"] =
                        json!(tasklings_core::compile::run_allowed(&final_taskling));
                    naming["mode"] = json!("default");
                    naming["final"] = serde_json::to_value(final_draft).unwrap();
                    naming
                }),
            ),
            (
                "hatch.discard.request.json",
                request(
                    13,
                    "hatch.discard",
                    json!({ "id": "9b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4" }),
                ),
            ),
            (
                "hatch.discard.result.json",
                result(&json!(13), json!({ "discarded": true })),
            ),
            (
                "run.start.request.json",
                request(
                    30,
                    "run.start",
                    json!({
                        "taskling": "greenlight",
                        "repo": "/Users/me/project",
                        "base": "main",
                        "inputs": { "package": "web" },
                    }),
                ),
            ),
            (
                "run.start.result.json",
                result(
                    &json!(30),
                    json!({
                        "id": "a5f6fcaf",
                        "session": "f71c8a52-164e-4f46-802d-562d0b4ebf40",
                        "branch": "tl/greenlight/a5f6fcaf",
                        "worktree": "/Users/me/.tasklings-worktrees/project-a5f6fcaf",
                    }),
                ),
            ),
            (
                "run.list.result.json",
                result(
                    &json!(31),
                    json!({ "runs": [super::super::runs::view(&super::super::runs::Run {
                        id: "a5f6fcaf".into(),
                        taskling: "greenlight".into(),
                        version: 3,
                        repo: "/Users/me/project".into(),
                        worktree: "/Users/me/.tasklings-worktrees/project-a5f6fcaf".into(),
                        branch: "tl/greenlight/a5f6fcaf".into(),
                        base: "main".into(),
                        base_oid: "1f0c6a3d2b8e4f5a6b7c8d9e0f1a2b3c4d5e6f7a".into(),
                        publish: Default::default(),
                        remote: Some(super::super::runs::Remote {
                            name: "origin".into(),
                            push_url: "git@github.com:me/project.git".into(),
                        }),
                        url_config: String::new(),
                        pushed: Vec::new(),
                        remote_branches: Vec::new(),
                        creating: Vec::new(),
                        session: "f71c8a52-164e-4f46-802d-562d0b4ebf40".into(),
                        started_ms: 1_795_000_000_000,
                        checkpoint: None,
                        rejected: None,
                        start_error: None,
                        launched: true,
                        stopped_ms: None,
                        done_ms: None,
                        done_when: "Package tests pass and a draft PR links the CI run.".into(),
                        published: None,
                        started_by: super::super::runs::StartedBy::Manual,
                        traced: true,
                        last_published_ms: None,
                        folder: None,
                        replay: None,
                        taught_ms: None,
                        closed: None,
                        note: String::new(),
                        look: Some(tasklings_core::spec::Look { species: "moth".into(), body: "#3E8E86".into(), shell: "#E2B13C".into(), pattern: "dots".into(), eyes: "round".into() }),
                        cost_usd: None,
                    }, "running", false)] }),
                ),
            ),
            (
                "run.start.folder.request.json",
                request(
                    30,
                    "run.start",
                    json!({ "taskling": "afternoon-walk", "folder": "/Users/me/Walks", "note": "I'm free after 3 today." }),
                ),
            ),
            (
                "run.start.folder.result.json",
                result(
                    &json!(30),
                    json!({
                        "id": "b7e2d104",
                        "session": "0c2f9a61-5d3e-4b8a-9f17-6e4c2b1d8a90",
                        "output": "/Users/me/Walks/afternoon-walk-2026-12-16-1400",
                    }),
                ),
            ),
            (
                "run.get.folder.result.json",
                result(&json!(32), {
                    let mut run = super::super::runs::view(&super::super::runs::Run {
                        id: "b7e2d104".into(),
                        taskling: "afternoon-walk".into(),
                        version: 1,
                        repo: String::new(),
                        worktree: String::new(),
                        branch: String::new(),
                        base: String::new(),
                        base_oid: String::new(),
                        publish: Default::default(),
                        remote: None,
                        url_config: String::new(),
                        pushed: Vec::new(),
                        remote_branches: Vec::new(),
                        creating: Vec::new(),
                        session: "0c2f9a61-5d3e-4b8a-9f17-6e4c2b1d8a90".into(),
                        started_ms: 1_795_000_000_000,
                        checkpoint: None,
                        rejected: None,
                        start_error: None,
                        launched: true,
                        stopped_ms: None,
                        done_ms: None,
                        done_when: "The note says when to walk, or that nothing fits.".into(),
                        published: None,
                        started_by: super::super::runs::StartedBy::Schedule,
                        traced: true,
                        last_published_ms: None,
                        replay: None,
                        taught_ms: None,
                        folder: Some(super::super::runs::FolderRun {
                            folder: "/Users/me/Walks".into(),
                            output: "/Users/me/Walks/afternoon-walk-2026-12-16-1400".into(),
                        }),
                        closed: Some(super::super::runs::Closed {
                            ms: 1_795_000_090_000,
                            why: super::super::runs::Closure::Finished,
                        }),
                        note: "I'm free after 3 today.".into(),
                        look: None,
                        cost_usd: Some(0.0193),
                    }, "ended", false);
                    run["reply"] = json!("Leave at 4:00 pm. No backup: noon to 3 pm are too windy.");
                    run["files"] = json!(["walk.md"]);
                    run["more_files"] = json!(false);
                    run["steers"] = json!([{ "kind": "typed", "text": "Start with the driest hour" }]);
                    run["result_error"] = Value::Null;
                    run
                }),
            ),
            (
                "hello.run.request.json",
                request(
                    1,
                    "hello",
                    json!({ "protocol": PROTOCOL, "run": "a5f6fcaf" }),
                ),
            ),
            (
                "run.checkpoint.request.json",
                request(
                    33,
                    "run.checkpoint",
                    json!({ "summary": "Fixed the flaky test and added a regression test.", "branch": "fix/flaky-test" }),
                ),
            ),
            (
                "run.checkpoint.result.json",
                result(
                    &json!(33),
                    json!({ "text": "Approved and published: 9c1e2f4 is on tl/greenlight/a5f6fcaf, and the pull request is https://github.com/me/project/pull/7. Your work is done unless the user asks for more." }),
                ),
            ),
            (
                "run.approve.request.json",
                request(
                    34,
                    "run.approve",
                    json!({ "id": "a5f6fcaf", "oid": "9c1e2f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e", "from": "1f0c6a3d2b8e4f5a6b7c8d9e0f1a2b3c4d5e6f7a", "to": "fix/flaky-test" }),
                ),
            ),
            (
                "run.reject.request.json",
                request(
                    35,
                    "run.reject",
                    json!({ "id": "a5f6fcaf", "oid": "9c1e2f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e", "reason": "add a regression test" }),
                ),
            ),
            (
                "run.notification.json",
                notification(
                    "run",
                    super::super::runs::view(
                        &super::super::runs::Run {
                            id: "a5f6fcaf".into(),
                            taskling: "greenlight".into(),
                            version: 3,
                            repo: "/Users/me/project".into(),
                            worktree: "/Users/me/.tasklings-worktrees/project-a5f6fcaf".into(),
                            branch: "tl/greenlight/a5f6fcaf".into(),
                            base: "main".into(),
                            base_oid: "1f0c6a3d2b8e4f5a6b7c8d9e0f1a2b3c4d5e6f7a".into(),
                        publish: Default::default(),
                            remote: Some(super::super::runs::Remote {
                                name: "origin".into(),
                                push_url: "git@github.com:me/project.git".into(),
                            }),
                            url_config: String::new(),
                            pushed: vec!["9c1e2f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e".into()],
                            remote_branches: vec!["fix/flaky-test".into()],
                            creating: Vec::new(),
                            session: "f71c8a52-164e-4f46-802d-562d0b4ebf40".into(),
                            started_ms: 1_795_000_000_000,
                            checkpoint: Some(super::super::runs::Checkpoint {
                                branch: "tl/greenlight/a5f6fcaf".into(),
                                oid: "9c1e2f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e".into(),
                                from: "1f0c6a3d2b8e4f5a6b7c8d9e0f1a2b3c4d5e6f7a".into(),
                                summary: "Fixed the flaky test and added a regression test.".into(),
                                publish_as: Some("fix/flaky-test".into()),
                                untracked: vec!["__pycache__/calc.cpython-313.pyc".into()],
                                refused: vec!["Bash: npm publish — npm publish* needs you first; this run started on its own and nobody can answer, so it's refused".into()],
                                asked_ms: 1_795_000_600_000,
                                approved_ms: Some(1_795_000_700_000),
                                push: Some(super::super::runs::Outcome {
                                    ok: true,
                                    detail: "pushed to git@github.com:me/project.git".into(),
                                    url: None,
                                }),
                                pr: Some(super::super::runs::Outcome {
                                    ok: false,
                                    detail: "gh pr failed: no default repository".into(),
                                    url: None,
                                }),
                            }),
                            rejected: None,
                            start_error: None,
                            launched: true,
                            stopped_ms: None,
                            done_ms: None,
                            done_when: "Package tests pass and a draft PR links the CI run.".into(),
                            published: Some(super::super::runs::Publication {
                                ms: 1_795_000_720_000,
                                to: "fix/flaky-test".into(),
                                url: Some("https://github.com/me/project/pull/7".into()),
                            }),
                            started_by: super::super::runs::StartedBy::Schedule,
                            traced: true,
                            last_published_ms: Some(1_795_000_720_000),
                            folder: None,
                            replay: None,
                        taught_ms: None,
                            closed: None,
                            note: String::new(),
                            look: None,
                            cost_usd: None,
                        },
                        "running",
                        false,
                    ),
                ),
            ),
            (
                "error.forbidden.json",
                error(
                    &id,
                    &ErrorKind::Forbidden(
                        "this connection belongs to a run, which can only call run.checkpoint"
                            .into(),
                    ),
                ),
            ),
            (
                "run.diff.result.json",
                result(
                    &json!(36),
                    json!({
                        "oid": "9c1e2f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e",
                        "from": "1f0c6a3d2b8e4f5a6b7c8d9e0f1a2b3c4d5e6f7a",
                        "branch": "fix/flaky-test",
                        "remote": "git@github.com:me/project.git",
                        "commits": [{ "oid": "9c1e2f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e", "subject": "Add a note", "before_run": false }],
                        "total_commits": 1,
                        "stat": " README.md | 1 +\n 1 file changed, 1 insertion(+)",
                        "patch": "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1 +1,2 @@\n hi\n+Note: third run",
                        "truncated": false,
                    }),
                ),
            ),
            (
                "taskling.origin.result.json",
                result(
                    &json!(45),
                    json!({
                        "repo": "/Users/me/project",
                        "start": "1f0c6a3d2b8e4f5a6b7c8d9e0f1a2b3c4d5e6f7a",
                        "subject": "Add the pricing table",
                        "started_ms": 1_763_460_000_000_u64,
                        "committed": true,
                    }),
                ),
            ),
            (
                "run.start.replay.request.json",
                request(
                    46,
                    "run.start",
                    json!({ "taskling": "greenlight", "inputs": {}, "version": 2, "started_by": "replay" }),
                ),
            ),
            (
                "run.compare.request.json",
                request(47, "run.compare", json!({ "id": "a5f6fcaf" })),
            ),
            (
                "run.compare.result.json",
                result(
                    &json!(47),
                    json!({
                        "start": "1f0c6a3d2b8e4f5a6b7c8d9e0f1a2b3c4d5e6f7a",
                        "subject": "Add the pricing table",
                        "session": {
                            "oid": "7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b",
                            "files": ["CHANGELOG.md", "pricing.py"],
                        },
                        "replay": {
                            "oid": "9c1e2f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e",
                            "files": ["pricing.py"],
                            "uncommitted": false,
                        },
                        "patch": "diff --git a/CHANGELOG.md b/CHANGELOG.md\n--- a/CHANGELOG.md\n+++ b/CHANGELOG.md\n@@ -1,2 +1 @@\n # Changelog\n-- Fix the total",
                        "truncated": false,
                    }),
                ),
            ),
            (
                "run.diff.request.json",
                request(36, "run.diff", json!({ "id": "a5f6fcaf" })),
            ),
            (
                "error.needs-force.json",
                error(
                    &id,
                    &ErrorKind::NeedsForce(
                        "its worktree has uncommitted changes; remove it anyway to discard them:\n?? scratch.txt".into(),
                    ),
                ),
            ),
            (
                "run.remove.request.json",
                request(
                    37,
                    "run.remove",
                    json!({ "id": "a5f6fcaf", "force": false }),
                ),
            ),
            (
                "run.remove.result.json",
                result(
                    &json!(37),
                    json!({ "removed": true, "kept_branch": "tl/greenlight/a5f6fcaf", "remote_branches": ["fix/flaky-test"] }),
                ),
            ),
            ("run.removed.notification.json", run_removed("a5f6fcaf")),
            (
                "run.stop.result.json",
                result(&json!(32), json!({ "stopped": true })),
            ),
            (
                "run.done.request.json",
                request(33, "run.done", json!({ "id": "a5f6fcaf" })),
            ),
            (
                "run.file.request.json",
                request(
                    34,
                    "run.file",
                    json!({ "id": "b7e2d104", "path": "walk.md" }),
                ),
            ),
            (
                "run.file.result.json",
                result(
                    &json!(34),
                    json!({ "path": "walk.md", "text": "# Walk\n\nDry from 3pm.\n" }),
                ),
            ),
            (
                "tasklings.notification.json",
                notification("tasklings", tasklings_sample()),
            ),
            (
                "taskling.get.result.json",
                result(
                    &json!(14),
                    json!({
                        "taskling": serde_json::to_value(sample_taskling()).unwrap(),
                        "digest": tasklings_core::spec::digest(&sample_taskling()),
                        "gh_writes": ["gh workflow disable"],
                        "allowed": tasklings_core::compile::run_allowed(&sample_taskling()),
                        "mode": "auto",
                        "source": { "session": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5", "from": 1, "to": 2, "hatch": "9b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4" },
                        "added_from": null,
                        // The current row is the sample's own version (2).
                        "history": [
                            { "version": 2, "saved_ms": 1_795_000_500_000u64, "changes": ["steps", "tools"], "loads": true, "restores": null },
                            { "version": 1, "saved_ms": null, "changes": null, "loads": true, "restores": ["steps", "tools"] },
                        ],
                        "paused": false,
                        "stats": stats_sample(),
                        "runs": [record_sample()],
                        "suggestions": [
                            {
                                "id": "7d1e2f3a-4b5c-4d6e-8f70-81a2b3c4d5e6", "session": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5",
                                "from_version": 2, "started_ms": 1_795_000_800_000u64, "stage": "ready",
                                "changes": ["rules"],
                                "proposed": serde_json::to_value(sample_taskling()).unwrap(),
                                "stale": false,
                            },
                            {
                                "id": "8e2f3a4b-5c6d-4e7f-9081-92b3c4d5e6f7", "session": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5",
                                "from_version": 2, "started_ms": 1_795_000_700_000u64, "stage": "refused",
                                "loosens": [
                                    { "kind": "never_command_removed", "pattern": "git push --force*" },
                                    { "kind": "browser_site_added", "site": "x.com" },
                                ],
                            },
                        ],
                        "automation": {
                            "clean_needed": 3,
                            "automation": {
                                "version": 2, "repo": "/Users/me/project", "base": "main", "inputs": { "package": "web" },
                                "when": { "schedule": { "at": "09:00", "days": ["mon", "tue", "wed", "thu", "fri"] } },
                                "armed": { "day": 20773, "minute": 538 },
                            },
                            "stale": false,
                            "due_next": { "day": 20774, "minute": 540 },
                            "poll_error": null,
                            "error": null,
                            "fires": [
                                { "v": 1, "ts_ms": 1_795_131_600_000u64, "slot": { "day": 20774, "minute": 540 }, "outcome": "skipped", "why": "Claude Code would ask whether to trust /Users/me/project, and nobody would be there to answer: run it there by hand once and answer yes", "needs_you": true },
                                { "v": 1, "ts_ms": 1_795_045_200_000u64, "slot": { "day": 20773, "minute": 540 }, "outcome": "started", "run": "a5f6fcaf" },
                                { "v": 1, "ts_ms": 1_795_040_000_000u64, "event": "me/project@9c1e2f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e", "pr": 7, "outcome": "skipped", "why": "your local feature isn't at the commit that failed (9c1e2f4); it runs once you pull it" },
                            ],
                        },
                        "exports": {
                            "files": [
                                { "root": "claude", "path": "/Users/me/.claude/skills/fix-tests/SKILL.md", "text": "---\nname: fix-tests\n---\n", "on_disk": "same", "problem": null },
                                { "root": "agents", "path": "/Users/me/.agents/skills/fix-tests/SKILL.md", "text": "---\nname: fix-tests\n---\n", "on_disk": "unreadable", "problem": "Permission denied (os error 13)" },
                                { "root": "agents", "path": "/Users/me/.agents/skills/fix-tests/agents/openai.yaml", "text": "interface:\n", "on_disk": "missing", "problem": null },
                            ],
                            "dropped_tools": ["Bash(git push*)"],
                        },
                    }),
                ),
            ),
            (
                "taskling.pause.request.json",
                request(16, "taskling.pause", json!({ "name": "fix-tests", "paused": true })),
            ),
            (
                "taskling.pause.result.json",
                result(&json!(16), json!({ "paused": true })),
            ),
            (
                "taskling.rollback.request.json",
                request(17, "taskling.rollback", json!({ "name": "fix-tests", "to": 1, "version": 3 })),
            ),
            (
                "teach.start.request.json",
                request(20, "teach.start", json!({ "name": "fix-tests", "session": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5", "from": 1, "to": 2 })),
            ),
            (
                "teach.start.result.json",
                result(&json!(20), json!({ "id": "7d1e2f3a-4b5c-4d6e-8f70-81a2b3c4d5e6" })),
            ),
            (
                "share.list.result.json",
                result(
                    &json!(60),
                    json!({ "shared": [
                        { "repo": "/Users/me/project", "name": "fix-tests", "description": "Fix failing tests and land the fix on a branch.", "look": sample_taskling().look, "standing": "update" },
                        { "repo": "/Users/me/project", "name": "notes", "problem": "/Users/me/project/.tasklings/notes.toml: there are no steps" },
                    ] }),
                ),
            ),
            (
                "share.get.request.json",
                request(61, "share.get", json!({ "repo": "/Users/me/project", "name": "fix-tests" })),
            ),
            (
                "share.get.result.json",
                result(
                    &json!(61),
                    json!({
                        "repo": "/Users/me/project",
                        "text": "format = 1\nname = \"fix-tests\"\n",
                        "allowed": ["Read"],
                        "mode": "auto",
                        "gh_writes": [],
                        "taskling": sample_taskling(),
                        "standing": "update",
                        "current": { "taskling": sample_taskling(), "edited": true },
                        "changes": ["rules"],
                    }),
                ),
            ),
            (
                "share.add.request.json",
                request(62, "share.add", json!({ "repo": "/Users/me/project", "name": "fix-tests", "text": "format = 1\nname = \"fix-tests\"\n" })),
            ),
            (
                "share.preview.result.json",
                result(
                    &json!(63),
                    json!({
                        "repo": "/Users/me/project",
                        "path": "/Users/me/project/.tasklings/fix-tests.toml",
                        "same": false,
                        "replaces": null,
                        "ignored": false,
                        "personal": ["    \"Read /Users/me/notes.md\","],
                        "text": "format = 1\nname = \"fix-tests\"\n",
                    }),
                ),
            ),
            (
                "share.write.request.json",
                request(64, "share.write", json!({ "name": "fix-tests", "repo": "/Users/me/project", "text": "format = 1\nname = \"fix-tests\"\n", "replaces": null })),
            ),
            (
                "teach.apply.request.json",
                request(21, "teach.apply", json!({ "name": "fix-tests", "id": "7d1e2f3a-4b5c-4d6e-8f70-81a2b3c4d5e6" })),
            ),
            (
                "teach.apply.result.json",
                result(&json!(21), json!({ "files": [], "dropped_tools": [], "version": 3 })),
            ),
            (
                "teach.dismiss.request.json",
                request(22, "teach.dismiss", json!({ "name": "fix-tests", "id": "8e2f3a4b-5c6d-4e7f-9081-92b3c4d5e6f7" })),
            ),
            (
                "teach.dismiss.result.json",
                result(&json!(22), json!({ "dismissed": true })),
            ),
            (
                "automation.set.request.json",
                request(23, "automation.set", json!({ "name": "fix-tests", "automation": {
                    "version": 2, "digest": "5c2b9e0f7a1d3e84", "repo": "/Users/me/project", "base": "main", "inputs": { "package": "web" },
                    "when": { "schedule": { "at": "09:00", "days": ["mon", "tue", "wed", "thu", "fri"] } },
                    "force": true,
                } })),
            ),
            (
                // A folder taskling: a folder, no repository or branch.
                "automation.set.folder.request.json",
                request(29, "automation.set", json!({ "name": "afternoon-walk", "automation": {
                    "version": 1, "digest": "9e41c07b2a5d6f13", "folder": "/Users/me/Walks",
                    "when": { "schedule": { "at": "11:30", "days": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] } },
                } })),
            ),
            (
                // Once, at a set time, with a note for the run.
                "automation.set.once.request.json",
                request(31, "automation.set", json!({ "name": "coffee-papers", "automation": {
                    "version": 1, "digest": "3a7f0c92d4be6e15", "folder": "/Users/me/Papers",
                    "when": { "once": { "date": "2026-12-17", "at": "07:00" } },
                    "note": "Only transit papers this time.",
                } })),
            ),
            (
                "automation.clear.result.json",
                result(&json!(24), json!({ "cleared": true })),
            ),
            (
                // The result is the taskling's automation status, as
                // `taskling.get` carries it.
                "automation.seen.request.json",
                request(27, "automation.seen", json!({ "name": "fix-tests" })),
            ),
            (
                "settings.get.result.json",
                result(&json!(18), json!({ "settings": { "theme": "system", "mascots": true } })),
            ),
            (
                "settings.set.request.json",
                request(19, "settings.set", json!({ "settings": { "theme": "dark" } })),
            ),
            (
                "taskling.save.request.json",
                request(
                    15,
                    "taskling.save",
                    json!({ "name": "fix-tests", "taskling": serde_json::to_value(sample_taskling()).unwrap() }),
                ),
            ),
            (
                // The browser section, as the page saves it: its sites, and
                // actions allowed without asking.
                "taskling.save.browser.request.json",
                request(
                    15,
                    "taskling.save",
                    json!({ "name": "fix-tests", "taskling": serde_json::to_value({
                        let mut t = sample_taskling();
                        t.tools.browser.sites = vec!["x.com".into(), "news.ycombinator.com".into()];
                        t.tools.browser.actions = tasklings_core::spec::Actions::Allow;
                        t
                    }).unwrap() }),
                ),
            ),
            (
                "taskling.save.result.json",
                result(
                    &json!(15),
                    json!({ "files": [], "dropped_tools": [], "version": 3 }),
                ),
            ),
            (
                "error.failed.json",
                error(&id, &ErrorKind::Failed("tmux: no such session".into())),
            ),
        ]
    }

    fn sample_draft() -> tasklings_core::distill::Draft {
        use tasklings_core::distill::{Draft, DraftRule, LeftOut, Step};
        use tasklings_core::spec::{Checkpoint, Input, Never, Show};
        Draft {
            name: "fix-tests".into(),
            description: "Fix failing tests and land the fix on a branch.".into(),
            done_when: "Tests pass on a fix/ branch.".into(),
            steps: vec![Step {
                text: "Run the tests".into(),
                turns: vec![1],
            }],
            inputs: vec![Input {
                name: "topic".into(),
                default: "total-quantity".into(),
                from: None,
            }],
            rules: vec![DraftRule {
                text: "Never commit to main.".into(),
                turn: Some(2),
            }],
            checkpoints: vec![Checkpoint {
                before: vec!["git push*".into()],
                show: Show::Diff,
            }],
            publish: None,
            never: Never::default(),
            left_out: vec![LeftOut {
                turns: vec![1],
                why: "exploration".into(),
            }],
            assumed: vec!["Tests run with unittest.".into()],
        }
    }

    fn sample_questions() -> tasklings_core::distill::Questions {
        use tasklings_core::distill::{Choice, Question, Questions, Topic};
        Questions {
            questions: vec![Question {
                topic: Topic::Gates,
                text: "Before it pushes?".into(),
                options: vec![
                    Choice {
                        label: "Ask me first".into(),
                        detail: "Shows the diff and waits.".into(),
                    },
                    Choice {
                        label: "Never push".into(),
                        detail: "Pushing stays with you.".into(),
                    },
                ],
                recommended: None,
            }],
            not_asked: vec!["Commit messages stay short (not asked).".into()],
        }
    }

    fn sample_taskling() -> tasklings_core::spec::Taskling {
        let mut t = sample_draft().to_taskling(tasklings_core::spec::Engine::Claude);
        t.version = 2;
        t.model = Some("haiku".into());
        t.look = Some(tasklings_core::spec::Look {
            species: "moth".into(),
            body: "#3E8E86".into(),
            shell: "#E2B13C".into(),
            pattern: "dots".into(),
            eyes: "round".into(),
        });
        t
    }

    /// A run's record, as `taskling.get` lists it and its ledger keeps it.
    fn record_sample() -> super::super::runs::Record {
        super::super::runs::Record {
            v: 1,
            id: "a5f6fcaf".into(),
            version: 2,
            started_ms: 1_795_000_000_000,
            ended_ms: Some(1_795_000_720_000),
            result: super::super::runs::RunResult::Published,
            branch: "tl/greenlight/a5f6fcaf".into(),
            started_by: super::super::runs::StartedBy::Test,
            session: Some("46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5".into()),
            judged: Some(super::super::runs::VERDICT),
            pushed: vec!["9c1e2f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e".into()],
            clean: Some(false),
            unclean: vec![tasklings_core::trace::Unclean::SentBack],
            output: None,
            cost_usd: Some(0.42),
            published: Some(super::super::runs::Publication {
                ms: 1_795_000_720_000,
                to: "fix/flaky-test".into(),
                url: Some("https://github.com/me/project/pull/7".into()),
            }),
        }
    }

    fn stats_sample() -> Value {
        json!({ "days": 30, "total": 3, "published": 2, "done": 0, "clean": 1, "last": record_sample() })
    }

    fn tasklings_sample() -> Value {
        let t = sample_taskling();
        json!({ "tasklings": [
            { "name": t.name, "description": t.description, "version": t.version,
              "engine": t.engine, "trigger": t.trigger.kind, "place": t.place, "look": t.look,
              "paused": false,
              "needs_you": "Claude Code would ask whether to trust /Users/me/project, and nobody would be there to answer: run it there by hand once and answer yes",
              "stats": stats_sample() },
            { "name": "broken-one", "problem": "format is 2, but this version reads format 1" },
        ] })
    }

    /// A hatch attempt at the interview, as `hatch.get` and the `hatch`
    /// notification carry it.
    fn hatch_sample() -> Value {
        json!({
            "id": "9b1c0d2e-3f4a-4b5c-8d6e-7f8091a2b3c4",
            "session": "46a00a0e-8786-4cd6-bebc-1a6aa8b07ba5",
            "from": 1,
            "to": 2,
            "describe": "Land fixes my way",
            "place": tasklings_core::spec::Place::Repo,
            "browser": { "sites": [], "used": false, "acted": false },
            "connectors": { "reads": ["mcp__claude_ai_Gmail__search_threads"], "acts": ["mcp__claude_ai_Gmail__create_draft"] },
            "stage": "interview",
            "running": null,
            "error": null,
            "cost_usd": 0.31,
            // Built from the real types, so the sample is exactly what the
            // daemon sends (e.g. an input's empty `from` is left out).
            "draft": serde_json::to_value(sample_draft()).unwrap(),
            "questions": serde_json::to_value(sample_questions()).unwrap(),
            "answers": null,
            "final": null,
            "gh_writes": null,
            "allowed": null,
            "mode": null,
            "changes": null,
            "installed": null,
        })
    }

    #[test]
    fn messages_match_the_fixtures() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/protocol");
        let overwrite = std::env::var("SNAPSHOTS").as_deref() == Ok("overwrite");
        for (file, line) in samples() {
            let pretty =
                serde_json::to_string_pretty(&serde_json::from_str::<Value>(&line).unwrap())
                    .unwrap()
                    + "\n";
            let path = dir.join(file);
            if overwrite {
                fs::create_dir_all(&dir).unwrap();
                fs::write(&path, &pretty).unwrap();
            }
            assert_eq!(
                fs::read_to_string(&path).unwrap_or_default(),
                pretty,
                "{file}"
            );
        }
    }

    #[test]
    fn decodes_requests_and_names_what_is_wrong() {
        let (id, call) = decode(&request(7, "hello", json!({ "protocol": 1 }))).unwrap();
        assert_eq!(
            (id, call),
            (
                json!(7),
                Call::Hello {
                    protocol: 1,
                    events: false,
                    run: None,
                }
            )
        );
        assert_eq!(decode("{").unwrap_err().1, ErrorKind::Parse);
        assert_eq!(
            decode(r#"{"jsonrpc":"2.0","method":"daemon.status"}"#)
                .unwrap_err()
                .1,
            ErrorKind::InvalidRequest,
            "a notification (no id) isn't served"
        );
        assert_eq!(
            decode(&request(1, "nope", json!({}))).unwrap_err(),
            (json!(1), ErrorKind::MethodNotFound("nope".into()))
        );
        assert!(matches!(
            decode(&request(1, "hello", json!({}))).unwrap_err().1,
            ErrorKind::InvalidParams(_)
        ));
    }
}
