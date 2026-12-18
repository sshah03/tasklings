# MCP messages from Claude Code 2.1.328

What Claude Code sent `tasklings mcp` (through a logging wrapper) when a `claude -p` session called the `checkpoint` tool, one message per file, in order. It first tries `server/discover` (a newer MCP revision) and, when that's refused with -32601, falls back to `initialize`. `crates/tasklings/src/mcp.rs` decodes each of them in its tests.
