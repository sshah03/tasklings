//! The `tasklings` binary. See ARCHITECTURE.md for the codemap.
//!
//! `hook` and `guard` are dispatched before any argument parsing so they start
//! in a few milliseconds; agent CLIs call them on every event.

mod client;
mod codex;
mod daemon;
mod distill;
mod doctor;
mod export;
mod gh;
mod git;
mod hatch;
mod hook;
mod interview;
mod launch;
mod mcp;
mod store;
mod tmux;
mod traces;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
tasklings: hatch reusable agents from coding-agent sessions

Usage:
  tasklings doctor                       Check the tools Tasklings depends on
  tasklings compile <taskling.toml>      Write the skill files for Claude Code and Codex
           [--home <dir>]                  Write under <dir> instead of $HOME (for previews)
  tasklings claude [claude args…]        Start Claude Code with tracing on
  tasklings trace ls                     List recorded sessions, newest first
  tasklings trace show <session|file>    Show a session's turns, tool calls and corrections
  tasklings hatch <session>              Turn a session into a taskling: draft, interview, install
           [--describe <text>]             What you want the taskling to do
           [--from <turn>] [--to <turn>]   Only these turns
  tasklings distill <session|file>       Only draft the recipe (distiller pass 1), as JSON
           [--describe] [--from] [--to]
  tasklings serve                        Run the daemon in the foreground (other commands start it as needed)
  tasklings rpc <method> [json]          Call a daemon method and print the result, e.g. `rpc daemon.status`
  tasklings open [--print]               Open Tasklings in the browser (--print: only print its address)
  tasklings stop                         Stop the daemon; terminal sessions keep running
  tasklings session ls                   List terminal sessions (● = running)
  tasklings session new [dir] [--detach] Start Claude Code in a new terminal and attach to it
  tasklings session attach <id>          Attach this terminal to a session (detach with Ctrl-b d)
  tasklings session kill <id>            End a session
  tasklings hook trace                   (called by Claude Code) record one hook event
  tasklings guard <policy.json>          (called by Claude Code in a run) check one tool call
  tasklings mcp                          (started by Claude Code in a run) the checkpoint tool
  tasklings --version                    Print the version
  tasklings --help                       Print this help
