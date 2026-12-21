//! The distiller's passes, run with `claude -p`, and `tasklings distill`
//! (pass 1 alone).
//!
//! This is also the one place that decodes `claude -p --output-format json`
//! (pinned by `fixtures/claude-2.1.327/print-json/`).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tasklings_core::distill::{
    self, Answers, DRAFT_SCHEMA, Draft, Problem, QUESTIONS_SCHEMA, Questions,
};
use tasklings_core::spec::{Engine, Place, Publish};
use tasklings_core::trace;

use crate::{git, launch, store, traces};

const PASS1_PROMPT: &str = include_str!("../prompts/distill-pass1.md");
const PASS2_PROMPT: &str = include_str!("../prompts/distill-pass2.md");
const PASS3_PROMPT: &str = include_str!("../prompts/distill-pass3.md");
const TEACH_PROMPT: &str = include_str!("../prompts/teach.md");

/// Read-only tools, so the distiller can check file and script names in the
/// project but can't change anything.
const TOOLS: &str = "Read,Grep,Glob";

/// Shown when the user gives no description of what they want.
const NO_DESCRIPTION: &str =
    "(Nothing. Infer the job from the session, and note what you inferred in `assumed`.)";

/// Sessions come from Claude Code until Codex arrives in M2.
const ENGINE: Engine = Engine::Claude;

/// What the user picked to distill from.
pub struct Request {
    pub which: String,
    pub description: Option<String>,
    pub from: Option<usize>,
    pub to: Option<usize>,
}

/// What every pass works from: the user's choices and the numbered turns,
/// frozen when the source is made so later turns or late hook events can't
/// renumber the evidence between passes. Saved as an attempt's `hatch.json`.
#[derive(Serialize, Deserialize)]
pub struct Source {
    /// The recorded Claude session.
    pub session_id: String,
    pub description: String,
    pub from: usize,
    pub to: usize,
    /// The session's project directory, if it existed when the source was
    /// made. Without it the distiller gets no file tools, so it can't read
    /// some other directory.
    project: Option<PathBuf>,
    /// Where its runs work: a folder when the session's directory isn't in
    /// a git work tree. Absent in an attempt saved before there were
    /// folders, which was a repository.
    #[serde(default)]
    pub place: Place,
    /// Sites the selected turns went to in the user's Chrome: its runs get
    /// the browser on these (`browser::sites`). Absent in an attempt saved
    /// before runs could have it.
    #[serde(default)]
    pub browser_sites: Vec<String>,
    /// The selected turns used the browser at all, maybe without going to
    /// any site (a page that was already open).
    #[serde(default)]
    pub browser_used: bool,
    /// They clicked, typed or ran a script there (`browser::acted`).
    #[serde(default)]
    pub browser_acted: bool,
    /// The connector tools they read with, which its runs get
    /// (`connector::used`), and the ones that do more, which ask.
    #[serde(default)]
    pub connector_reads: Vec<String>,
    #[serde(default)]
    pub connector_acts: Vec<String>,
    /// The numbered turns every pass gets as ground truth.
    transcript: String,
    /// Where pass outputs go: an attempt's directory, or `drafts/<session>`
    /// for `tasklings distill`.
    #[serde(skip)]
    drafts: PathBuf,
    /// Told the process ID of each `claude` a pass starts, so it can be
    /// cancelled.
    #[serde(skip)]
    pub on_start: Option<Box<dyn Fn(u32) + Send>>,
}

/// An attempt's saved source.
const SOURCE_FILE: &str = "hatch.json";

