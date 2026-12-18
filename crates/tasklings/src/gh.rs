//! `gh`, GitHub's CLI: running it, and the one place its output is decoded
//! (AGENTS.md rule 10, pinned by `fixtures/gh-2.86.0/`). Publishing reads
//! pull requests here; CI events read the user's pull requests and their
//! required checks.

use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use anyhow::{Context, bail};
use serde::Deserialize;

use crate::git;

/// The most of `gh`'s output kept.
const OUTPUT_CAP: usize = 1024 * 1024;

/// `gh` in `dir`, with the daemon's environment (not a run pane's shim) and
/// no prompts.
pub fn command(dir: &Path) -> Command {
    let mut cmd = Command::new("gh");
    cmd.current_dir(dir).env("GH_PROMPT_DISABLED", "1");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd
}

/// Runs `gh args` in `dir` (naming `repo` when given), within `limit`.
pub fn output(
    dir: &Path,
    repo: Option<&str>,
    args: &[&str],
    limit: Duration,
) -> anyhow::Result<Output> {
    let mut cmd = command(dir);
    cmd.args(args);
    if let Some(repo) = repo {
        cmd.args(["--repo", repo]);
    }
    let (out, _) =
        git::output_within(cmd, limit, OUTPUT_CAP).context("running gh (is it installed?)")?;
    Ok(out)
}

/// Runs `gh args`; its stdout, or an error with what it said.
pub fn run(
    dir: &Path,
    repo: Option<&str>,
    args: &[&str],
    limit: Duration,
) -> anyhow::Result<String> {
    let out = output(dir, repo, args, limit)?;
    if !out.status.success() {
        bail!(
            "gh {} failed: {}",
            args.iter().take(2).copied().collect::<Vec<_>>().join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// A pull request as publishing checks it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrView {
    pub url: String,
    pub head_ref_oid: String,
    pub base_ref_name: String,
}

/// The fields `PrView` reads.
pub const PR_VIEW_FIELDS: &str = "url,headRefOid,baseRefName";

/// `gh pr view --json PR_VIEW_FIELDS`.
pub fn pr_view(text: &str) -> anyhow::Result<PrView> {
    serde_json::from_str(text).context("gh pr view didn't print the pull request")
}

/// `gh pr list --json PR_VIEW_FIELDS` (empty output is none).
pub fn pr_views(text: &str) -> anyhow::Result<Vec<PrView>> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(text).context("gh pr list didn't print a list of pull requests")
}

/// One of the user's open pull requests.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MyPr {
    pub number: u64,
    pub head_ref_name: String,
    pub head_ref_oid: String,
    /// From a fork: its head isn't a branch of this repository.
    pub is_cross_repository: bool,
    pub url: String,
}

/// The fields `MyPr` reads.
pub const MY_PR_FIELDS: &str = "number,headRefName,headRefOid,isCrossRepository,url";

/// `gh pr list --author @me --json MY_PR_FIELDS`. A pull request whose head
/// isn't a plain commit ID is an error: it's used to pin a run.
pub fn my_prs(text: &str) -> anyhow::Result<Vec<MyPr>> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let prs: Vec<MyPr> =
        serde_json::from_str(text).context("gh pr list didn't print a list of pull requests")?;
    if let Some(bad) = prs.iter().find(|p| !is_oid(&p.head_ref_oid)) {
        bail!(
            "gh pr list gave #{} a head that isn't a commit ID",
            bad.number
        );
    }
    Ok(prs)
}

/// A full commit ID: 40 lowercase hex digits.
pub fn is_oid(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// How one check went: `gh`'s `bucket`, the one field that says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Bucket {
    Pass,
    Fail,
    Pending,
    Skipping,
    Cancel,
    /// One this version doesn't know: treated as not finished.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Check {
    pub name: String,
    pub bucket: Bucket,
}

/// The fields `Check` reads (and what the fixtures hold).
pub const CHECK_FIELDS: &str = "name,bucket,state,workflow";

/// Where a pull request's required checks stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Required {
    /// The repository requires no checks.
    None,
    /// Some haven't finished.
    Pending,
    /// All finished; these failed (or were cancelled).
    Failed(Vec<String>),
    Passed,
}

