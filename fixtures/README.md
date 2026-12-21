# Fixtures

Real output recorded from the agent CLIs, scrubbed of local paths and usernames.
Each folder is named after the CLI and the exact version it came from.

## claude-2.1.327/hooks

One headless session (`claude -p`) that ran a Bash command, read a file and
failed to read a missing one. Recorded with a hook that saved stdin verbatim.

| Event | Recorded |
|---|---|
| SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, PostToolUseFailure, Stop, SessionEnd | yes |
| PermissionRequest, PreCompact | yes, in the interactive session `crates/tasklings-core/tests/trace/interactive-decline` (a declined commit, Esc at a prompt, `/compact`) |
| PermissionDenied | not yet: only auto mode's classifier raises it. A user's "No" at a prompt is a `PermissionRequest` with no result. |

Notes from the recording:

- Every event after `SessionStart` carries `prompt_id`; turns group on it.
  `SessionStart` has none, and `SessionEnd` carries the last prompt's ID, so
  neither belongs to a turn.
- `PostToolUseFailure` has `is_interrupt`, so interrupts are reported, not inferred.

## claude-2.1.348/hooks

From a real run (scrubbed) whose checkpoint call waited for approval.

- `PostToolUse-mcp-moved-to-background.json`: Claude Code moves a tool call
  still going after 120 s to the background; the agent gets a placeholder
  result and its turn can end.
- `UserPromptSubmit-task-notification.json`: the background task's result,
  handed to the agent as a prompt starting `<task-notification>` (here, the
  call abandoned after 1800 s with no word from the tool, which runs now
  turn off with `CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT=0`). The trace reader
  doesn't count such a prompt as the user's.

## claude-2.1.327/print-json

Responses from `claude -p --output-format json --json-schema <schema>`.
`credential_expires_at` is nulled.

- `structured-ok.json`: a tiny schema (`answer`, `count`), to pin the
  envelope. The parsed object is in `structured_output`; `result` holds the
  same JSON as text.
- `pass1-draft.json`, `pass2-questions.json`, `pass3-final.json`: one real
  `tasklings hatch` of the `fix-on-branch` session
  (`crates/tasklings-core/tests/trace/fix-on-branch`), replayed by the
  `distill_*` and `hatch_*` tests in `crates/tasklings/tests/cli.rs`.

Notes from the interactive recording:

- `PermissionRequest` has no `tool_use_id`; it matches the latest unanswered
  call with the same tool and input in the turn.
- `claude -p` raises `PermissionRequest` too, and refuses it itself. The
  `fix-on-branch` trace predates launch lines, so its two
  `{"launch":{"headless":true}}` lines were added by hand, one per `claude -p`
  call, 1 ms before each `SessionStart`.
- Esc at a prompt looks the same as choosing "No". `/compact` is not a
  `UserPromptSubmit`; it gives `PreCompact` (`trigger: "manual"`) and then
  `SessionStart` with `source: "compact"`.

## claude-2.1.327/clear

One interactive terminal started with `tasklings claude`: a prompt, `/clear`,
another prompt. `/clear` ends the session (`SessionEnd`, reason `clear`) and
carries on in the same terminal under a new session ID, in a new trace file
with no launch line (`SessionStart`, source `clear`). A terminal is a chain of
Claude sessions, which is why trace lines carry the terminal's ID (`term`).

## claude-2.1.354

- `global-config.json`: the parts of `~/.claude.json` runs read, cut down to
  three projects. `lastCost` (dollars) is that of the project's latest
  session, `lastSessionId`. Measured: it is written as the session exits,
  0.6 s after its terminal was closed; every worktree of a repository shares
  the repository's entry; and `/clear` writes the session it ends, then
  counts the next one from zero.
- `pre-tool-use/connector.json`: a call to a claude.ai connector's tool.
  `mcp_server.source` is `claudeai`, which a server from a config file never
  has. Measured alongside: `--strict-mcp-config` leaves connectors out; one
  that isn't signed in shows as `needs-auth` in a session even when
  `claude mcp list` says it's connected; and with `--setting-sources user` a
  project's `.mcp.json` neither loads nor asks to be enabled.
