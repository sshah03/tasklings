<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./docs/mascots-dark.svg" />
    <img src="./docs/mascots.svg" width="413" alt="Six tasklings: a bunny, a chick, a frog, a sprout and a bat, each in its eggshell, and an egg starting to crack" />
  </picture>
</p>

<h1 align="center">Tasklings</h1>

<p align="center">Turn a coding-agent session that went well into an agent you can run again.</p>

<p align="center">
  <a href="https://github.com/sshah03/tasklings/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/sshah03/tasklings/ci.yml?branch=master&amp;label=tests" alt="Tests" /></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-3E8E86" alt="License: Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/platform-macOS-3E8E86" alt="Platform: macOS" />
  <img src="https://img.shields.io/badge/runs-Claude%20Code-3E8E86" alt="Runs Claude Code" />
  <a href="#status"><img src="https://img.shields.io/badge/status-early-E2B13C" alt="Status: early" /></a>
</p>

<p align="center">
  <a href="https://tasklings.ai">Website</a> ·
  <a href="./ARCHITECTURE.md">Architecture</a> ·
  <a href="./AGENTS.md">Contributing</a>
</p>

https://github.com/user-attachments/assets/bc6bccc3-2422-4814-b607-f17c9a51ce55

Work with Claude Code in Tasklings' terminals as usual. When a session does something you'll want again, hatch it: Tasklings reads the session, drafts a recipe, asks you a few questions about what it couldn't tell, and installs it as a Claude Code skill. Next time, run it on a new repo or folder and approve the result.

## What it does

- Each step of a recipe comes from the session: what the agent did and what you corrected. You can see which turn each step came from.
- A run in a repository gets its own branch and worktree. A run in a folder writes to a new folder inside it and asks before changing files elsewhere.
- When a repository run has commits ready, it stops and shows them to you. Tasklings pushes them or opens the pull request only after you approve. You can also send the work back with a note.
- Commands the recipe says to check first, and anything that installs software for the whole Mac, ask you before they run.
- If the session read from your claude.ai connectors (mail, calendar, files), its runs can too. Anything that sends or changes something there asks you each time.
- A taskling can run once at a set time, on chosen days at a set time, or when CI fails on one of your pull requests.
- Share a taskling through a repository: Tasklings writes the recipe to `.tasklings/`, you commit it, and teammates who use Tasklings can look it over and add it.
- A taskling is a TOML file plus a Claude Code skill in `~/.claude/skills`, so `/<name>` (say, `/fix-tests`) runs it in any Claude Code session, with or without Tasklings.

## Install

You need a Mac, [Claude Code](https://claude.com/product/claude-code) (signed in), git, and tmux (`brew install tmux`). [GitHub CLI](https://cli.github.com) is optional, for pull requests.

### Download the beta

For Macs with Apple silicon. It isn't signed with an Apple developer account yet, so macOS blocks it the first time.

1. Download the zip from [Releases](https://github.com/sshah03/tasklings/releases), unzip it, and drag Tasklings to your Applications folder in Finder.
2. Open it, and click **Done** on the message from macOS.
3. In System Settings > Privacy & Security, scroll down to Security and click **Open Anyway**.

### Build from source

You also need Apple's Command Line Tools (`xcode-select --install`), [Rust](https://rustup.rs) (rustup picks the pinned version), and Node.

```bash
git clone https://github.com/sshah03/tasklings && cd tasklings
(cd web && npm ci && npm run build)
cargo build --release
target/release/tasklings doctor   # checks the tools above
target/release/tasklings open     # starts Tasklings in your browser
```

For the desktop app:

```bash
cargo install tauri-cli
cd crates/tasklings-desktop && cargo tauri build --config tauri.bundle.json
```

## Status

Early beta, and in active development.

- Recipes and the files in `~/.tasklings` may change between versions, with no migration yet.
- A run works with your own Claude Code login, git credentials and network access. Tasklings asks before risky commands and publishes only what you approve, but that's a check on a mistaken agent, not a sandbox. Watch early runs.
- Codex sessions can be hatched, but their runs use Claude Code. Scheduled runs fire only while Tasklings is open, and not yet for a taskling that uses your browser or connectors.

## License

[Apache-2.0](./LICENSE)
