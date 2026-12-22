//! Our use of the git CLI, for runs: a clean environment (none of the
//! daemon's `GIT_*` variables), no prompts, no repository hooks, filesystem
//! monitors or replacement refs, and a time limit wherever a remote is
//! involved.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

/// git in `dir`, as Tasklings runs it.
pub fn command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(key);
        }
    }
    // Ours after the daemon's own are gone, so they can't be removed again.
    cmd.arg("-C")
        .arg(dir)
        // `git status` would run a configured fsmonitor, and `update-ref`,
        // `worktree add` and `push` the repository's hooks: code the agent
        // can write, run with the daemon's environment.
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        // Replacement refs would show one history in the review and send
        // another (a push transfers the original objects).
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    cmd
}

/// Runs git in `dir` and returns its trimmed output; a failure says what
/// git said.
pub fn run(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = command(dir).args(args).output().context("running git")?;
    checked(out, args).map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Whether git leaves `path` out of commits in `dir` (one it already tracks
/// isn't left out).
pub fn ignores(dir: &Path, path: &Path) -> anyhow::Result<bool> {
    let out = command(dir)
        .args(["check-ignore", "-q", "--"])
        .arg(path)
        .output()
        .context("running git check-ignore")?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!(
            "git check-ignore: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

/// A config value, `None` when it isn't set (git's exit 1); any other
/// failure is an error, not an absent value.
pub fn config(dir: &Path, key: &str) -> anyhow::Result<Option<String>> {
    let out = command(dir)
        .args(["config", "--get", key])
        .output()
        .context("running git config")?;
    match out.status.code() {
        Some(0) => Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())),
        Some(1) => Ok(None),
        _ => bail!(
            "git config {key}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

/// Every `key value` line matching `pattern` (none is not an error).
pub fn config_matching(dir: &Path, pattern: &str) -> anyhow::Result<String> {
    let out = command(dir)
        .args(["config", "--get-regexp", pattern])
        .output()
        .context("running git config")?;
    match out.status.code() {
        Some(0) => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        Some(1) => Ok(String::new()),
        _ => bail!(
            "git config --get-regexp {pattern}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

/// Whether `rev` names an existing commit.
pub fn exists(dir: &Path, rev: &str) -> anyhow::Result<bool> {
    let status = command(dir)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ])
        .stdout(Stdio::null())
        .status()
        .context("running git rev-parse")?;
    Ok(status.success())
}

/// Whether `dir` is in a git work tree. Only git's own "not a git
/// repository" is `false`; any other failure (a repository git refuses to
/// read, say) is an error, not a folder.
pub fn in_work_tree(dir: &Path) -> anyhow::Result<bool> {
    let out = command(dir)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .context("running git rev-parse")?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim() == "true");
    }
    if String::from_utf8_lossy(&out.stderr).contains("not a git repository") {
        return Ok(false);
    }
    checked(out, &["rev-parse", "--is-inside-work-tree"]).map(|_| false)
}

/// File names a range changes: in any of its commits (a merge counts what
/// it changed against its first parent, so a conflict resolution is seen),
/// plus the range's overall diff. Read with `-z`, so git never quotes them,
/// and kept exactly. A name that isn't UTF-8 is an error: the policy can't
/// be checked against it.
pub fn files_changed(dir: &Path, from: &str, to: &str) -> anyhow::Result<Vec<String>> {
    let range = format!("{from}..{to}");
    let listings = [
        vec![
            "log",
            "--format=",
            "--name-only",
            "-z",
            "--no-renames",
            "--diff-merges=first-parent",
            &range,
        ],
        vec!["diff", "--name-only", "-z", "--no-renames", from, to],
    ];
    let mut names: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for args in listings {
        let out = command(dir).args(&args).output().context("running git")?;
        let out = checked(out, &args[..2])?;
        for raw in out.stdout.split(|b| *b == 0).filter(|raw| !raw.is_empty()) {
            let name = String::from_utf8(raw.to_vec()).map_err(|_| {
                anyhow::anyhow!(
                    "a changed file's name isn't UTF-8: {:?}",
                    String::from_utf8_lossy(raw)
                )
            })?;
            if seen.insert(name.clone()) {
                names.push(name);
            }
        }
    }
    Ok(names)
}

/// How long, after the command exits, its output may take to close (a
/// descendant can hold the pipes open; an ssh connection kept for reuse).
const CLOSE_GRACE: Duration = Duration::from_secs(1);
/// The most stderr kept; the rest is read and dropped so the child never
/// blocks on a full pipe.
const STDERR_CAP: usize = 64 * 1024;

/// Runs `cmd`, killing it after `limit`, with at most `cap` bytes of its
/// output kept (and whether more was cut). It runs in its own process group,
/// killed whole at the deadline. What was read is kept whatever happens, and
/// once it has exited its output gets `CLOSE_GRACE` to close, not the rest
/// of the limit: a descendant holding a pipe doesn't stall the caller (its
/// status stands; what came after is cut).
pub fn output_within(
    mut cmd: Command,
    limit: Duration,
    cap: usize,
) -> anyhow::Result<(Output, bool)> {
    use std::os::unix::process::CommandExt;
    use std::sync::{Arc, Mutex, mpsc};
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .context("starting it")?;
    // By its full path: the caller's PATH may not have it.
    let kill_group = |pid: u32| {
        let _ = Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .status();
    };
    // Each pipe is read into a shared buffer (kept to its cap, the rest
    // drained), and says when it has closed.
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let read_into = |mut pipe: Box<dyn Read + Send>, cap: usize| {
        let kept = Arc::new(Mutex::new((Vec::new(), false)));
        let shared = Arc::clone(&kept);
        let done = done_tx.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut kept = shared.lock().expect("reader lock");
                        let room = cap.saturating_sub(kept.0.len());
                        kept.0.extend_from_slice(&buf[..n.min(room)]);
                        kept.1 |= n > room;
                    }
                }
            }
            let _ = done.send(());
        });
        kept
    };
    let stdout = read_into(Box::new(child.stdout.take().expect("piped")), cap);
    let stderr = read_into(Box::new(child.stderr.take().expect("piped")), STDERR_CAP);
    drop(done_tx);
    let deadline = Instant::now() + limit;
    // Most commands end in a few milliseconds: look again soon at first,
    // then less often.
    let mut nap = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            kill_group(child.id());
            let _ = child.kill();
            let _ = child.wait();
            bail!("gave up after {} s", limit.as_secs());
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(50));
    };
    let grace = Instant::now() + CLOSE_GRACE;
    let mut closed = 0;
    while closed < 2 {
        match done_rx.recv_timeout(grace.saturating_duration_since(Instant::now())) {
            Ok(()) => closed += 1,
            Err(_) => break,
        }
    }
    let lingering = closed < 2;
    if lingering {
        // Whatever still holds the pipes was started by it: stop it, so the
        // readers end too.
        kill_group(child.id());
    }
    let take = |kept: &Arc<Mutex<(Vec<u8>, bool)>>| {
        std::mem::take(&mut *kept.lock().expect("reader lock"))
    };
    let (stdout, cut) = take(&stdout);
    let (stderr, _) = take(&stderr);
    Ok((
        Output {
            status,
            stdout,
            stderr,
        },
        cut || lingering,
    ))
}

