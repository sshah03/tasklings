//! Replay: a run of a recipe from the commit the session it was hatched from
//! started at, and how what it did compares with what that session did.
//!
//! Git's own reflog says where the session's working copy was when its first
//! and last hatched turns ran, so nothing extra is recorded, and sessions
//! from before this (or imported) can be replayed too. What the reflog
//! can't give back is uncommitted work: a replay starts from the commit.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tasklings_core::trace;

use super::protocol::ErrorKind;
use super::state::State;
use super::{runs, tasklings};
use crate::{git, store};

/// What a replay repeats, kept with its run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replay {
    /// The commit the session started from, and its subject.
    pub start: String,
    pub subject: String,
    /// The commit it ended on, if it built any on that start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_commit: Option<String>,
}

/// Where the session `name` was hatched from started.
pub struct Origin {
    /// Its working copy's top level.
    pub repo: PathBuf,
    /// The branch checked out there now, or the start itself if none is.
    pub base: String,
    pub started_ms: u64,
    pub replay: Replay,
}

fn failed(err: anyhow::Error) -> ErrorKind {
    ErrorKind::Failed(format!("{err:#}"))
}

fn invalid(why: impl Into<String>) -> ErrorKind {
    ErrorKind::InvalidParams(why.into())
}

/// Finds it, or says why `name` can't be replayed.
pub fn origin(state: &State, name: &str) -> Result<Origin, ErrorKind> {
    tasklings::load(state, name)?;
    let source = tasklings::source_of(state, name);
    let turn = |key: &str| source[key].as_u64().and_then(|n| usize::try_from(n).ok());
    let (Some(session), Some(from), Some(to)) = (
        source["session"]
            .as_str()
            .filter(|id| trace::is_plain_id(id)),
        turn("from"),
        turn("to"),
    ) else {
        return Err(invalid(format!(
            "{name} wasn't hatched from a session here, so there's nothing to replay"
        )));
    };
    let span = std::fs::read_to_string(store::trace_path(&state.base, session))
        .ok()
        .and_then(|text| trace::span(&text, from, to))
        .ok_or_else(|| {
            invalid(format!(
                "the session {name} was hatched from is no longer here"
            ))
        })?;
    let cwd = Path::new(&span.cwd);
    if !cwd.is_dir() {
        return Err(invalid(format!(
            "the folder the session worked in is gone: {}",
            span.cwd
        )));
    }
    let top = git::run(cwd, &["rev-parse", "--show-toplevel"])
        .map_err(|_| invalid(format!("{} isn't in a git repository", span.cwd)))?;
    let repo = PathBuf::from(top);
    let log = git::run(
        &repo,
        &[
            "log",
            "--walk-reflogs",
            "--date=unix",
            "--format=%H %gd",
            "HEAD",
            "--",
        ],
    )
    .map_err(failed)?;
    // With HEAD's own log empty, git shows the current branch's in its place,
    // under HEAD's name (measured with 2.52): the session may have been on
    // another branch.
    let own = git::run(&repo, &["rev-parse", "--git-path", "logs/HEAD"]).map_err(failed)?;
    let emptied = std::fs::metadata(repo.join(own)).is_ok_and(|m| m.len() == 0);
    let log = if emptied { String::new() } else { log };
    let start = head_at(&log, span.start_ms).ok_or_else(|| {
        invalid(format!(
            "git no longer knows which commit the session started from: its record of {} begins later",
            repo.display()
        ))
    })?;
    let end = head_at(&log, span.end_ms).filter(|end| *end != start);
    // A session that ended on unrelated history (another branch checked
    // out) has no result to compare with.
    let session_commit = end.filter(|end| {
        git::command(&repo)
            .args(["merge-base", "--is-ancestor", start, end])
            .status()
            .is_ok_and(|s| s.success())
    });
    let subject = git::run(&repo, &["log", "-1", "--format=%s", start, "--"]).map_err(failed)?;
    let base = git::run(&repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .unwrap_or_else(|_| start.to_owned());
    Ok(Origin {
        base,
        started_ms: span.start_ms,
        replay: Replay {
            start: start.to_owned(),
            subject,
            session_commit: session_commit.map(str::to_owned),
        },
        repo,
    })
}

/// The commit HEAD was at, at `ms`: the newest entry not after it in `log`
/// (newest first, `<oid> HEAD@{<unix seconds>}` a line).
fn head_at(log: &str, ms: u64) -> Option<&str> {
    log.lines().find_map(|line| {
        let (oid, at) = line.split_once(' ')?;
        let at: u64 = at.split_once("@{")?.1.strip_suffix('}')?.parse().ok()?;
        (at.saturating_mul(1000) <= ms).then_some(oid)
    })
}

/// `taskling.origin`: what a replay of `name` would start from.
pub fn shown(state: &State, name: &str) -> Result<Value, ErrorKind> {
    let origin = origin(state, name)?;
    Ok(json!({
        "repo": origin.repo,
        "start": origin.replay.start,
        "subject": origin.replay.subject,
        "started_ms": origin.started_ms,
        "committed": origin.replay.session_commit.is_some(),
    }))
}

/// `run.compare`: the files a replay and its session changed, and how their
/// results differ (from the start, if the session committed nothing).
pub fn compare(state: &State, id: &str) -> Result<Value, ErrorKind> {
    let run = runs::checked(state, id)?;
    let Some(replay) = &run.replay else {
        return Err(invalid("only a replay has a session to compare with"));
    };
    let repo = Path::new(&run.repo);
    let worktree = Path::new(&run.worktree);
    // Where its agent left the worktree, whatever branch it's on.
    let (ours, uncommitted) = if worktree.is_dir() {
        (
            git::run(worktree, &["rev-parse", "HEAD"]).map_err(failed)?,
            !git::run(worktree, &["status", "--porcelain"])
                .map_err(failed)?
                .is_empty(),
        )
    } else {
        let branch = format!("refs/heads/{}^{{commit}}", run.branch);
        let oid = git::run(repo, &["rev-parse", "--verify", "--quiet", &branch])
            .map_err(|_| invalid("the replay's worktree and branch are gone"))?;
        (oid, false)
    };
    let changed = |to: &str| git::files_changed(repo, &replay.start, to).map_err(failed);
    let session = match &replay.session_commit {
        Some(oid) => Some(json!({ "oid": oid, "files": changed(oid)? })),
        None => None,
    };
    let from = replay.session_commit.as_ref().unwrap_or(&replay.start);
    let (patch, truncated) = runs::patch(repo, from, &ours)?;
    Ok(json!({
        "start": replay.start,
        "subject": replay.subject,
        "session": session,
        "replay": { "oid": ours, "files": changed(&ours)?, "uncommitted": uncommitted },
        "patch": patch,
        "truncated": truncated,
    }))
}

#[cfg(test)]
mod tests {
    use super::head_at;

    #[test]
    fn head_is_the_newest_entry_not_after_the_moment() {
        let log = "ccc HEAD@{300}\nbbb HEAD@{200}\naaa HEAD@{100}";
        assert_eq!(head_at(log, 250_000), Some("bbb"));
        assert_eq!(head_at(log, 200_000), Some("bbb"));
        assert_eq!(head_at(log, 199_999), Some("aaa"));
        assert_eq!(head_at(log, 900_000), Some("ccc"));
        assert_eq!(head_at(log, 99_999), None);
        assert_eq!(head_at("", 1), None);
    }
}
