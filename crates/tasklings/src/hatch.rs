//! `tasklings hatch`: the terminal front end of a hatch attempt. The daemon
//! owns the attempt (see `daemon::hatches`); this starts it, waits on its
//! stage, runs the interview in the terminal, and asks the daemon to install
//! the result. The web client drives the same methods.

use std::fmt::Write as _;
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, bail};
use serde_json::{Value, json};
use tasklings_core::compile::Root;
use tasklings_core::distill::{Draft, Questions};
use tasklings_core::spec::{Engine, Taskling};

use crate::client::{self, Connection};
use crate::{distill, interview, store};

/// How often to look at a pass that's running.
const POLL: Duration = Duration::from_millis(200);

pub struct Request {
    pub distill: distill::Request,
}

pub fn run(
    base: &Path,
    request: &Request,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let mut daemon = client::connect(base)?;
    let d = &request.distill;
    writeln!(out, "Reading the session…")?;
    out.flush()?;
    let started = daemon.call(
        "hatch.start",
        json!({ "session": d.which, "from": d.from, "to": d.to, "describe": d.description }),
    )?;
    let id = started["id"]
        .as_str()
        .context("hatch.start gave no ID")?
        .to_owned();

    let attempt = wait(&mut daemon, &id, "review")?;
    let draft: Draft = serde_json::from_value(attempt["draft"].clone())?;
    writeln!(
        out,
        "\nDraft recipe:\n{}",
        steps(&draft.to_taskling(Engine::Claude))
    )?;

    writeln!(out, "Writing questions…")?;
    out.flush()?;
    daemon.call("hatch.questions", json!({ "id": id }))?;
    let attempt = wait(&mut daemon, &id, "interview")?;
    let questions: Questions = serde_json::from_value(attempt["questions"].clone())?;
    let answers = interview::ask(&questions, input, out)?;

    writeln!(out, "\nWriting the final recipe…")?;
    out.flush()?;
    daemon.call("hatch.answer", json!({ "id": id, "answers": answers }))?;
    let attempt = wait(&mut daemon, &id, "naming")?;
    let final_draft: Draft = serde_json::from_value(attempt["final"].clone())?;
    // The final policy is shown before anything is installed: naming it is
    // accepting it, and ending the input here hatches nothing.
    writeln!(
        out,
        "\n{}",
        summary(&final_draft.to_taskling(Engine::Claude))
    )?;
    let changes = changes(&attempt["changes"]);
    if !changes.is_empty() {
        writeln!(
            out,
            "Changed by the final pass, from the recipe you reviewed:"
        )?;
        for line in changes {
            writeln!(out, "  {line}")?;
        }
        writeln!(out)?;
    }
    writeln!(out, "Name it to install it, or press Ctrl-C to stop.")?;
    let home = store::home()?;
    let taken = |name: &str| {
        store::taskling_path(base, name).exists()
            || store::export_root(&home, Root::ClaudeSkills)
                .join(name)
                .exists()
    };
    let name = interview::name(&final_draft.name, taken, input, out)?;

    let installed = daemon.call("hatch.install", json!({ "id": id, "name": name }))?;
    writeln!(out, "\nHatched {name}.")?;
    writeln!(out, "Saved {}", installed["spec"].as_str().unwrap_or("?"))?;
    for file in installed["files"].as_array().into_iter().flatten() {
        writeln!(out, "Wrote {}", file.as_str().unwrap_or("?"))?;
    }
    let dropped: Vec<&str> = installed["dropped_tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !dropped.is_empty() {
        writeln!(
            out,
            "Not pre-approved, so they'll prompt: {}",
            dropped.join(", ")
        )?;
    }
    writeln!(out, "\nRun it in Claude Code with /{name}")?;
    Ok(())
}