impl Source {
    pub fn load(base: &Path, request: &Request) -> anyhow::Result<Source> {
        let path = traces::find(base, &request.which)?;
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let session = trace::read(&text);
        let total = session.turns.len();
        if total == 0 {
            bail!("{} has no turns to distill", path.display());
        }
        let from = request.from.unwrap_or(1);
        let to = request.to.unwrap_or(total);
        if from < 1 || from > to || to > total {
            bail!("turns {from} to {to} aren't in the session, which has turns 1 to {total}");
        }
        let id = session.id.clone().context("the trace has no session ID")?;
        let description = request
            .description
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(NO_DESCRIPTION)
            .to_owned();
        let project = session
            .cwd
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir());
        // A folder only when it worked in no repository at all: started in
        // `~/code` but working in `~/code/api` is code. A project directory
        // that's gone can't be checked: a repository, as before. Other
        // directories that are gone (a cleaned-up scratch folder) don't count.
        let mut place = if project.is_some() {
            Place::Folder
        } else {
            Place::Repo
        };
        for dir in trace::worked_in(&session) {
            let dir = Path::new(&dir);
            if dir.is_dir() && git::in_work_tree(dir)? {
                place = Place::Repo;
                break;
            }
        }
        let cwd = session.cwd.as_deref().unwrap_or("(unknown)");
        let missing = if project.is_some() {
            ""
        } else {
            " (no longer there, so you can't read its files)"
        };
        // A folder taskling's runs each get a new folder of their own, so
        // the session's folder isn't something to ask for.
        let place_note = match place {
            Place::Folder => {
                " (not in a git repository: each run of this taskling works in a new folder of \
                 its own, inside a folder the user picks, so don't make this directory an input)"
            }
            Place::Repo => "",
        };
        let transcript = format!(
            "Project directory: {cwd}{missing}{place_note}\nTurns {from} to {to} of {total}. Tool calls are \
             numbered `[turn.call]`, and tool output is cut short.\n\n{}",
            trace::transcript(&session, from, to).trim_end()
        );
        let selected = &session.turns[from - 1..to];
        let browser_sites = tasklings_core::browser::sites(selected);
        let browser_used = tasklings_core::browser::used(selected);
        let browser_acted = tasklings_core::browser::acted(selected);
        let (connector_reads, connector_acts) = tasklings_core::connector::used(selected);
        Ok(Source {
            drafts: store::draft_dir(base, &id),
            session_id: id,
            description,
            from,
            to,
            project,
            place,
            browser_sites,
            browser_used,
            browser_acted,
            connector_reads,
            connector_acts,
            transcript,
            on_start: None,
        })
    }

    /// Puts pass outputs in `dir` (an attempt) and saves the source there.
    pub fn save_in(&mut self, dir: &Path) -> anyhow::Result<()> {
        self.drafts = dir.to_path_buf();
        let json = serde_json::to_string_pretty(self).expect("source serializes") + "\n";
        let path = dir.join(SOURCE_FILE);
        store::write_atomic(&path, &json).with_context(|| format!("writing {}", path.display()))
    }

    /// The source saved in attempt directory `dir`.
    pub fn open(dir: &Path) -> anyhow::Result<Source> {
        let path = dir.join(SOURCE_FILE);
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let mut source: Source =
            serde_json::from_str(&text).with_context(|| format!("in {}", path.display()))?;
        source.drafts = dir.to_path_buf();
        Ok(source)
    }

    fn transcript(&self) -> String {
        self.transcript.clone()
    }

    /// The turns a draft may cite.
    pub fn turns(&self) -> std::ops::RangeInclusive<usize> {
        self.from..=self.to
    }
}

/// `tasklings distill`: pass 1 alone. Returns the draft as pretty JSON.
pub fn run(base: &Path, request: &Request) -> anyhow::Result<String> {
    let source = Source::load(base, request)?;
    let draft = pass1(&source)?;
    Ok(pretty(&draft))
}

/// Pass 1: the recipe the session shows.
pub fn pass1(source: &Source) -> anyhow::Result<Draft> {
    let prompt = fill(
        PASS1_PROMPT,
        &[
            ("description", &source.description),
            ("place", place(source.place)),
            ("session", &source.transcript()),
        ],
    );
    ask(source, 1, &prompt, DRAFT_SCHEMA, |draft: &mut Draft| {
        distill::drop_unused_inputs(draft);
        distill::check(draft, source.turns(), ENGINE)
    })
}

