---
name: "gated-tools"
description: "Exercises which tool rules the compiler must refuse to pre-approve."
disable-model-invocation: true
allowed-tools: "Bash(git status:*), Bash(pnpm test:*), Read"
---

# Gated tools

Exercises which tool rules the compiler must refuse to pre-approve.

## Rules

- Before any command listed under Checkpoints, stop and wait for the user's approval.
- To push or open a pull request, commit your work and call the `checkpoint` tool from the `tasklings` MCP server: Tasklings publishes once the user approves. If that tool is unavailable, stop and ask the user.

## Never

- Never run `rm -rf*`
- Never run `pnpm add *`

## Steps

1. Nothing

## Checkpoints

- Before `git push*` or `git push --force*`: show the diff and wait for approval.

## Done when

Never runs.
