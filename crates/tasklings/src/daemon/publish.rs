//! The runner's half of a run: publishing a commit the user approved, on a
//! job thread (it talks to remotes, which can take a while). From a clean
//! environment, to the push URL captured when the run started, with the
//! repository's hooks off; each step checks first whether it already
//! happened, so approving again after a failure or a crash repeats nothing.
//! The push is reported as soon as it's done, before the pull request is
//! tried.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, bail};
use tokio::sync::mpsc;

use super::main_loop::Event;
use super::runs::{Checkpoint, Outcome, Published, Run};
use crate::git;
use tasklings_core::spec::Publish;

/// How long one remote operation (`ls-remote`, `push`, `gh`) may take
/// before it counts as failed: a hung ssh or `gh` must not hold the run's
/// approval for ever.
const REMOTE_LIMIT: Duration = Duration::from_secs(180);

/// The most output kept from a remote command.
const OUTPUT_CAP: usize = 1024 * 1024;

/// How long the job waits for the loop to save the push before going on.
const SAVE_LIMIT: Duration = Duration::from_secs(30);

/// Publishes `run`'s checkpoint on a thread, telling the loop what happened.
/// The pull request is only tried once the loop has saved the push.
pub fn spawn(run: Run, events: mpsc::Sender<Event>) {
    std::thread::spawn(move || {
        let c = run
            .checkpoint
            .clone()
            .expect("approve checked the checkpoint");
        let finish = |push: Outcome, pr: Option<Outcome>, from: Option<String>| {
            let _ = events.blocking_send(Event::Published {
                run: run.id.clone(),
                outcome: Published {
                    oid: c.oid.clone(),
                    push,
                    pr,
                    from,
                },
            });
        };
        let push = match &c.push {
            Some(done) if done.ok => done.clone(),
            _ => {
                // Saving "this run creates that branch" before the push.
                let claim = |branch: &str| {
                    let (saved, was_saved) = std::sync::mpsc::channel();
                    let _ = events.blocking_send(Event::Creating {
                        run: run.id.clone(),
                        branch: branch.to_owned(),
                        saved,
                    });
                    was_saved.recv_timeout(SAVE_LIMIT) == Ok(true)
                };
                let pushed = match push(&run, &c, &claim) {
                    Ok(Pushed::Done(detail)) => Outcome {
                        ok: true,
                        detail,
                        url: None,
                    },
                    // Not what was reviewed: the card shows the new range.
                    Ok(Pushed::Changed(from)) => {
                        let detail = "what the push would send changed since you reviewed it (the \
                                      remote's copy of the base moved); look at the commits again, \
                                      then approve"
                            .to_owned();
                        return finish(
                            Outcome {
                                ok: false,
                                detail,
                                url: None,
                            },
                            None,
                            Some(from),
                        );
                    }
                    Err(err) => Outcome {
                        ok: false,
                        detail: format!("{err:#}"),
                        url: None,
                    },
                };
                let (saved, was_saved) = std::sync::mpsc::channel();
                let _ = events.blocking_send(Event::Pushed {
                    run: run.id.clone(),
                    oid: c.oid.clone(),
                    outcome: pushed.clone(),
                    saved,
                });
                if pushed.ok && was_saved.recv_timeout(SAVE_LIMIT) != Ok(true) {
                    // Stop before the PR rather than open one nobody recorded
                    // a push for; approving again finds the push and goes on.
                    return finish(pushed, None, None);
                }
                pushed
            }
        };
        let pr = push.ok.then(|| match (&c.pr, run.publish) {
            (Some(done), _) if done.ok => done.clone(),
            // Published straight onto the base: no pull request to open.
            (_, Publish::Branch) => Outcome {
                ok: true,
                detail: format!("none: pushed straight onto {}", run.base),
                url: None,
            },
            (_, Publish::Pr) => match open_pr(&run, &c) {
                Ok(Pr::Opened(url)) => Outcome {
                    ok: true,
                    detail: url.clone(),
                    url: Some(url),
                },
                Ok(Pr::NotHere(why)) => Outcome {
                    ok: true,
                    detail: why,
                    url: None,
                },
                Err(err) => Outcome {
                    ok: false,
                    detail: format!("{err:#}"),
                    url: None,
                },
            },
        });
        finish(push, pr, None);
    });
}

/// What a push did.
enum Pushed {
    Done(String),
    /// The remote's base moved since the review: the range starts here now.
    Changed(String),
}

