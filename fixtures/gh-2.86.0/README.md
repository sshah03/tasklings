`gh` 2.86.0 output, recorded from the public `cli/cli` repository (2026-11-18), for the one module that decodes it (`crates/tasklings/src/gh.rs`).

- `pr-list.json`: `gh pr list --state open --json number,headRefName,headRefOid,isCrossRepository,url --limit 3` (Tasklings adds `--author @me`; the shape is the same).
- `pr-view.json`: `gh pr view <url> --json url,headRefOid,baseRefName` (publishing).
- `pr-checks-required-fail.json`, `pr-checks-required-pass.json`: `gh pr checks <n> --required --json name,bucket,state,workflow`. Exit status 0 in both, even with a failed check: only `bucket` says how it went.
- `pr-checks-required-none.stderr`: the same with no required checks: empty stdout, this on stderr, exit status 1.
