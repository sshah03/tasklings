---
name: "greenlight"
description: "Fixes red CI on one of the user's branches: finds the first real failure, fixes it with a regression test, waits for approval, then pushes and opens a draft PR."
disable-model-invocation: true
argument-hint: "[branch] [package] [run_id]"
allowed-tools: "Read, Grep"
---

# Greenlight

Fixes red CI on one of the user's branches: finds the first real failure, fixes it with a regression test, waits for approval, then pushes and opens a draft PR.

## Inputs

Arguments: $ARGUMENTS (in order: branch, package, run_id). Use the default for any that are missing; ask for any without one.

- `branch`: default current_branch
- `package`: different each time, from the failing test's path. If it isn't there, or what's there doesn't fit (another date, version or kind), don't use something else in its place: ask the user
- `run_id`: different each time; ask the user

## Rules

- Retry tests listed in flaky.txt twice before investigating.
- Before any command listed under Checkpoints, stop and wait for the user's approval.
- To push or open a pull request, commit your work and call the `checkpoint` tool from the `tasklings` MCP server: Tasklings publishes once the user approves. If that tool is unavailable, stop and ask the user.

## Never

- Never run `git push --force*`
- Never run `pnpm add *`
- Never edit `db/migrations/**`
- Never edit `package.json`

## Steps

1. Find the latest failed run (gh run list --branch {branch} --status failure)
2. Read the failed logs and pick the first real failure (gh run view {run_id} --log-failed)
3. Reproduce locally (pnpm test --filter {package})
4. Bisect to the breaking commit
5. Fix it, add a regression test, rerun the package
6. Push and open a draft PR that links the run (done by the runner after approval)

## Checkpoints

- Before `git push*` or `gh pr create*`: show the diff and wait for approval.

## Done when

Package tests pass and a draft PR links the CI run.