/// What the pull request step came to.
enum Pr {
    /// Opened, or an open one found: its address.
    Opened(String),
    /// The push URL names no repository (a local path): the pushed branch is
    /// the end of it.
    NotHere(String),
}

/// Pushes the approved commit (to the run's branch, or in `branch` mode
/// straight onto the base) on the captured URL, with a lease on the tip it
/// verified. Refuses when the remote branch holds commits this one doesn't
/// include (in `pr` mode, unless this run pushed them itself), when the
/// repository's `url.*` settings changed since the run started or rewrite
/// the push URL, and when what the push would send differs from what was
/// reviewed. Reads the destination back afterwards.
fn push(run: &Run, c: &Checkpoint, claim: &dyn Fn(&str) -> bool) -> anyhow::Result<Pushed> {
    let remote = run.remote.as_ref().expect("checkpoint checked the remote");
    let repo = Path::new(&run.repo);
    let shown = git::redact(&remote.push_url);
    check_url_config(run)?;
    // What the push sends is everything between the remote's copy of the
    // base and this commit: read the base from the remote itself (a local
    // tracking ref may be stale, or rewritten by the agent).
    let base = format!("refs/heads/{}", run.base);
    let Some(remote_base) = remote_tip(repo, &remote.push_url, &base)? else {
        bail!(
            "{shown} has no {} branch, so there's nothing to publish onto; push {} there first, \
             then try again",
            run.base,
            run.base
        );
    };
    // Already there (an earlier attempt pushed it before a crash).
    if run.publish == Publish::Branch && remote_base == c.oid {
        return Ok(Pushed::Done(format!("already on {} on {shown}", run.base)));
    }
    if !git::exists(repo, &remote_base)? {
        let mut fetch = git::command(repo);
        fetch.args([
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-recurse-submodules",
            &remote.push_url,
            &base,
        ]);
        let (out, _) = git::output_within(fetch, REMOTE_LIMIT, OUTPUT_CAP).context("git fetch")?;
        git::checked(out, &["fetch"])?;
    }
    let from = git::run(repo, &["merge-base", &remote_base, &c.oid])
        .with_context(|| format!("this commit shares no history with {} on {shown}", run.base))?;
    if from != c.from {
        return Ok(Pushed::Changed(from));
    }
    let (target, lease) = match run.publish {
        // Straight onto the base: only as a fast-forward of the tip just
        // verified, which is also the lease. If the base moved on (it has
        // commits this one doesn't), stop and ask: never merge.
        Publish::Branch => {
            if from != remote_base {
                bail!(
                    "{} on {shown} has moved on since the run started, and this taskling publishes \
                     straight onto it; nothing was pushed. Send it back saying \"rebuild on the new {}\", \
                     then approve what it makes",
                    run.base,
                    run.base
                );
            }
            (base.clone(), remote_base.clone())
        }
        // A branch of the run's own: one that doesn't exist on the remote
        // yet, or that this run created there. Never someone else's, even as
        // a fast-forward: the card shows only this run's commits.
        Publish::Pr => {
            let target = format!("refs/heads/{}", c.target());
            let tip = remote_tip(repo, &remote.push_url, &target)?;
            // Created by this run: recorded after a push, or claimed before
            // one (a crash in between leaves only the claim).
            let ours = run.remote_branches.iter().any(|b| b == c.target())
                || run.creating.iter().any(|b| b == c.target());
            if ours && tip.as_deref() == Some(c.oid.as_str()) {
                return Ok(Pushed::Done(format!("already on {shown}")));
            }
            if tip.is_none() && !ours && !claim(c.target()) {
                bail!(
                    "couldn't record that this run creates {} on {shown}; nothing was pushed. \
                     Approve again to retry",
                    c.target()
                );
            }
            if let Some(tip) = &tip {
                if !ours {
                    bail!(
                        "{} already exists on {shown} and this run didn't create it; nothing was \
                         pushed. Send it back so the agent picks a new name",
                        c.target()
                    );
                }
                // Its own branch: replacing its own earlier push (an amend)
                // is fine; anything else on it must be in this commit.
                if !run.pushed.contains(tip) {
                    let ancestor = git::command(repo)
                        .args(["merge-base", "--is-ancestor", tip, &c.oid])
                        .status()
                        .context("running git merge-base")?;
                    if !ancestor.success() {
                        bail!(
                            "{} on {shown} has commits this one doesn't include; nothing was pushed",
                            c.target()
                        );
                    }
                }
            }
            (target, tip.unwrap_or_default())
        }
    };
    let mut cmd = git::command(repo);
    cmd.args([
        "push",
        "--quiet",
        "--no-follow-tags",
        // The user's config may recurse into submodules, which would push
        // other repositories (or skip this one).
        "--no-recurse-submodules",
        &format!("--force-with-lease={target}:{lease}"),
    ])
    .arg(&remote.push_url)
    .arg(format!("{}:{target}", c.oid));
    let (out, _) = git::output_within(cmd, REMOTE_LIMIT, OUTPUT_CAP).context("git push")?;
    git::checked(out, &["push"])?;
    // Read back: a push that exits 0 without updating the ref isn't done.
    let landed = remote_tip(repo, &remote.push_url, &target)?;
    if landed.as_deref() != Some(c.oid.as_str()) {
        bail!(
            "git push said it worked, but {target} on {shown} is at {}",
            landed.as_deref().unwrap_or("nothing")
        );
    }
    if run.publish == Publish::Branch {
        return Ok(Pushed::Done(follow(run, &remote.name, c, &shown)));
    }
    Ok(Pushed::Done(format!("pushed to {shown}")))
}