";

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    match args.nth(1) {
        Some(first) if first == "hook" => return hook::main(args.next()),
        Some(first) if first == "guard" => return hook::guard_main(args.next()),
        Some(first) if first == "mcp" => return mcp::main(),
        _ => {}
    }
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("tasklings: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> anyhow::Result<ExitCode> {
    use lexopt::prelude::*;

    let mut parser = lexopt::Parser::from_env();
    match parser.next()? {
        None | Some(Short('h') | Long("help")) => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        Some(Short('V') | Long("version")) => {
            println!("tasklings {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        Some(Value(cmd)) => match cmd.string()?.as_str() {
            "doctor" => {
                if let Some(arg) = parser.next()? {
                    return Err(arg.unexpected().into());
                }
                let report = doctor::check(&store::home()?);
                print!("{report}");
                Ok(if report.ready() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                })
            }
            "compile" => {
                let mut spec: Option<PathBuf> = None;
                let mut home: Option<PathBuf> = None;
                while let Some(arg) = parser.next()? {
                    match arg {
                        Long("home") => home = Some(parser.value()?.into()),
                        Value(path) if spec.is_none() => spec = Some(path.into()),
                        _ => return Err(arg.unexpected().into()),
                    }
                }
                let Some(spec) = spec else {
                    anyhow::bail!("compile needs a path to a taskling.toml");
                };
                let home = match home {
                    Some(home) => home,
                    None => store::home()?,
                };
                print!("{}", export::run(&spec, &home)?);
                Ok(ExitCode::SUCCESS)
            }
            "trace" => {
                let base = store::tasklings_home()?;
                let sub = match parser.next()? {
                    Some(Value(sub)) => sub.string()?,
                    Some(arg) => return Err(arg.unexpected().into()),
                    None => anyhow::bail!("trace needs `ls` or `show <session>`"),
                };
                let output = match sub.as_str() {
                    "ls" => traces::list(&base)?,
                    "show" => {
                        let Some(Value(which)) = parser.next()? else {
                            anyhow::bail!("trace show needs a session ID or a trace file");
                        };
                        traces::show(&base, &which.string()?)?
                    }
                    other => anyhow::bail!("unknown trace command `{other}`; use `ls` or `show`"),
                };
                if let Some(arg) = parser.next()? {
                    return Err(arg.unexpected().into());
                }
                print!("{output}");
                Ok(ExitCode::SUCCESS)
            }
            "distill" => {
                let (request, home) = distill_args(&mut parser)?;
                if home.is_some() {
                    anyhow::bail!("distill doesn't install anything, so it takes no --home");
                }
                print!("{}", distill::run(&store::tasklings_home()?, &request)?);
                Ok(ExitCode::SUCCESS)
            }
            "hatch" => {
                let (distill, home) = distill_args(&mut parser)?;
                if home.is_some() {
                    anyhow::bail!(
                        "hatch installs into your home; preview a spec elsewhere with `tasklings compile --home`"
                    );
                }
                if distill.which.contains('/') || distill.which.ends_with(".jsonl") {
                    anyhow::bail!(
                        "hatch takes a session ID (see `tasklings session ls`); `tasklings distill` reads trace files"
                    );
                }
                let request = hatch::Request { distill };
                hatch::run(
                    &store::tasklings_home()?,
                    &request,
                    &mut std::io::stdin().lock(),
                    &mut std::io::stdout().lock(),
                )?;
                Ok(ExitCode::SUCCESS)
            }
            "serve" => {
                no_more_args(&mut parser)?;
                daemon::serve(&store::tasklings_home()?)
            }
            "rpc" => {
                let method = match parser.next()? {
                    Some(Value(method)) => method.string()?,
                    _ => {
                        anyhow::bail!("rpc needs a method name, e.g. `tasklings rpc daemon.status`")
                    }
                };
                let params: serde_json::Value = match parser.next()? {
                    Some(Value(json)) => serde_json::from_str(&json.string()?)
                        .map_err(|err| anyhow::anyhow!("the params aren't JSON: {err}"))?,
                    Some(arg) => return Err(arg.unexpected().into()),
                    None => serde_json::json!({}),
                };
                no_more_args(&mut parser)?;
                let mut connection = client::connect(&store::tasklings_home()?)?;
                let result = connection.call(&method, params)?;
                println!("{result:#}");
                Ok(ExitCode::SUCCESS)
            }
            "open" => {
                // `--print`: only print the address (the desktop shell loads
                // it in its own window).
                let print = match parser.next()? {
                    None => false,
                    Some(Long("print")) => true,
                    Some(other) => return Err(other.unexpected().into()),
                };
                no_more_args(&mut parser)?;
                // The address carries the web token, which is the user's:
                // never handed to an agent in a run.
                if std::env::var_os("TASKLINGS_RUN").is_some_and(|r| !r.is_empty()) {
                    anyhow::bail!("not from inside a run");
                }
                let base = store::tasklings_home()?;
                // Connecting starts the daemon if needed; daemon.json then
                // has this start's port and token.
                client::connect(&base)?;
                let url = client::page_url(&base)?;
                if print {
                    println!("{url}");
                    return Ok(ExitCode::SUCCESS);
                }
                let status = std::process::Command::new("open").arg(&url).status()?;
                if !status.success() {
                    println!("Open this in a browser: {url}");
                }
                Ok(ExitCode::SUCCESS)
            }
            "stop" => {
                no_more_args(&mut parser)?;
                match client::connect_existing(&store::tasklings_home()?)? {
                    Some(mut connection) => {
                        connection.call("daemon.stop", serde_json::json!({}))?;
                        println!("Stopped the daemon. Terminal sessions keep running.");
                    }
                    None => println!("The daemon isn't running."),
                }
                Ok(ExitCode::SUCCESS)
            }
            "session" => session_command(&mut parser),
            "claude" => {
                let args: Vec<_> = parser.raw_args()?.collect();
                match launch::exec_claude(args)? {}
            }
            other => anyhow::bail!("unknown command `{other}`; see `tasklings --help`"),
        },
        Some(arg) => Err(arg.unexpected().into()),
    }
}

