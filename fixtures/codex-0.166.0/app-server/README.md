`codex app-server` 0.166.0 over stdio, one JSON-RPC message per line, recorded from a scratch interactive session
(`codex -s read-only -a on-request` in an empty repository: `git status --short`, then a command declined at the approval
prompt with Escape, then a second prompt that ran `ls -la`).

- `initialize.json`: the reply to `initialize` (its `userAgent` carries the Codex version).
- `notification.json`: what came between replies (`remoteControl/status/changed`).
- `thread-list.json`: the reply to `thread/list {useStateDbOnly: true}` (filtered to this thread).
- `turns-list.json`: the reply to `thread/turns/list {itemsView: "full", sortDirection: "asc"}`.

What it shows: item types `userMessage`, `agentMessage` (`commentary`, `final_answer`), `commandExecution` (`completed`,
command as `/bin/zsh -lc '<cmd>'`; `aggregatedOutput` null for `git status`, the listing for `ls -la`); turn statuses `interrupted` and `completed`. The declined
command isn't in the history at all: its turn just reads `interrupted`.

Scrubbed: the home folder is `/Users/me`, the repository `/Users/me/project`, the username in output `user`; every thread, turn, item and client ID is a placeholder (`00000000-0000-7000-8000-<n>`, consistent across files); `preview`, `name`, the git SHA, the rollout file name, read states, the host name and installation ID replaced.
