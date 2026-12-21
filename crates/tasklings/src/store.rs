//! The only module that knows where Tasklings keeps and exports files.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, bail};
use tasklings_core::compile::Root;

/// The user's home directory, from `$HOME`.
pub fn home() -> anyhow::Result<PathBuf> {
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => Ok(PathBuf::from(home)),
        _ => bail!("HOME is not set"),
    }
}

/// Where Tasklings keeps its own files: `$TASKLINGS_HOME`, else `~/.tasklings`.
/// The override exists for tests and for keeping experiments separate.
pub fn tasklings_home() -> anyhow::Result<PathBuf> {
    match std::env::var_os("TASKLINGS_HOME") {
        Some(dir) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => Ok(home()?.join(".tasklings")),
    }
}

/// Where a compile root lives under `home`.
pub fn export_root(home: &Path, root: Root) -> PathBuf {
    match root {
        Root::ClaudeSkills => home.join(".claude/skills"),
        Root::AgentsSkills => home.join(".agents/skills"),
    }
}

/// Settings file passed to `claude --settings`.
pub fn hooks_settings_path(base: &Path) -> PathBuf {
    base.join("hooks.json")
}

pub fn traces_dir(base: &Path) -> PathBuf {
    base.join("traces")
}

/// Held by the running daemon for its whole life.
pub fn daemon_lock_path(base: &Path) -> PathBuf {
    base.join("daemon.lock")
}

/// The daemon's unix socket.
pub fn daemon_socket_path(base: &Path) -> PathBuf {
    base.join("daemon.sock")
}

/// What the running daemon publishes about itself; a hint, not the truth.
pub fn daemon_json_path(base: &Path) -> PathBuf {
    base.join("daemon.json")
}

/// Where a daemon started in the background writes its output.
pub fn daemon_log_path(base: &Path) -> PathBuf {
    base.join("logs/daemon.log")
}

/// The private tmux server's socket. Per Tasklings home, so experiments and
/// tests each get their own server.
pub fn tmux_socket_path(base: &Path) -> PathBuf {
    base.join("tmux.sock")
}

/// The config our tmux server starts with.
pub fn tmux_conf_path(base: &Path) -> PathBuf {
    base.join("tmux.conf")
}

/// `traces/<session>.jsonl`. The session ID comes from the agent, so anything
/// that isn't a plain ID becomes `unknown` rather than a path.
pub fn trace_path(base: &Path, session: &str) -> PathBuf {
    let safe = !session.is_empty()
        && session.len() <= 128
        && session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let name = if safe { session } else { "unknown" };
    traces_dir(base).join(format!("{name}.jsonl"))
}

/// `tasklings/<name>/taskling.toml`, the source of truth for a taskling.
/// `name` must already be a valid taskling name.
pub fn taskling_path(base: &Path, name: &str) -> PathBuf {
    assert!(
        tasklings_core::spec::name_problems(name).is_empty(),
        "invalid taskling name {name:?}"
    );
    base.join("tasklings").join(name).join("taskling.toml")
}

/// `tasklings/`: every taskling's directory.
pub fn tasklings_dir(base: &Path) -> PathBuf {
    base.join("tasklings")
}

/// `tasklings/<name>/history/<version>.toml`: a version replaced by an edit.
pub fn taskling_history_path(base: &Path, name: &str, version: u32) -> PathBuf {
    taskling_path(base, name).with_file_name(format!("history/{version}.toml"))
}

/// The version numbers kept in `tasklings/<name>/history/`, newest first
/// (`<version>.toml`, version 1 and up). No folder is no history.
pub fn taskling_history_versions(base: &Path, name: &str) -> io::Result<Vec<u32>> {
    let dir = taskling_path(base, name).with_file_name("history");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut versions: Vec<u32> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            e.file_name()
                .to_string_lossy()
                .strip_suffix(".toml")?
                .parse()
                .ok()
        })
        .filter(|v| *v >= 1)
        .collect();
    versions.sort_unstable_by(|a, b| b.cmp(a));
    Ok(versions)
}

/// `tasklings/<name>/runs.jsonl`: one line per removed run, so its result
/// outlives its run directory.
pub fn taskling_runs_path(base: &Path, name: &str) -> PathBuf {
    taskling_path(base, name).with_file_name("runs.jsonl")
}