/// `gh pr checks <n> --required --json CHECK_FIELDS`, from its whole
/// output: the exit status says nothing about failures (0 with a failed
/// check; 8 while some are pending), only `bucket` does; with no required
/// checks it prints nothing and says so on stderr (exit 1). Anything else
/// is an error. Failed means a check failed: a cancelled one alone isn't a
/// failure of the work.
pub fn required_checks(out: &Output) -> anyhow::Result<Required> {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stdout.trim().is_empty() {
        if out.status.code() == Some(1) && stderr.contains("no required checks") {
            return Ok(Required::None);
        }
        bail!("gh pr checks failed: {}", stderr.trim());
    }
    if !matches!(out.status.code(), Some(0 | 8)) {
        bail!("gh pr checks ended with {}: {}", out.status, stderr.trim());
    }
    let checks: Vec<Check> =
        serde_json::from_str(&stdout).context("gh pr checks didn't print a list of checks")?;
    if checks
        .iter()
        .any(|c| matches!(c.bucket, Bucket::Pending | Bucket::Unknown))
    {
        return Ok(Required::Pending);
    }
    let failed: Vec<String> = checks
        .iter()
        .filter(|c| c.bucket == Bucket::Fail)
        .map(|c| c.name.clone())
        .collect();
    Ok(if failed.is_empty() {
        Required::Passed
    } else {
        Required::Failed(failed)
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    use super::{Required, my_prs, pr_view, required_checks};

    fn out(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn recorded_pull_requests_decode() {
        let prs = my_prs(include_str!("../../../fixtures/gh-2.86.0/pr-list.json")).unwrap();
        assert_eq!(prs.len(), 3);
        assert!(prs[0].is_cross_repository);
        assert!(
            prs.iter()
                .all(|p| p.url.starts_with("https://") && p.head_ref_oid.len() == 40)
        );
        let view = pr_view(include_str!("../../../fixtures/gh-2.86.0/pr-view.json")).unwrap();
        assert_eq!(view.base_ref_name, "trunk");
    }

    #[test]
    fn required_checks_are_read_from_their_buckets_not_the_exit_status() {
        let failed = out(
            0,
            include_str!("../../../fixtures/gh-2.86.0/pr-checks-required-fail.json"),
            "",
        );
        assert_eq!(
            required_checks(&failed).unwrap(),
            Required::Failed(vec!["build (windows-latest)".into()])
        );
        let passed = out(
            0,
            include_str!("../../../fixtures/gh-2.86.0/pr-checks-required-pass.json"),
            "",
        );
        assert_eq!(required_checks(&passed).unwrap(), Required::Passed);
        let none = out(
            1,
            "",
            include_str!("../../../fixtures/gh-2.86.0/pr-checks-required-none.stderr"),
        );
        assert_eq!(required_checks(&none).unwrap(), Required::None);
        let pending = out(
            8,
            r#"[{"bucket":"pending","name":"build","state":"PENDING","workflow":""},{"bucket":"fail","name":"lint","state":"FAILURE","workflow":""}]"#,
            "",
        );
        assert_eq!(
            required_checks(&pending).unwrap(),
            Required::Pending,
            "not settled while one runs"
        );
        let odd = out(
            0,
            r#"[{"bucket":"queued-somehow","name":"build","state":"X","workflow":""}]"#,
            "",
        );
        assert_eq!(
            required_checks(&odd).unwrap(),
            Required::Pending,
            "an unknown bucket isn't finished"
        );
        assert!(required_checks(&out(1, "", "HTTP 401: Bad credentials")).is_err());
        let cancelled = out(
            0,
            r#"[{"bucket":"cancel","name":"build","state":"CANCELLED","workflow":""}]"#,
            "",
        );
        assert_eq!(
            required_checks(&cancelled).unwrap(),
            Required::Passed,
            "a cancelled check alone isn't a failure"
        );
        let odd_exit = out(
            4,
            include_str!("../../../fixtures/gh-2.86.0/pr-checks-required-fail.json"),
            "auth",
        );
        assert!(
            required_checks(&odd_exit).is_err(),
            "an exit gh doesn't use for checks is an error"
        );
        assert!(my_prs(r#"[{"headRefName":"x","headRefOid":"é","isCrossRepository":false,"number":1,"url":"https://x"}]"#).is_err());
    }
}