/// After a push straight onto the base, local refs catch up where that's
/// safe: the tracking ref always (so the run's next checkpoint and the next
/// run start from what was published), the user's own base branch only if
/// no worktree has it checked out and it is only behind. Says which.
fn follow(run: &Run, remote: &str, c: &Checkpoint, shown: &str) -> String {
    let repo = Path::new(&run.repo);
    let tracking = format!("refs/remotes/{remote}/{}", run.base);
    let _ = git::run(repo, &["update-ref", &tracking, &c.oid]);
    let local = format!("refs/heads/{}", run.base);
    let checked_out = git::run(repo, &["worktree", "list", "--porcelain"])
        .map(|list| list.lines().any(|l| l == format!("branch {local}")))
        .unwrap_or(true);
    // One read of the tip, checked and then used as the compare-and-swap
    // value: a commit the user makes in between fails the update instead of
    // being passed as "old" and overwritten.
    let moved = !checked_out
        && git::run(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{local}^{{commit}}"),
            ],
        )
        .is_ok_and(|old| {
            let behind = git::command(repo)
                .args(["merge-base", "--is-ancestor", &old, &c.oid])
                .status()
                .is_ok_and(|s| s.success());
            behind && git::run(repo, &["update-ref", &local, &c.oid, &old]).is_ok()
        });
    if moved {
        format!(
            "pushed onto {} on {shown}; your local {} moved with it",
            run.base, run.base
        )
    } else {
        format!(
            "pushed onto {} on {shown}; your local {} is behind it now: pull to get the work",
            run.base, run.base
        )
    }
}

/// Refuses when the repository's `url.*` settings changed since the run
/// started (they decide where a push goes), or when any of them rewrites the
/// push URL: the push and the reads around it must reach the same place.
fn check_url_config(run: &Run) -> anyhow::Result<()> {
    let now = git::config_matching(Path::new(&run.repo), r"^url\.")?;
    if now != run.url_config {
        bail!(
            "the repository's url.* settings changed since the run started, and they decide where a \
             push goes; check them with `git config --get-regexp '^url\\.'`, then try again"
        );
    }
    let url = &run
        .remote
        .as_ref()
        .expect("checkpoint checked the remote")
        .push_url;
    for line in now.lines() {
        if let Some((key, prefix)) = line.split_once(' ')
            && (key.ends_with(".insteadof") || key.ends_with(".pushinsteadof"))
            && url.starts_with(prefix)
        {
            bail!(
                "a url.*.insteadOf setting rewrites {} ({key}), so Tasklings can't be sure where the \
                 push would go; publish this one yourself",
                git::redact(url)
            );
        }
    }
    Ok(())
}

/// The commit `target` points at on `url`, if the branch exists there.
fn remote_tip(repo: &Path, url: &str, target: &str) -> anyhow::Result<Option<String>> {
    let mut cmd = git::command(repo);
    cmd.args(["ls-remote", url, target]);
    let (out, _) = git::output_within(cmd, REMOTE_LIMIT, OUTPUT_CAP)
        .with_context(|| format!("reading {}", git::redact(url)))?;
    let out = git::checked(out, &["ls-remote"])?;
    // `ls-remote` matches the end of a ref name (`refs/heads/main` also
    // finds `refs/heads/a/refs/heads/main`): take only the exact one.
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|line| {
            let (oid, name) = line.split_once('\t')?;
            (name == target).then(|| oid.to_owned())
        }))
}