/// Pass 2: the interview questions for `draft`, capped.
pub fn pass2(source: &Source, draft: &Draft) -> anyhow::Result<Questions> {
    let prompt = fill(
        PASS2_PROMPT,
        &[
            ("description", &source.description),
            ("draft", pretty(draft).trim_end()),
            ("publishing", publishing(source.place, draft.publish)),
            ("session", &source.transcript()),
        ],
    );
    // Capped and sorted before it's checked and saved, so pass2.json holds
    // the questions exactly as the interview shows them.
    ask(
        source,
        2,
        &prompt,
        QUESTIONS_SCHEMA,
        |questions: &mut Questions| {
            *questions = distill::cap(questions.clone());
            distill::check_questions(questions, draft)
        },
    )
}

/// What pass 1 is told about where runs work, so it doesn't make an input
/// of what the run is always given (a folder run's folder became
/// `notes_folder`, asked for again).
fn place(place: Place) -> &'static str {
    match place {
        Place::Repo => {
            "Each run works in its own new branch and worktree of the repository the user picks when they run it. Don't make the repository an input; call it \"the repository\" in steps."
        }
        Place::Folder => {
            "Each run works in a folder the user picks when they run it, and can read everything in it; what it writes goes in a new folder of its own inside it. Don't make that folder an input; call it \"the folder\" in steps, and where the session wrote a new file, write it in the run's own folder, unless the user said where it goes (next to its source, say): then the step keeps that place. Where the session changed files already in the folder (moved, renamed or deleted them), the step does that to the folder itself: say so plainly, and never call the folder or its files part of the run's own folder."
        }
    }
}

/// What the interview is told about publishing. A repository run always
/// ends with its commits shown to the user and published once approved, so
/// a session that only committed locally still needs the answer (it used to
/// become a pull request without anyone choosing).
fn publishing(place: Place, publish: Option<Publish>) -> &'static str {
    match (place, publish) {
        (Place::Folder, _) => {
            "This recipe works in a folder, not a git repository, and publishes nothing. Don't ask where work goes."
        }
        (Place::Repo, Some(_)) => {
            "The session published its work, and the draft's `publish` says how. Don't ask about it unless the session left it unclear."
        }
        (Place::Repo, None) => {
            "The session never published its work. But a run of this recipe works in its own branch and always ends by showing the user its commits; once they approve, Tasklings publishes them. So ask a `gates` question: should approved work go into a draft pull request, or straight onto the branch the run started from? Say that the run itself never pushes. Don't recommend either."
        }
    }
}

