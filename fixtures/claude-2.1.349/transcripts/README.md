Claude Code 2.1.349 transcript heads: the first records of a session typed in a terminal (`interactive.jsonl`,
`entrypoint: "cli"`) and of one run with `claude -p` (`print.jsonl`, `entrypoint: "sdk-cli"`). The SDKs write
`sdk-ts` and `sdk-py` the same way.

Scrubbed by hand from real transcripts: the record types and their order are kept (a few records with no
`entrypoint` come before the first `user` record), and only `type`, `entrypoint`, `sessionId`, `cwd`,
`version` and the message are kept, with made-up values. `transcript::interactive` reads only these heads,
never the rest of a transcript.