/// `tasklings/<name>/paused`: present while the taskling is paused (new
/// runs are refused). State of this install, not part of the recipe.
pub fn taskling_paused_path(base: &Path, name: &str) -> PathBuf {
    taskling_path(base, name).with_file_name("paused")
}

/// `tasklings/<name>/suggestions/`: Teach's suggested changes, one folder each.
pub fn suggestions_dir(base: &Path, name: &str) -> PathBuf {
    taskling_path(base, name).with_file_name("suggestions")
}

/// `tasklings/<name>/suggestions/<id>/`: one suggestion. Its stage comes
/// from which files exist (`teach.json`, then `proposed.json`, or
/// `refused.json` or `error.json`).
pub fn suggestion_dir(base: &Path, name: &str, id: &str) -> PathBuf {
    suggestions_dir(base, name).join(id)
}

/// `tasklings/<name>/automation.toml`: when the taskling runs on its own,
/// where, and the recipe version the user agreed to (install state, never
/// the recipe).
pub fn automation_path(base: &Path, name: &str) -> PathBuf {
    taskling_path(base, name).with_file_name("automation.toml")
}

/// `pushes.jsonl`: every commit a run was approved to push, written before
/// the push (CI events never start a run for Tasklings' own commits; kept
/// when runs and tasklings are removed).
pub fn pushes_path(base: &Path) -> PathBuf {
    base.join("pushes.jsonl")
}

/// Appends one line to the push ledger, synced before it returns (the push
/// it records comes next). Made, with its header, on the first one.
pub fn append_push(base: &Path, line: &str) -> anyhow::Result<()> {
    let path = pushes_path(base);
    create_ledger(&path, PUSHES)?;
    append_synced(&path, line, false)?;
    Ok(())
}

/// `automation-starts.jsonl`: every automated start claimed, across
/// tasklings, by local day (the daily cap; kept when a taskling is removed).
pub fn automation_starts_path(base: &Path) -> PathBuf {
    base.join("automation-starts.jsonl")
}

/// Appends one line to the installation's automated starts, synced before
/// it returns (the start it charges comes next). Never creates the file:
/// arming does, and one gone since is lost, not new.
pub fn append_start(base: &Path, line: &str) -> anyhow::Result<()> {
    let path = automation_starts_path(base);
    anyhow::ensure!(
        append_synced(&path, line, false)?,
        "{} is gone: the day's count is lost",
        path.display()
    );
    Ok(())
}

/// What an installation-wide ledger's first line names it.
pub const PUSHES: &str = "pushes";
pub const AUTOMATION_STARTS: &str = "automation-starts";

/// A ledger's first line. Readers refuse a ledger without it, so one emptied
/// or replaced reads as lost, never as "nothing yet".
pub fn ledger_header(kind: &str) -> String {
    serde_json::json!({ "v": 1, "ledger": kind }).to_string()
}

/// Makes `path` holding only its header, unless it already exists.
pub fn create_ledger(path: &Path, kind: &str) -> anyhow::Result<()> {
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE)
        .open(path)
    {
        Ok(mut file) => file
            .write_all(format!("{}\n", ledger_header(kind)).as_bytes())
            .and_then(|()| file.sync_all())
            .with_context(|| format!("writing {}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e).with_context(|| format!("creating {}", path.display())),
    }
}

/// Appends one line in one write and syncs it. `create` makes the file if
/// it's missing; otherwise a missing file (or folder) is `false`.
fn append_synced(path: &Path, line: &str, create: bool) -> anyhow::Result<bool> {
    let mut file = match OpenOptions::new()
        .create(create)
        .append(true)
        .mode(PRIVATE_FILE)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
    };
    let bytes = format!("{line}\n");
    let written = file
        .write(bytes.as_bytes())
        .with_context(|| format!("appending to {}", path.display()))?;
    anyhow::ensure!(written == bytes.len(), "short write to {}", path.display());
    file.sync_data()
        .with_context(|| format!("syncing {}", path.display()))?;
    Ok(true)
}

