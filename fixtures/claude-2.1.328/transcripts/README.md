Claude Code 2.1.328 transcripts (`~/.claude/projects/<folder>/<session>.jsonl`), recorded from a scratch session
(`claude -p` in an empty repository: write a file, `cat` it, `ls -la`, then a resumed `touch` that permissions refused).

Scrubbed for the repository: only `user`, `assistant` and `ai-title` records, only the keys the decoder reads,
thinking text emptied, the username in tool output replaced with `user`. Request bodies, attachments, file history and
account IDs were dropped (they carry private data and the decoder ignores them).