/// The session and options shared by `distill` and `hatch`.
fn distill_args(
    parser: &mut lexopt::Parser,
) -> anyhow::Result<(distill::Request, Option<PathBuf>)> {
    use lexopt::prelude::*;

    let mut request = distill::Request {
        which: String::new(),
        description: None,
        from: None,
        to: None,
    };
    let mut home = None;
    while let Some(arg) = parser.next()? {
        match arg {
            Long("describe") => request.description = Some(parser.value()?.string()?),
            Long("from") => request.from = Some(parser.value()?.parse()?),
            Long("to") => request.to = Some(parser.value()?.parse()?),
            Long("home") => home = Some(parser.value()?.into()),
            Value(which) if request.which.is_empty() => request.which = which.string()?,
            _ => return Err(arg.unexpected().into()),
        }
    }
    if request.which.is_empty() {
        anyhow::bail!("give a session ID or a trace file; see `tasklings trace ls`");
    }
    Ok((request, home))
}

fn no_more_args(parser: &mut lexopt::Parser) -> anyhow::Result<()> {
    match parser.next()? {
        Some(arg) => Err(arg.unexpected().into()),
        None => Ok(()),
    }
}

/// `tasklings session ls|new|attach|kill`: porcelain over the session methods.
fn session_command(parser: &mut lexopt::Parser) -> anyhow::Result<ExitCode> {
    use lexopt::prelude::*;
    use std::os::unix::process::CommandExt;

    let base = store::tasklings_home()?;
    let sub = match parser.next()? {
        Some(Value(sub)) => sub.string()?,
        _ => anyhow::bail!("session needs `ls`, `new`, `attach` or `kill`"),
    };
    match sub.as_str() {
        "ls" => {
            no_more_args(parser)?;
            let list = client::connect(&base)?.call("session.list", serde_json::json!({}))?;
            let sessions = list["sessions"]
                .as_array()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("the daemon's session list has no `sessions`"))?;
            if sessions.is_empty() {
                println!("No sessions yet. Start one with `tasklings session new`.");
            }
            for s in sessions {
                let live = if s["live"] == true { "●" } else { " " };
                let turns = match s["turns"].as_u64().unwrap_or(0) {
                    1 => "  1 turn ".to_owned(),
                    n => format!("{n:>3} turns"),
                };
                let title = s["title"].as_str().unwrap_or("");
                println!(
                    "{live} {}  {turns}  {title}",
                    s["id"].as_str().unwrap_or("?")
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        "new" => {
            let mut dir: Option<PathBuf> = None;
            let mut detach = false;
            while let Some(arg) = parser.next()? {
                match arg {
                    Long("detach") => detach = true,
                    Value(path) if dir.is_none() => dir = Some(path.into()),
                    _ => return Err(arg.unexpected().into()),
                }
            }
            let dir = match dir {
                Some(dir) => dir,
                None => std::env::current_dir()?,
            };
            let dir = std::fs::canonicalize(&dir)
                .map_err(|err| anyhow::anyhow!("{}: {err}", dir.display()))?;
            let opened =
                client::connect(&base)?.call("session.open", serde_json::json!({ "cwd": dir }))?;
            let id = opened["id"].as_str().unwrap_or_default().to_owned();
            if detach {
                println!("{id}");
                return Ok(ExitCode::SUCCESS);
            }
            let err = tmux::Tmux::new(&base).attach(&id).exec();
            anyhow::bail!("couldn't attach with tmux: {err}")
        }
        "attach" => {
            let Some(Value(id)) = parser.next()? else {
                anyhow::bail!("session attach needs a session ID; see `tasklings session ls`");
            };
            no_more_args(parser)?;
            // A session after a /clear lives in its terminal's tmux session.
            let id = id.string()?;
            let term = match client::connect_existing(&base)? {
                Some(mut daemon) => daemon.call("session.list", serde_json::json!({}))?["sessions"]
                    .as_array()
                    .and_then(|list| list.iter().find(|s| s["id"] == id.as_str()))
                    .and_then(|s| s["term"].as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| id.clone()),
                None => id.clone(),
            };
            let err = tmux::Tmux::new(&base).attach(&term).exec();
            anyhow::bail!("couldn't attach with tmux: {err}")
        }
        "kill" => {
            let Some(Value(id)) = parser.next()? else {
                anyhow::bail!("session kill needs a session ID");
            };
            no_more_args(parser)?;
            let closed = client::connect(&base)?
                .call("session.close", serde_json::json!({ "id": id.string()? }))?;
            if closed["closed"] == true {
                println!("Ended the session.");
            } else {
                println!("No such session is running.");
            }
            Ok(ExitCode::SUCCESS)
        }
        other => anyhow::bail!("unknown session command `{other}`"),
    }
}
