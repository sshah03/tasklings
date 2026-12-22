//! Everything the daemon knows, owned by the one loop. A cache: on restart it
//! is rebuilt from tmux, git and files, so nothing here may be the only copy
//! of anything the user cares about.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use tokio::sync::mpsc;

use super::main_loop::Event;
use super::sessions::{Seen, Summary};
use crate::tmux::Tmux;

pub type ClientId = u64;

pub struct State {
    /// The Tasklings home.
    pub base: PathBuf,
    pub tmux: Tmux,
    /// What the sidebar looked like at the last tick.
    pub seen: Seen,
    pub build: String,
    /// See `daemon::exe_path`.
    pub exe: Option<String>,
    pub pid: u32,
    pub started_ms: u64,
    pub clients: BTreeMap<ClientId, Client>,
    /// Set by `daemon.stop`; the loop exits after sending the reply.
    pub stopping: bool,
    /// Set before the daemon stops its passes on the way out. Their threads
    /// read it: a pass stopped then was interrupted, not failed.
    pub quitting: Arc<AtomicBool>,
    /// Where skills are exported: the user's home.
    pub home: PathBuf,
    /// Running distiller passes, by hatch attempt.
    pub jobs: BTreeMap<String, Job>,
    /// For job threads to report back to the loop.
    pub events: mpsc::Sender<Event>,
    /// Sidebar summaries by trace, with the trace length they were read at.
    pub summaries: BTreeMap<String, (u64, Summary)>,
    /// `run.checkpoint` calls waiting for the user, by run: the bridge's
    /// connection and its request ID. Lost on restart; the bridge calls again.
    pub parked: BTreeMap<String, (ClientId, serde_json::Value)>,
    /// Runs whose approved commit is being pushed and opened as a PR.
    pub publishing: BTreeSet<String>,
    /// Runs whose worktree and agent a start job is still setting up.
    pub starting: BTreeSet<String>,
    /// Runs whose terminal just closed, and until when (Unix ms) their cost
    /// is looked for (`runs::read_costs`).
    pub costs_due: BTreeMap<String, u64>,
    /// The minute automation last checked for due slots (it checks once a
    /// minute).
    pub automation_checked: Option<tasklings_core::schedule::Slot>,
    /// Where each CI-event automation's look at pull requests stands.
    pub polls: BTreeMap<String, super::automation::Poll>,
    /// Teach passes running, by suggestion ID: their taskling, and their
    /// `claude` once started (to stop it).
    pub teaching: BTreeMap<String, (String, Option<u32>)>,
    /// Claude Code sessions being brought in, by ID: None while the job
    /// reads, or why it failed (shown on its row until tried again).
    pub imports: BTreeMap<String, Option<String>>,
    /// What a Claude Code transcript's first lines say (typed by a person,
    /// not `claude -p` or an SDK; its folder), by session ID, with the
    /// modification time it was read at: Home lists only typed ones,
    /// without reading heads again.
    pub heads: BTreeMap<String, (std::time::SystemTime, tasklings_core::transcript::Head)>,
    /// `doctor`'s report: checked on a thread when a page connects (or on
    /// `daemon.check`); None until then.
    pub tools: Option<serde_json::Value>,
    /// A check is running.
    pub checking_tools: bool,
    /// The user's Codex threads (`session.importable` lists them): looked
    /// up on a thread when a page connects (or on `daemon.check`), since
    /// that starts Codex; None until then.
    pub codex_threads: Option<Result<Vec<tasklings_core::codex::Thread>, String>>,
    /// A Codex listing is running.
    pub listing_codex: bool,
    /// Asked for again while one ran (Check again after an install): run
    /// one more when it ends, so the report is never older than the ask.
    pub recheck_tools: bool,
}

/// A distiller pass running on its own thread.
pub struct Job {
    pub pass: u8,
    /// Its `claude` process (and process group), once started.
    pub pid: Option<u32>,
    /// Cancelled before its `claude` had started: kill it as soon as it does.
    pub cancelled: bool,
    /// Discarded while running: remove the attempt once the pass has ended,
    /// so its last writes can't recreate the directory.
    pub discarded: bool,
}

pub struct Client {
    /// Lines to send. Bounded: a client that stops reading is dropped
    /// rather than letting its queue grow.
    pub tx: mpsc::Sender<String>,
    /// `hello` succeeded; nothing else but `daemon.stop` is served before it.
    pub greeted: bool,
    /// Asked for pushed events in `hello`. The CLI doesn't: it only reads
    /// during a call, so pushes would fill its queue and get it dropped.
    pub events: bool,
    /// The run this connection belongs to (`hello{run}`), if any.
    pub run: Option<String>,
}