/// `tasklings/<name>/fires.jsonl`: every slot an automation claimed, with
/// the run it started or why it didn't, written before the run starts.
pub fn fires_path(base: &Path, name: &str) -> PathBuf {
    taskling_path(base, name).with_file_name("fires.jsonl")
}

/// Appends one line to a taskling's fire ledger, synced (a claim is written
/// before the start it claims); never creates the taskling's folder (false:
/// it's gone).
pub fn append_fire(base: &Path, name: &str, line: &str) -> anyhow::Result<bool> {
    append_synced(&fires_path(base, name), line, true)
}

/// `settings.toml`: the user's few preferences (appearance).
pub fn settings_path(base: &Path) -> PathBuf {
    base.join("settings.toml")
}

/// Appends one line to a taskling's run ledger, synced. Never creates the
/// taskling's folder: a run removed after its taskling was is recorded
/// nowhere (false is returned).
pub fn append_run_record(base: &Path, name: &str, line: &str) -> anyhow::Result<bool> {
    append_synced(&taskling_runs_path(base, name), line, true)
}

/// `drafts/<attempt>/`: one hatch attempt (M1). `drafts/` itself for "".
pub fn attempt_dir(base: &Path, attempt: &str) -> PathBuf {
    base.join("drafts").join(attempt)
}

/// `tasklings/<name>/source.json`: where an installed taskling came from,
/// with the turn citations its spec doesn't keep.
pub fn taskling_source_path(base: &Path, name: &str) -> PathBuf {
    taskling_path(base, name).with_file_name("source.json")
}

/// `tasklings/<name>/shared.json`: the repositories it's shared through.
pub fn taskling_shared_path(base: &Path, name: &str) -> PathBuf {
    taskling_path(base, name).with_file_name("shared.json")
}

/// `drafts/<session>/`: what each distiller pass returned for a session.
pub fn draft_dir(base: &Path, session: &str) -> PathBuf {
    let trace = trace_path(base, session);
    let name = trace.file_stem().expect("trace path has a file name");
    base.join("drafts").join(name)
}

/// `runs/`: one directory per run (M1). Crash recovery scans it.
pub fn runs_dir(base: &Path) -> PathBuf {
    base.join("runs")
}

/// `runs/<id>/`: one run's files (`RunFile`). `id` must be a plain run ID.
pub fn run_dir(base: &Path, id: &str) -> PathBuf {
    assert!(is_run_id(id), "invalid run ID {id:?}");
    runs_dir(base).join(id)
}

/// The files in a run's directory.
#[derive(Debug, Clone, Copy)]
pub enum RunFile {
    /// `run.json`: the run's state; crash recovery scans for these.
    State,
    /// `policy.json`: the guard's snapshot of the taskling's rules.
    Policy,
    /// `settings.json`: the run's Claude Code settings (hooks, rules).
    Settings,
    /// `mcp.json`: the run's only MCP server, the checkpoint bridge.
    Mcp,
    /// `prompt.md`: the agent's first message.
    Prompt,
    /// `launch.sh`: what the run's tmux pane runs.
    Launch,
    /// `bin/gh`: the shim first on the pane's PATH.
    Gh,
}

pub fn run_file(base: &Path, id: &str, file: RunFile) -> PathBuf {
    let dir = run_dir(base, id);
    dir.join(match file {
        RunFile::State => "run.json",
        RunFile::Policy => "policy.json",
        RunFile::Settings => "settings.json",
        RunFile::Mcp => "mcp.json",
        RunFile::Prompt => "prompt.md",
        RunFile::Launch => "launch.sh",
        RunFile::Gh => "bin/gh",
    })
}

/// Run IDs are ours: eight lowercase hex digits.
pub fn is_run_id(id: &str) -> bool {
    id.len() == 8 && id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

/// Where a run's worktree goes: beside the Tasklings home, never inside it,
/// since the guard denies everything under the home
/// (`~/.tasklings-worktrees/<repo>-<id>`).
pub fn worktree_path(base: &Path, repo_name: &str, id: &str) -> PathBuf {
    worktrees_dir(base).join(format!("{repo_name}-{id}"))
}

/// Where every run's worktree goes: beside the home.
pub fn worktrees_dir(base: &Path) -> PathBuf {
    let home_name = base
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tasklings".to_owned());
    base.with_file_name(format!("{home_name}-worktrees"))
}

/// The user's own Claude Code settings, which a run loads and checks:
/// under `$CLAUDE_CONFIG_DIR` when it is set, as Claude Code reads them.
pub fn claude_user_settings_path(home: &Path) -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("settings.json"),
        _ => home.join(".claude/settings.json"),
    }
}

