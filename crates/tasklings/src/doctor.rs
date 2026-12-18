//! `tasklings doctor`: report the external tools Tasklings depends on.
//!
//! This doubles as the first-run check. It only asks each tool for its
//! version; it never starts a session. Codex is asked only once it has
//! sessions: running it at all can create its home.

use std::fmt;
use std::path::Path;
use std::process::Command;

use crate::store;

pub struct Tool {
    pub name: &'static str,
    pub version_args: &'static [&'static str],
    pub need: Need,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Required,
    Optional(&'static str),
}

/// How long a `--version` may take: they answer at once when they work.
const VERSION_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

pub const TOOLS: &[Tool] = &[
    Tool {
        name: "claude",
        version_args: &["--version"],
        need: Need::Required,
    },
    Tool {
        name: "codex",
        version_args: &["--version"],
        need: Need::Optional("used to bring in Codex sessions"),
    },
    Tool {
        name: "tmux",
        version_args: &["-V"],
        need: Need::Required,
    },
    Tool {
        name: "git",
        version_args: &["--version"],
        need: Need::Required,
    },
    Tool {
        name: "gh",
        version_args: &["--version"],
        need: Need::Optional("needed for tasklings that work with GitHub"),
    },
];

pub struct Report {
    rows: Vec<Row>,
}

struct Row {
    name: &'static str,
    need: Need,
    found: Option<String>,
}

impl Report {
    /// True when every required tool was found.
    pub fn ready(&self) -> bool {
        self.rows
            .iter()
            .all(|row| row.found.is_some() || row.need != Need::Required)
    }
}

/// `home` is the user's: Codex is only run when its home there has
/// sessions; otherwise it's looked for on `PATH`, not run.
pub fn check(home: &Path) -> Report {
    let rows = TOOLS
        .iter()
        .map(|tool| Row {
            name: tool.name,
            need: tool.need,
            found: if tool.name == "codex"
                && !store::codex_sessions_dir(&store::codex_home(home)).is_dir()
            {
                on_path("codex").then(|| "installed (no Codex sessions yet)".to_owned())
            } else {
                version_of(tool)
            },
        })
        .collect();
    Report { rows }
}

/// Whether `name` is an executable file in a `PATH` folder, without running
/// it.
fn on_path(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            std::fs::metadata(dir.join(name))
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

impl Report {
    /// The report as `daemon.status` carries it: one entry per tool.
    pub fn to_json(&self) -> serde_json::Value {
        self.rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "name": row.name,
                    "version": row.found,
                    "required": row.need == Need::Required,
                    "why": match row.need {
                        Need::Required => None,
                        Need::Optional(why) => Some(why),
                    },
                })
            })
            .collect()
    }
}

/// First non-empty line of the tool's version output, or `None` if it can't
/// be run or exits unsuccessfully.
fn version_of(tool: &Tool) -> Option<String> {
    // `claude` is whichever one Tasklings would launch.
    let program = if tool.name == "claude" {
        crate::launch::claude_bin()
    } else {
        tool.name.into()
    };
    let mut cmd = Command::new(program);
    cmd.args(tool.version_args);
    // A tool that hangs on `--version` counts as missing, not as a check
    // that never ends.
    let (output, _) = crate::git::output_within(cmd, VERSION_LIMIT, 4096).ok()?;
    if !output.status.success() {
        return None;
    }
    // Some tools print their version on stderr.
    let text = if output.stdout.is_empty() {
        output.stderr
    } else {
        output.stdout
    };
    String::from_utf8_lossy(&text)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for row in &self.rows {
            match (&row.found, row.need) {
                (Some(version), _) => writeln!(f, "ok       {:<7} {version}", row.name)?,
                (None, Need::Required) => writeln!(f, "missing  {:<7} required", row.name)?,
                (None, Need::Optional(why)) => {
                    writeln!(f, "missing  {:<7} optional: {why}", row.name)?
                }
            }
        }
        if self.ready() {
            writeln!(f, "\nReady.")
        } else {
            writeln!(
                f,
                "\nInstall the missing required tools, then run `tasklings doctor` again."
            )
        }
    }
}
