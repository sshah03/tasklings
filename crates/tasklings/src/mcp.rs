//! `tasklings mcp`: the MCP server a run's Claude Code starts (stdio,
//! newline-delimited JSON-RPC). It offers one tool, `checkpoint`, meaning
//! "my work is committed and ready to publish", and turns each call into
//! `run.checkpoint` on the daemon, scoped to the run by `TASKLINGS_RUN`.
//!
//! The call blocks until the user decides, which can take hours (Claude Code
//! was measured waiting at least 650 s;
//! nothing promises a limit). Claude Code 2.1.348 moves a call still going
//! after 2 minutes to the background and hands the agent its result later as
//! a prompt; a run launches with its 30-minute idle limit off. If the daemon
//! goes away meanwhile, the bridge
//! reconnects and calls again; the daemon recognises the same commit. The
//! bridge never starts or replaces a daemon.
//!
//! This is the one decoder of MCP messages from Claude Code, pinned by
//! `fixtures/claude-2.1.328/mcp/`.

use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::client::{self, RpcError};
use crate::store;

/// The MCP revisions we can speak, newest first: we use nothing beyond
/// tools, which they all have. A client asking for another gets the newest,
/// as the lifecycle spec says.
const MCP_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The longest summary passed on; the daemon refuses longer ones too.
const SUMMARY_LIMIT: usize = 64 * 1024;

/// How long the daemon may be unreachable before the agent is told. Long
/// enough for a restart or an upgrade.
const DAEMON_GONE: Duration = Duration::from_secs(120);
const RETRY: Duration = Duration::from_secs(1);
/// A call that waited at least this long before its connection dropped was
/// being served: the daemon restarted.
const RESTART_HINT: Duration = Duration::from_secs(5);

/// `ErrorKind::HelloRequired` and `ErrorKind::ProtocolMismatch`.
const HELLO_REQUIRED: i64 = -32000;
const PROTOCOL_MISMATCH: i64 = -32001;

const DESCRIPTION: &str = "Ask the user to approve publishing your work. Call this when your \
work is committed on the run's branch and ready to publish: Tasklings shows the user what would \
be published, and once they approve, publishes it itself (as this taskling does: a pull \
request, or straight onto the branch). The call returns when the user has decided, which can \
take a long time; then follow what it says. Never push or open a pull request yourself.";

/// What a message from the client asks for.
#[derive(Debug, PartialEq)]
pub enum Message {
    Initialize {
        id: Value,
        version: Option<String>,
    },
    ListTools {
        id: Value,
    },
    /// `tools/call` for `checkpoint`; `None` when no summary was given.
    Checkpoint {
        id: Value,
        summary: Option<String>,
        /// The name to publish under, when the steps name a branch.
        branch: Option<String>,
    },
    /// `tools/call` for anything else.
    UnknownTool {
        id: Value,
        name: String,
    },
    Ping {
        id: Value,
    },
    /// A request we don't serve.
    Unsupported {
        id: Value,
        method: String,
    },
    /// A notification (no `id`): nothing to answer.
    Notification,
}

pub fn decode(value: &Value) -> Option<Message> {
    let method = value["method"].as_str()?;
    let Some(id) = value.get("id").filter(|id| !id.is_null()).cloned() else {
        return Some(Message::Notification);
    };
    let params = &value["params"];
    Some(match method {
        "initialize" => Message::Initialize {
            id,
            version: params["protocolVersion"].as_str().map(str::to_owned),
        },
        "tools/list" => Message::ListTools { id },
        "tools/call" => match params["name"].as_str() {
            Some("checkpoint") => Message::Checkpoint {
                id,
                summary: params["arguments"]["summary"].as_str().map(str::to_owned),
                branch: params["arguments"]["branch"].as_str().map(str::to_owned),
            },
            name => Message::UnknownTool {
                id,
                name: name.unwrap_or("(none)").to_owned(),
            },
        },
        "ping" => Message::Ping { id },
        other => Message::Unsupported {
            id,
            method: other.to_owned(),
        },
    })
}

pub fn main() -> ExitCode {
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let send = {
        let out = Arc::clone(&out);
        move |message: Value| {
            let mut out = out.lock().expect("stdout lock");
            // Claude Code going away ends us at the next read anyway.
            let _ = writeln!(out, "{message}");
            let _ = out.flush();
        }
    };
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            send(error(&Value::Null, -32700, "not JSON"));
            continue;
        };
        let Some(message) = decode(&value) else {
            continue;
        };
        match message {
            Message::Initialize { id, version } => send(result(
                &id,
                json!({
                    "protocolVersion": version
                        .filter(|v| MCP_VERSIONS.contains(&v.as_str()))
                        .unwrap_or_else(|| MCP_VERSIONS[0].to_owned()),
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "tasklings", "version": env!("CARGO_PKG_VERSION") },
                }),
            )),
            Message::ListTools { id } => send(result(&id, json!({ "tools": [tool()] }))),
            // On its own thread, so pings are still answered while it waits.
            Message::Checkpoint {
                id,
                summary,
                branch,
            } => {
                let send = send.clone();
                std::thread::spawn(move || {
                    send(result(
                        &id,
                        checkpoint(summary.as_deref(), branch.as_deref()),
                    ))
                });
            }
            Message::UnknownTool { id, name } => {
                send(error(&id, -32602, &format!("no tool called {name}")))
            }
            Message::Ping { id } => send(result(&id, json!({}))),
            Message::Unsupported { id, method } => {
                send(error(&id, -32601, &format!("no method {method}")))
            }
            Message::Notification => {}
        }
    }
    ExitCode::SUCCESS
}

