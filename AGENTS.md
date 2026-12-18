# Rules for contributors (human or AI)

Read ARCHITECTURE.md first. Update its codemap in the same change that alters the structure.

1. tasklings-core is pure: no IO, no async, no clock, no env. Pass data in. Its only dependencies are serde and serde_json.
2. Only the store module knows paths under ~/.tasklings.
3. No trait without two real implementations today. Use closed enums instead.
4. No Manager/Service/Factory/Registry names. No event bus, plugin system or DI.
5. One daemon loop owns State. Spawn a task only for a blocking reader.
6. No new crate without a second consumer. No new dependency unless it replaces a hard problem; say which.
7. Errors: enums where callers branch, anyhow at the top, `?` to one boundary. No Result<_, String>, and no unwrap_or_default to hide a failure.
8. Panic on bugs. Exceptions: `guard` catches everything and exits 2; `hook trace` exits 0 and prints nothing.
9. The guard never emits "allow". Unparseable input becomes "ask".
10. Every external wire format is decoded in one module, pinned by fixtures under fixtures/<cli>-<version>/.
11. Tests are golden directories and recorded fixtures. No mocks that assert call order. Use real git, real tmux, and a temp HOME.
12. Use constants with a comment, not config. Add config only for what users actually differ on.
13. No utils/helpers modules. Put a helper beside its caller. Search before writing.
14. web/ is plain TS: no framework, no bundler. common/ never touches the DOM. All daemon calls go through rpc.ts.
15. A protocol change updates the Rust type, the TS type and the fixture together.
16. Everything the UI does is also a CLI subcommand.
17. No code for a later milestone. Delete instead of deprecating.
18. Nothing is taken from or shared with any other project.