/// Polls the attempt until it reaches `stage`, or fails with the pass's error.
fn wait(daemon: &mut Connection, id: &str, stage: &str) -> anyhow::Result<Value> {
    loop {
        let attempt = daemon.call("hatch.get", json!({ "id": id }))?;
        // The pass writes its file before the daemon clears `running`; the
        // next step is only accepted once both are true.
        if attempt["stage"] == stage && attempt["running"].is_null() {
            return Ok(attempt);
        }
        let failed = attempt["error"]["message"].as_str();
        if let (true, Some(message)) = (attempt["running"].is_null(), failed) {
            bail!(
                "{message}\n(the hatch is saved; `tasklings rpc hatch.retry '{{\"id\":\"{id}\"}}'` tries again)"
            );
        }
        std::thread::sleep(POLL);
    }
}

/// The daemon's list of what pass 3 changed, one line each.
fn changes(list: &Value) -> Vec<String> {
    let text = |key: &str, c: &Value| c[key].as_str().unwrap_or("").to_owned();
    list.as_array()
        .into_iter()
        .flatten()
        .map(|c| match c["kind"].as_str().unwrap_or("") {
            "step_added" => format!("+ step: {}", text("text", c)),
            "step_removed" => format!("- step: {}", text("text", c)),
            "step_changed" => format!("~ step: {} (was: {})", text("to", c), text("from", c)),
            "publish_changed" => format!(
                "~ publishes: {}",
                if c["to"] == "branch" {
                    "straight onto the branch it started from"
                } else {
                    "as a draft pull request"
                }
            ),
            "rule_added" => format!("+ rule: {}", text("text", c)),
            "rule_removed" => format!("- rule: {}", text("text", c)),
            "checkpoint_added" => format!("+ checks in before: {}", c["before"]),
            "checkpoint_removed" => format!("- checks in before: {}", c["before"]),
            "input_added" => format!("+ input {{{}}} = {}", text("name", c), text("default", c)),
            "input_removed" => format!("- input {{{}}}", text("name", c)),
            "input_default_changed" => format!(
                "~ input {{{}}}: {} -> {}",
                text("name", c),
                text("from", c),
                text("to", c)
            ),
            "never_command_added" => format!("+ never run: {}", text("pattern", c)),
            "never_command_removed" => format!("- never run: {}", text("pattern", c)),
            "never_path_added" => format!("+ never edit: {}", text("pattern", c)),
            "never_path_removed" => format!("- never edit: {}", text("pattern", c)),
            "steps_reordered" => "~ the steps were put back in a different order".to_owned(),
            "checkpoint_show_changed" => format!(
                "~ before {}: shows the {} instead of the {}",
                c["before"],
                text("to", c),
                text("from", c)
            ),
            "done_when_changed" => format!("~ done when: {}", text("to", c)),
            other => format!("? {other}"),
        })
        .collect()
}

fn steps(t: &Taskling) -> String {
    let mut out = String::new();
    for (i, step) in t.steps.iter().enumerate() {
        let _ = writeln!(out, "  {}. {step}", i + 1);
    }
    out
}

/// The final recipe as the user approves it: when it starts, its steps, when
/// it checks in, when it's done, what it must never do, and what it assumed.
fn summary(t: &Taskling) -> String {
    let mut out = format!("Final recipe: {}\n\n", t.description);
    let _ = writeln!(out, "Starts: by hand");
    for input in &t.inputs {
        let _ = writeln!(out, "  {{{}}} defaults to {}", input.name, input.default);
    }
    let _ = writeln!(out, "\nSteps:\n{}", steps(t));
    if !t.checkpoints.is_empty() {
        let _ = writeln!(out, "Checks in before:");
        for c in &t.checkpoints {
            let _ = writeln!(out, "  {}", c.before.join(", "));
        }
    }
    if !t.rules.is_empty() {
        let _ = writeln!(out, "Rules:");
        for r in &t.rules {
            let _ = writeln!(out, "  - {}", r.text);
        }
    }
    let _ = writeln!(out, "Done when: {}", t.done_when);
    let never: Vec<&str> = t
        .never
        .commands
        .iter()
        .chain(&t.never.paths)
        .map(String::as_str)
        .collect();
    if !never.is_empty() {
        let _ = writeln!(out, "Never: {}", never.join(", "));
    }
    if !t.assumed.is_empty() {
        let _ = writeln!(out, "Assumed, not asked:");
        for a in &t.assumed {
            let _ = writeln!(out, "  - {a}");
        }
    }
    out
}