/// Claude Code's global config, where it records the repositories the user
/// said to trust: under `$CLAUDE_CONFIG_DIR` when it is set, as Claude Code
/// keeps it.
pub fn claude_global_config_path(home: &Path) -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join(".claude.json"),
        _ => home.join(".claude.json"),
    }
}

/// Where Claude Code keeps its transcripts, one folder per project:
/// under `$CLAUDE_CONFIG_DIR` when it is set, as Claude Code does.
pub fn claude_projects_dir(home: &Path) -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("projects"),
        _ => home.join(".claude/projects"),
    }
}

/// Codex's home: `$CODEX_HOME` when it is set, as Codex does (made
/// absolute: Codex runs in another folder). Tasklings never reads inside it
/// (the app-server does).
pub fn codex_home(home: &Path) -> PathBuf {
    match std::env::var_os("CODEX_HOME") {
        Some(dir) if !dir.is_empty() => {
            std::path::absolute(&dir).unwrap_or_else(|_| PathBuf::from(dir))
        }
        _ => home.join(".codex"),
    }
}

/// Where a Codex home keeps sessions. Its existence is the check before
/// Codex is started: `codex --version` alone can create the home, and
/// Codex started on a home without sessions makes a whole new one.
pub fn codex_sessions_dir(codex_home: &Path) -> PathBuf {
    codex_home.join("sessions")
}

/// One transcript Claude Code has, by name and metadata only.
pub struct Transcript {
    pub id: String,
    /// Its project folder's name (the project path with `/` as `-`).
    pub folder: String,
    pub path: PathBuf,
    pub modified: std::time::SystemTime,
    pub bytes: u64,
}

/// Every transcript Claude Code has, one per session ID (the newest, if an
/// ID is in two folders). Only regular files, and no symlinks, in folders
/// directly under the projects folder: an ID can only ever name a file in
/// there. Nothing is opened. A projects folder that's missing is none; one
/// that can't be read is an error.
pub fn claude_transcripts(home: &Path) -> io::Result<Vec<Transcript>> {
    let dir = claude_projects_dir(home);
    let projects = match fs::read_dir(&dir) {
        Ok(projects) => projects,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut by_id: std::collections::BTreeMap<String, Transcript> = Default::default();
    for project in projects.filter_map(Result::ok) {
        // `file_type` doesn't follow links: a linked folder is skipped.
        if !project.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let folder = project.file_name().to_string_lossy().into_owned();
        let Ok(files) = fs::read_dir(project.path()) else {
            continue;
        };
        for file in files.filter_map(Result::ok) {
            let path = file.path();
            let Some(id) = path
                .file_stem()
                .filter(|_| path.extension().is_some_and(|e| e == "jsonl"))
                .map(|s| s.to_string_lossy().into_owned())
            else {
                continue;
            };
            // Not followed: a link or a FIFO is never a transcript.
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }
            let Ok(modified) = meta.modified() else {
                continue;
            };
            let newer = by_id.get(&id).is_none_or(|t| t.modified < modified);
            if newer {
                by_id.insert(
                    id.clone(),
                    Transcript {
                        id,
                        folder: folder.clone(),
                        path,
                        modified,
                        bytes: meta.len(),
                    },
                );
            }
        }
    }
    Ok(by_id.into_values().collect())
}

/// Puts a finished temporary file at `path` only if nothing is there yet
/// (a hard link, which never replaces), then removes the temporary name.
pub fn install_new(tmp: &Path, path: &Path) -> io::Result<()> {
    let linked = fs::hard_link(tmp, path);
    let _ = fs::remove_file(tmp);
    linked
}

/// `<base>/bin/tasklings`, the path hooks and settings point at.
pub fn bin_link_path(base: &Path) -> PathBuf {
    base.join("bin/tasklings")
}