/// `out` if it succeeded, else an error with git's message.
pub fn checked(out: Output, args: &[&str]) -> anyhow::Result<Output> {
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out)
}

/// A remote URL with any password or token taken out, for showing and
/// saving outcomes. Over HTTP any user part goes (a token often sits there
/// alone); otherwise the user stays and a password goes.
pub fn redact(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, String::new()),
    };
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return url.to_owned();
    };
    let shown = if scheme.starts_with("http") {
        "***".to_owned()
    } else {
        match userinfo.split_once(':') {
            Some((user, _)) => format!("{user}:***"),
            None => userinfo.to_owned(),
        }
    };
    format!("{scheme}://{shown}@{host}{path}")
}

/// The host a remote URL names, for blocking every spelling of a push to
/// it: `https://host/…`, `ssh://[user@]host[:port]/…`, `user@host:…`.
pub fn host(url: &str) -> Option<String> {
    if let Some((_, rest)) = url.split_once("://") {
        let authority = rest.split('/').next()?;
        let host = authority.rsplit('@').next()?;
        let host = host.split(':').next()?;
        return (!host.is_empty()).then(|| host.to_owned());
    }
    // scp-like: [user@]host:path, but not a local path with a colon.
    if url.starts_with('/') || url.starts_with('.') {
        return None;
    }
    let (before, _) = url.split_once(':')?;
    if before.contains('/') {
        return None;
    }
    let host = before.rsplit('@').next()?;
    (!host.is_empty()).then(|| host.to_owned())
}