fn tool() -> Value {
    json!({
        "name": "checkpoint",
        "description": DESCRIPTION,
        "inputSchema": {
            "type": "object",
            "properties": {
                "summary": {
                    "type": "string",
                    "description": "What you did and why, for the user reviewing the diff.",
                },
                "branch": {
                    "type": "string",
                    "description": "If the steps ask for a branch name (like fix/<description>), that name: Tasklings publishes your commits under it. Keep committing on the run's branch; don't create the branch yourself.",
                },
            },
            "required": ["summary"],
        },
    })
}

/// Asks the daemon, as long as it takes. A refusal (uncommitted work, a
/// file the taskling must never edit) comes back as a tool error the agent
/// can act on.
fn checkpoint(summary: Option<&str>, branch: Option<&str>) -> Value {
    let text = |text: String, is_error: bool| json!({ "content": [{ "type": "text", "text": text }], "isError": is_error });
    let Some(summary) = summary.filter(|s| !s.trim().is_empty()) else {
        return text("say what you did, for the user, in `summary`".into(), true);
    };
    if summary.len() > SUMMARY_LIMIT {
        return text(
            "keep the summary under 64 KB; the user will see the diff too".into(),
            true,
        );
    }
    let base = match store::tasklings_home() {
        Ok(base) => base,
        Err(err) => return text(format!("Tasklings isn't set up: {err:#}"), true),
    };
    if std::env::var("TASKLINGS_RUN").is_err() {
        return text("this isn't a Tasklings run".into(), true);
    }
    // When the daemon was last known to be serving this call: a call that
    // waited a while before its connection dropped means a restart, and
    // starts the wait again; one that keeps failing at once doesn't.
    let mut last_seen = Instant::now();
    // Why the last attempt failed, for the agent if the daemon stays away.
    let mut why;
    loop {
        let connected = client::connect_existing(&base);
        match connected {
            Ok(Some(mut connection)) => {
                let asked = Instant::now();
                let mut params = json!({ "summary": summary });
                if let Some(branch) = branch {
                    params["branch"] = Value::from(branch);
                }
                match connection.call_unbounded("run.checkpoint", params) {
                    Ok(reply) => {
                        return match reply["text"].as_str() {
                            Some(answer) => text(answer.to_owned(), false),
                            None => text(format!("Tasklings answered oddly: {reply}"), true),
                        };
                    }
                    Err(err) => match err.downcast_ref::<RpcError>() {
                        // The daemon of another version: this bridge is stale.
                        Some(e) if [HELLO_REQUIRED, PROTOCOL_MISMATCH].contains(&e.code) => {
                            return text(
                                "Tasklings was upgraded while this run was going, so its checkpoint \
                                 tool no longer matches. Tell the user the work is committed and \
                                 ask them to start the run again or publish it themselves."
                                    .into(),
                                true,
                            );
                        }
                        // A refusal the agent can act on, or a failure to report.
                        Some(e) => return text(e.message.clone(), true),
                        None => {
                            if asked.elapsed() > RESTART_HINT {
                                last_seen = Instant::now();
                            }
                            why = format!("{err:#}");
                        }
                    },
                }
            }
            Ok(None) => why = "no daemon is running".into(),
            Err(err) => why = format!("{err:#}"),
        }
        if last_seen.elapsed() > DAEMON_GONE {
            return text(
                format!(
                    "Nobody can approve this right now: Tasklings can't be reached ({why}). Tell \
                     the user the work is committed and ask them to open Tasklings; then call \
                     checkpoint again."
                ),
                true,
            );
        }
        std::thread::sleep(RETRY);
    }
}

fn result(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::{Message, decode};
    use serde_json::{Value, json};

    fn recorded(name: &str) -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/claude-2.1.328/mcp")
            .join(format!("{name}.json"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn decodes_what_claude_code_sends() {
        assert_eq!(
            decode(&recorded("server-discover")),
            Some(Message::Unsupported {
                id: json!("server-discover-probe-1"),
                method: "server/discover".into(),
            })
        );
        assert_eq!(
            decode(&recorded("initialize")),
            Some(Message::Initialize {
                id: json!(0),
                version: Some("2025-11-25".into()),
            })
        );
        assert_eq!(
            decode(&recorded("initialized")),
            Some(Message::Notification)
        );
        assert_eq!(
            decode(&recorded("tools-list")),
            Some(Message::ListTools { id: json!(1) })
        );
        assert_eq!(
            decode(&recorded("tools-call")),
            Some(Message::Checkpoint {
                id: json!(2),
                summary: Some("probe".into()),
                branch: None,
            })
        );
    }
}