/// Pass 3: the final recipe, with the user's answers applied.
pub fn pass3(
    source: &Source,
    draft: &Draft,
    questions: &Questions,
    answers: &Answers,
) -> anyhow::Result<Draft> {
    let not_asked = if questions.not_asked.is_empty() {
        "(Nothing.)".to_owned()
    } else {
        questions
            .not_asked
            .iter()
            .map(|n| format!("- {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let prompt = fill(
        PASS3_PROMPT,
        &[
            ("description", &source.description),
            ("draft", pretty(draft).trim_end()),
            ("answers", &distill::render_answers(questions, answers)),
            ("not_asked", &not_asked),
            ("place", place(source.place)),
            ("session", &source.transcript()),
        ],
    );
    ask(source, 3, &prompt, DRAFT_SCHEMA, |draft: &mut Draft| {
        distill::drop_unused_inputs(draft);
        distill::check(draft, source.turns(), ENGINE)
    })
}

/// Teach: the recipe with the user's corrections folded in, as a draft
/// (saved as `pass4.json`). `corrections` lists them, one per line.
pub fn teach(source: &Source, recipe: &Draft, corrections: &str) -> anyhow::Result<Draft> {
    let prompt = fill(
        TEACH_PROMPT,
        &[
            ("recipe", pretty(recipe).trim_end()),
            ("corrections", corrections),
            ("session", &source.transcript()),
        ],
    );
    ask(source, 4, &prompt, DRAFT_SCHEMA, |draft: &mut Draft| {
        distill::drop_unused_inputs(draft);
        distill::check(draft, source.turns(), ENGINE)
    })
}

/// Saves `value` as `drafts/<session>/<file>`.
pub fn save(source: &Source, file: &str, value: &impl Serialize) -> anyhow::Result<PathBuf> {
    let path = source.drafts.join(file);
    store::write_atomic(&path, &pretty(value))
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// Runs one pass: asks claude, parses the reply, lets `check` tidy it and
/// list its problems, and saves it as `pass<n>.json`, or as
/// `pass<n>.rejected.json` if it fails.
/// Times a pass is asked again, told what was wrong, when its output has
/// problems: a model sometimes cites a turn the session doesn't have.
const PASS_RETRIES: usize = 1;

fn ask<T: DeserializeOwned + Serialize>(
    source: &Source,
    pass: u8,
    prompt: &str,
    schema: &str,
    check: impl Fn(&mut T) -> Vec<Problem>,
) -> anyhow::Result<T> {
    let tools = if source.project.is_some() { TOOLS } else { "" };
    let args: Vec<String> = [
        "-p",
        "--output-format",
        "json",
        "--json-schema",
        schema,
        "--tools",
        tools,
        // Restricted drops the command-running tools and the user's settings;
        // safe mode also drops CLAUDE.md, memory, skills, plugins and hooks, so
        // the user's personal setup can't leak into a recipe.
        "--restricted",
        "--safe-mode",
        "--strict-mcp-config",
        "--permission-prompts",
        "none",
        "--no-session-persistence",
    ]
    .map(String::from)
    .to_vec();
    // Without the project, run where nothing else can be read by accident.
    let cwd = match &source.project {
        Some(project) => project.clone(),
        None => {
            store::create_private_dir(&source.drafts)
                .with_context(|| format!("creating {}", source.drafts.display()))?;
            source.drafts.clone()
        }
    };
    let mut prompt = prompt.to_owned();
    let mut tries = 0;
    loop {
        match ask_once(source, pass, &args, &prompt, &cwd, &check)? {
            Ok(value) => return Ok(value),
            Err((problems, _)) if tries < PASS_RETRIES => {
                tries += 1;
                eprintln!("tasklings: pass {pass} again: {}", problems.join("; "));
                prompt.push_str(&format!(
                    "\n\n## Your last answer had problems\n\n{}\n\nAnswer again in full, without them.\n",
                    problems.iter().map(|p| format!("- {p}")).collect::<Vec<_>>().join("\n")
                ));
            }
            Err((_, why)) => return Err(why),
        }
    }
}

/// What each try of an attempt's passes cost, a JSON line each: a rejected
/// one was paid for too.
const COSTS_FILE: &str = "costs.jsonl";

/// Notes what a try cost. The recipe matters more: failing to is only logged.
fn add_cost(source: &Source, pass: u8, usd: f64) {
    let path = source.drafts.join(COSTS_FILE);
    let written = fs::create_dir_all(&source.drafts).and_then(|()| {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?
            .write_all(format!("{}\n", json!({ "pass": pass, "usd": usd })).as_bytes())
    });
    if let Err(err) = written {
        eprintln!("tasklings: writing {}: {err}", path.display());
    }
}

/// What the attempt in `dir` has cost so far, in dollars at API prices, as
/// Claude Code counted it; `None` when it never said, or the file can't be
/// read whole.
pub fn cost(dir: &Path) -> Option<f64> {
    let text = fs::read_to_string(dir.join(COSTS_FILE)).ok()?;
    text.lines()
        .map(|line| serde_json::from_str::<Value>(line).ok()?["usd"].as_f64())
        .sum()
}

/// One try of a pass: its value, or what was wrong with it (each problem
/// once) and the error to give if it isn't tried again.
type Tried<T> = Result<T, (Vec<String>, anyhow::Error)>;

fn ask_once<T: DeserializeOwned + Serialize>(
    source: &Source,
    pass: u8,
    args: &[String],
    prompt: &str,
    cwd: &Path,
    check: &impl Fn(&mut T) -> Vec<Problem>,
) -> anyhow::Result<Tried<T>> {
    eprintln!(
        "tasklings: pass {pass} on turns {}-{} of {}…",
        source.from, source.to, source.session_id,
    );
    let reply = decode(&run_claude(args, prompt, cwd, source.on_start.as_deref())?)?;
    if let (Some(ms), Some(cost)) = (reply.duration_ms, reply.cost_usd) {
        eprintln!(
            "tasklings: pass {pass} took {:.1}s and cost ${cost:.4}",
            ms as f64 / 1000.0
        );
    }
    if let Some(cost) = reply.cost_usd {
        add_cost(source, pass, cost);
    }
    let rejected = |why: String| -> anyhow::Error {
        match save(source, &format!("pass{pass}.rejected.json"), &reply.output) {
            Ok(path) => anyhow::anyhow!("{why}\n(the output is in {})", path.display()),
            Err(err) => err.context(why),
        }
    };
    let mut value: T = match serde_json::from_value(reply.output.clone()) {
        Ok(value) => value,
        Err(err) => {
            let why = format!("it doesn't fit the schema: {err}");
            let error = rejected(format!(
                "pass {pass} returned output that doesn't fit: {err}"
            ));
            return Ok(Err((vec![why], error)));
        }
    };
    let mut problems: Vec<String> = Vec::new();
    for problem in check(&mut value) {
        let problem = problem.to_string();
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    }
    if !problems.is_empty() {
        let error = rejected(format!(
            "pass {pass} returned output with problems:\n{}",
            problems
                .iter()
                .map(|p| format!("  - {p}"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
        return Ok(Err((problems, error)));
    }
    save(source, &format!("pass{pass}.json"), &value)?;
    // A try before this one was rejected: its output no longer explains
    // anything.
    let rejected = source.drafts.join(format!("pass{pass}.rejected.json"));
    if let Err(err) = std::fs::remove_file(&rejected)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        return Err(anyhow::Error::new(err).context(format!("removing {}", rejected.display())));
    }
    Ok(Ok(value))
}

fn pretty(value: &impl Serialize) -> String {
    let mut json = serde_json::to_string_pretty(value).expect("value serializes");
    json.push('\n');
    json
}

/// Replaces each `{{key}}` in `template` in one pass, so a value that
/// contains `{{…}}` (a prompt in the transcript, say) is never expanded.
/// Panics on an unknown key: the templates are ours.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find("}}").expect("template slot is closed");
        let key = &after[..end];
        let value = values
            .iter()
            .find(|(k, _)| *k == key)
            .unwrap_or_else(|| panic!("template slot `{key}` has no value"));
        out.push_str(value.1);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// How long one distiller pass may take: a real one takes a few minutes.
const PASS_LIMIT: std::time::Duration = std::time::Duration::from_secs(20 * 60);
/// The most of a pass's reply kept: a recipe is a few kilobytes.
const PASS_OUTPUT_CAP: u64 = 16 * 1024 * 1024;

/// The most of `claude`'s stderr kept to say why it failed: its last lines.
const STDERR_KEPT: usize = 2000;

/// Runs `claude` with the prompt on stdin and returns its stdout. Its stderr
/// is copied to ours as it comes, and its end says why, if it fails.
/// `claude` runs in its own process group, so cancelling can stop it and
/// anything it started; `on_start` is told its process ID.
fn run_claude(
    args: &[String],
    prompt: &str,
    cwd: &Path,
    on_start: Option<&(dyn Fn(u32) + Send)>,
) -> anyhow::Result<String> {
    use std::os::unix::process::CommandExt;
    let bin = launch::claude_bin();
    let mut cmd = Command::new(&bin);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    cmd.current_dir(cwd);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {}", bin.to_string_lossy()))?;
    if let Some(on_start) = on_start {
        on_start(child.id());
    }
    let stderr = child.stderr.take().expect("stderr is piped");
    let complaints = std::thread::spawn(move || {
        use std::io::BufRead;
        let mut kept = String::new();
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            eprintln!("{line}");
            kept.push_str(&line);
            kept.push('\n');
            if kept.len() > 2 * STDERR_KEPT {
                let cut = kept.ceil_char_boundary(kept.len() - STDERR_KEPT);
                kept.drain(..cut);
            }
        }
        kept
    });
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let prompt = prompt.to_owned();
    // Written from a thread so a large prompt can't deadlock against stdout.
    let writer = std::thread::spawn(move || stdin.write_all(prompt.as_bytes()));
    // A pass that hangs is stopped (its whole group) at the deadline, so its
    // job always ends: the attempt or suggestion then says why.
    let pid = child.id();
    let (finished, wait) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if wait.recv_timeout(PASS_LIMIT) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            let _ = Command::new("/bin/kill")
                .args(["-KILL", "--", &format!("-{pid}")])
                .status();
            return true;
        }
        false
    });
    // At most the cap in memory; past it, the reply is refused whole.
    let mut out = Vec::new();
    let read = std::io::Read::take(
        child.stdout.take().expect("stdout is piped"),
        PASS_OUTPUT_CAP + 1,
    )
    .read_to_end(&mut out);
    // Over the cap, it may be blocked writing the rest: stop it now rather
    // than at the deadline.
    if out.len() as u64 > PASS_OUTPUT_CAP {
        let _ = Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .status();
    }
    let status = child.wait().context("waiting for claude");
    let _ = finished.send(());
    let complaints = complaints.join().expect("stderr reader doesn't panic");
    let timed_out = watchdog.join().expect("watchdog doesn't panic");
    let status = status?;
    read.context("reading claude's output")?;
    if timed_out {
        bail!(
            "claude took over {} minutes and was stopped",
            PASS_LIMIT.as_secs() / 60
        );
    }
    writer
        .join()
        .expect("prompt writer doesn't panic")
        .context("sending the prompt to claude")?;
    if out.len() as u64 > PASS_OUTPUT_CAP {
        bail!(
            "claude's reply was over {} MB",
            PASS_OUTPUT_CAP / (1024 * 1024)
        );
    }
    let stdout = String::from_utf8(out).context("claude printed invalid UTF-8")?;
    if !status.success() && stdout.trim().is_empty() {
        let said = complaints.trim();
        let said = &said[said.floor_char_boundary(said.len().saturating_sub(STDERR_KEPT))..];
        if said.is_empty() {
            bail!("claude exited with {status}");
        }
        bail!("claude exited with {status}: {said}");
    }
    Ok(stdout)
}

/// The parts of a `claude -p --output-format json` result we use.
#[derive(Debug, PartialEq)]
pub struct Reply {
    pub output: Value,
    pub cost_usd: Option<f64>,
    pub duration_ms: Option<u64>,
}

/// Decodes the single JSON object `claude -p --output-format json` prints.
pub fn decode(stdout: &str) -> anyhow::Result<Reply> {
    let value: Value = serde_json::from_str(stdout.trim()).with_context(|| {
        format!(
            "claude's output isn't JSON: {}",
            stdout.chars().take(200).collect::<String>()
        )
    })?;
    if value["type"] != "result" {
        bail!("claude's output isn't a result: type is {}", value["type"]);
    }
    if value["is_error"] != false || value["subtype"] != "success" {
        let detail = value["result"]
            .as_str()
            .or_else(|| value["errors"][0].as_str())
            .unwrap_or("no detail");
        bail!("claude failed ({}): {detail}", value["subtype"]);
    }
    let output = value
        .get("structured_output")
        .filter(|v| v.is_object())
        .cloned()
        .context("claude succeeded but returned no structured output")?;
    Ok(Reply {
        output,
        cost_usd: value["total_cost_usd"].as_f64(),
        duration_ms: value["duration_ms"].as_u64(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/claude-2.1.327/print-json")
            .join(name);
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    #[test]
    fn decodes_a_recorded_structured_result() {
        let reply = decode(&fixture("structured-ok.json")).unwrap();
        assert_eq!(reply.output, json!({"answer": "hello", "count": 3}));
        assert!(reply.cost_usd.is_some_and(|c| c > 0.0));
        assert_eq!(reply.duration_ms, Some(1171));
    }

    #[test]
    fn reports_failures() {
        let err = decode("not json").unwrap_err().to_string();
        assert!(err.contains("isn't JSON"), "{err}");

        let failed = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "result": "boom"});
        let err = decode(&failed.to_string()).unwrap_err().to_string();
        assert!(
            err.contains("boom") && err.contains("error_during_execution"),
            "{err}"
        );

        let empty = json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "hi"});
        let err = decode(&empty.to_string()).unwrap_err().to_string();
        assert!(err.contains("no structured output"), "{err}");
    }

    #[test]
    fn values_are_never_expanded_again() {
        let out = fill("A {{a}} B {{b}}.", &[("a", "{{b}}"), ("b", "two")]);
        assert_eq!(out, "A {{b}} B two.");
    }
}