/// `[HOST/]OWNER/REPO` for `gh --repo`, when a URL names a repository on a
/// host the way GitHub URLs do.
pub fn gh_repo(url: &str) -> Option<String> {
    let host = host(url)?;
    let path = if let Some((_, rest)) = url.split_once("://") {
        rest.split_once('/')?.1
    } else {
        url.split_once(':')?.1
    };
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        [owner, repo] if host == "github.com" => Some(format!("{owner}/{repo}")),
        [owner, repo] => Some(format!("{host}/{owner}/{repo}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn output_within_keeps_what_was_read_when_a_descendant_holds_the_pipe() {
        use super::output_within;
        use std::process::Command;
        use std::time::{Duration, Instant};
        let mut cmd = Command::new("/bin/sh");
        // Prints, exits, and leaves a child holding stdout open for 30 s.
        cmd.args(["-c", "echo hi; /bin/sleep 30 & exit 0"]);
        let started = Instant::now();
        let (out, cut) = output_within(cmd, Duration::from_secs(20), 1024).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert!(out.status.success());
        assert_eq!(out.stdout, b"hi\n");
        assert!(cut, "what came after is cut");
    }

    use super::{gh_repo, host, redact};

    #[test]
    fn hosts_and_repositories_from_remote_urls() {
        for url in [
            "git@github.com:me/project.git",
            "https://github.com/me/project",
            "ssh://git@github.com:22/me/project.git",
            "https://token@github.com/me/project.git",
        ] {
            assert_eq!(host(url).as_deref(), Some("github.com"), "{url}");
            assert_eq!(gh_repo(url).as_deref(), Some("me/project"), "{url}");
        }
        assert_eq!(
            gh_repo("git@ghe.example.com:team/app.git").as_deref(),
            Some("ghe.example.com/team/app")
        );
        for local in [
            "/srv/git/project.git",
            "./project.git",
            "file:///srv/project.git",
        ] {
            assert_eq!(gh_repo(local), None, "{local}");
        }
        assert_eq!(host("/srv/git/project.git"), None);
    }

    #[test]
    fn passwords_never_leave_a_url() {
        assert_eq!(
            redact("https://me:ghp_secret@github.com/me/p.git"),
            "https://***@github.com/me/p.git"
        );
        assert_eq!(
            redact("https://ghp_secret@github.com/me/p.git"),
            "https://***@github.com/me/p.git"
        );
        assert_eq!(
            redact("ssh://git:pw@host/p.git"),
            "ssh://git:***@host/p.git"
        );
        assert_eq!(redact("ssh://git@host/p.git"), "ssh://git@host/p.git");
        assert_eq!(redact("git@github.com:me/p.git"), "git@github.com:me/p.git");
        assert_eq!(
            redact("https://github.com/me/p.git"),
            "https://github.com/me/p.git"
        );
    }
}