/// Opens a draft pull request from the run's branch into its base, or finds
/// the open one; either way it must show the approved commit. In the
/// repository the push URL names, when `gh` can be told it.
fn open_pr(run: &Run, c: &Checkpoint) -> anyhow::Result<Pr> {
    let remote = run.remote.as_ref().expect("checkpoint checked the remote");
    let repo = Path::new(&run.repo);
    check_url_config(run)?;
    let tip = remote_tip(
        repo,
        &remote.push_url,
        &format!("refs/heads/{}", c.target()),
    )?;
    if tip.as_deref() != Some(c.oid.as_str()) {
        bail!(
            "{} on the remote changed after the push (it's at {}); have the agent call checkpoint again",
            c.target(),
            tip.as_deref().unwrap_or("nothing")
        );
    }
    // Every gh call names the repository the push went to. A push URL that
    // names none (a local path) has nothing to open a pull request on, and
    // the branch is already pushed: that's the end, not a failure. (Asking
    // gh which repository it sees here would answer about another remote.)
    let Some(target) = pr_repository(&remote.push_url) else {
        return Ok(Pr::NotHere(format!(
            "none: {} isn't a repository a pull request can be opened on; the branch {} is pushed there",
            git::redact(&remote.push_url),
            c.target()
        )));
    };
    let gh = |args: &[&str]| crate::gh::run(repo, Some(&target), args, REMOTE_LIMIT);
    // A pull request counts only if it targets the base and shows this
    // commit; its address must be a web address, since it becomes a link.
    let checked = |pr: &crate::gh::PrView| -> anyhow::Result<String> {
        let url = web_url(&pr.url)?;
        if pr.base_ref_name != run.base {
            bail!(
                "the pull request for {} ({url}) targets {}, not {}",
                c.target(),
                pr.base_ref_name,
                run.base
            );
        }
        if pr.head_ref_oid != c.oid {
            bail!(
                "the pull request for {} ({url}) shows another commit, {}",
                c.target(),
                pr.head_ref_oid
            );
        }
        Ok(url)
    };
    let open = crate::gh::pr_views(&gh(&[
        "pr",
        "list",
        "--head",
        c.target(),
        "--state",
        "open",
        "--json",
        crate::gh::PR_VIEW_FIELDS,
    ])?)?;
    if let Some(pr) = open
        .iter()
        .find(|pr| pr.base_ref_name == run.base)
        .or(open.first())
    {
        return checked(pr).map(Pr::Opened);
    }
    let title = git::run(repo, &["log", "-1", "--format=%s", &c.oid])?;
    let body = format!(
        "{}\n\nOpened by Tasklings for the `{}` taskling, after approval.",
        c.summary.trim(),
        run.taskling
    );
    let created = gh(&[
        "pr",
        "create",
        "--draft",
        "--head",
        c.target(),
        "--base",
        &run.base,
        "--title",
        &title,
        "--body",
        &body,
    ])?;
    let url = web_url(created.lines().last().unwrap_or(""))?;
    let shown = gh(&["pr", "view", &url, "--json", crate::gh::PR_VIEW_FIELDS])?;
    checked(&crate::gh::pr_view(&shown)?).map(Pr::Opened)
}

/// For tests, which stand a local bare repository in for GitHub: the
/// repository to open pull requests on when the push URL is a local path.
/// The repository a pull request would be opened on for a push to
/// `push_url`, or `None` when it names none (a local path, say): the run
/// diff says so before approval, and publishing stops at the push.
pub fn pr_repository(push_url: &str) -> Option<String> {
    git::gh_repo(push_url).or_else(test_repository)
}

fn test_repository() -> Option<String> {
    std::env::var("TASKLINGS_GH_REPO")
        .ok()
        .filter(|r| !r.is_empty())
}

/// A pull request's address, which becomes a link: only `https://`.
fn web_url(text: &str) -> anyhow::Result<String> {
    let url = text.trim();
    if !url.starts_with("https://") || url.contains(char::is_whitespace) {
        bail!("gh didn't print the pull request's address (it printed {url:?})");
    }
    Ok(url.to_owned())
}