/// Makes `<base>/bin/tasklings` point at the running binary, so hook commands
/// in settings files keep working when the binary moves or is rebuilt. The
/// new link is created beside the old one and renamed over it, so a running
/// session's hooks never see it missing and concurrent launches don't race.
pub fn ensure_bin_link(base: &Path) -> anyhow::Result<PathBuf> {
    let link = bin_link_path(base);
    let target = std::env::current_exe()
        .and_then(fs::canonicalize)
        .context("finding the running tasklings binary")?;
    if fs::read_link(&link).ok().as_deref() == Some(target.as_path()) {
        return Ok(link);
    }
    create_private_dir(&base.join("bin"))?;
    let tmp = base.join(format!(
        "bin/.tasklings.tmp-{}-{}",
        std::process::id(),
        NEXT_TMP.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_file(&tmp);
    std::os::unix::fs::symlink(&target, &tmp)
        .with_context(|| format!("linking {}", tmp.display()))?;
    fs::rename(&tmp, &link).with_context(|| format!("replacing {}", link.display()))?;
    Ok(link)
}

/// Appends one complete line to the session's trace with a single `write`,
/// so concurrent hook processes never interleave partial lines. A short write
/// is reported, not retried: the reader skips any line that doesn't parse.
pub fn append_trace(base: &Path, session: &str, line: &[u8]) -> anyhow::Result<()> {
    let path = trace_path(base, session);
    append_once(&path, line).with_context(|| format!("appending to {}", path.display()))
}

/// Traces, drafts and interviews hold private session data: directories we
/// create are 0700 and files 0600, whatever the umask.
const PRIVATE_DIR: u32 = 0o700;
const PRIVATE_FILE: u32 = 0o600;

pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_DIR)
        .create(dir)
}

fn append_once(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(PRIVATE_FILE)
        .open(path)?;
    let written = file.write(bytes)?;
    if written != bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "short write to trace",
        ));
    }
    Ok(())
}

/// Best-effort note in `logs/hooks.log` when a hook fails. Hooks can't report
/// errors any other way without disturbing the agent.
pub fn log_hook_error(base: &Path, message: &str) {
    let line = format!("{message}\n");
    let _ = append_once(&base.join("logs/hooks.log"), line.as_bytes());
}

/// Numbers each temporary file `write_atomic` (and `ensure_bin_link`) makes
/// in this process, so
/// threads writing the same file at once never share one (five runs starting
/// together each wrote `tmux.conf`, and all but one failed).
static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

/// Writes `contents` to `path` so readers never see a half-written file:
/// write and sync a temporary sibling of its own, then rename it over the
/// target.
pub fn write_atomic(path: &Path, contents: &str) -> io::Result<()> {
    let dir = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "path has no parent directory")
    })?;
    create_private_dir(dir)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}-{}",
        name.to_string_lossy(),
        std::process::id(),
        NEXT_TMP.fetch_add(1, Ordering::Relaxed)
    ));
    let open = || {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(PRIVATE_FILE)
            .open(&tmp)
    };
    let result = (|| {
        // Left by a process that died mid-write and had this one's ID (the
        // count starts again in every process): it's no one's now.
        let mut file = match open() {
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                fs::remove_file(&tmp)?;
                open()?
            }
            other => other?,
        };
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    /// Run starts write the same files from their own threads: every write
    /// succeeds, and the file is always one whole version.
    #[test]
    fn concurrent_atomic_writes_of_one_file_all_succeed() {
        let dir = std::env::temp_dir().join(format!("tl-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("tmux.conf");
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        super::write_atomic(&path, &format!("{i}\n").repeat(1000)).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let first = text.lines().next().unwrap();
        assert!(text.lines().all(|l| l == first) && text.lines().count() == 1000);
        // No temporary file is left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        // One left by a process that died with this one's ID doesn't stop
        // the next write.
        // (Other tests may write in between, so a run of numbers is planted.)
        let next = super::NEXT_TMP.load(std::sync::atomic::Ordering::Relaxed);
        for n in next..next + 1000 {
            let stale = dir.join(format!(".tmux.conf.tmp-{}-{n}", std::process::id()));
            std::fs::write(&stale, "half").unwrap();
        }
        super::write_atomic(&path, "whole\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "whole\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
