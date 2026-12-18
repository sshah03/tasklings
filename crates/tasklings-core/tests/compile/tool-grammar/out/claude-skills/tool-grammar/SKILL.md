---
name: "tool-grammar"
description: "Exercises how the compiler reads tool rules."
disable-model-invocation: true
allowed-tools: "Grep, mcp__github__get_issue"
---

# Tool grammar

Exercises how the compiler reads tool rules.

## Rules

- Before any command listed under Checkpoints, stop and wait for the user's approval.
- To push or open a pull request, commit your work and call the `checkpoint` tool from the `tasklings` MCP server: Tasklings publishes once the user approves. If that tool is unavailable, stop and ask the user.

## Never

- Never edit `migrations/**`

## Steps

1. Nothing

## Checkpoints

- Before `git push*`: show the diff and wait for approval.

## Done when

Never runs.
