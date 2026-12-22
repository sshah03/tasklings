//! Tasklings shared through a repository: `<repo>/.tasklings/<name>.toml`,
//! a recipe a teammate gets when they pull. Tasklings writes the file and
//! never commits it.
//!
//! A shared recipe is someone else's instructions, with what they
//! pre-approve, so it's read as untrusted (a small regular file, no links,
//! no hidden characters) and installed only as the exact text the user was
//! shown. Schedules stay with whoever made them.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tasklings_core::compile;
use tasklings_core::spec::{self, Look, Taskling};

use super::protocol::ErrorKind;
use super::state::State;
use super::{runs, tasklings};
use crate::{git, store};

/// The folder in a repository that holds its shared recipes.
const DIR: &str = ".tasklings";
/// The largest file read: recipes are a few kilobytes.
const FILE_MAX: u64 = 128 * 1024;
/// The most recipes listed from one repository.
const PER_REPO: usize = 50;
const HEADER: &str = "# A taskling, shared through this repository. Tasklings (https://tasklings.ai)\n\
                      # offers it on Home to anyone who works here.\n\n";

fn failed(err: impl std::fmt::Display) -> ErrorKind {
    ErrorKind::Failed(err.to_string())
}

fn invalid(why: impl Into<String>) -> ErrorKind {
    ErrorKind::InvalidParams(why.into())
}

/// `tasklings/<name>/shared.json`: which repositories this taskling is
/// shared through, and the recipe last written to or taken from each, so a
/// teammate's change is told apart from the user's own.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Links {
    /// It came from a repository, rather than being hatched here.
    added: bool,
    /// Repository path to that recipe's `spec::digest`.
    repos: BTreeMap<String, String>,
}

fn links(state: &State, name: &str) -> Result<Links, ErrorKind> {
    let path = store::taskling_shared_path(&state.base, name);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|e| failed(format!("reading {}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Links::default()),
        Err(e) => Err(failed(format!("reading {}: {e}", path.display()))),
    }
}

fn link(
    state: &State,
    name: &str,
    repo: &Path,
    recipe: &Taskling,
    added: bool,
) -> Result<(), ErrorKind> {
    let mut links = links(state, name)?;
    links.added |= added;
    links
        .repos
        .insert(repo.display().to_string(), spec::digest(recipe));
    let text = serde_json::to_string_pretty(&links).expect("links serialize");
    store::write_atomic(&store::taskling_shared_path(&state.base, name), &text).map_err(failed)
}

/// The repository this taskling was added from, for its page.
pub fn added_from(state: &State, name: &str) -> Value {
    match links(state, name) {
        Ok(links) if links.added => {
            // One it's still in, if it was moved or cloned again.
            let there = |repo: &&String| file_of(Path::new(repo), name).exists();
            let mut repos = links.repos.keys();
            json!(repos.clone().find(there).or_else(|| repos.next()))
        }
        _ => Value::Null,
    }
}

/// The repository `dir` is in: the nearest folder up from it with a `.git`.
fn root_of(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

/// The repository a request names, by any folder in it.
fn repo(state: &State, given: &str) -> Result<PathBuf, ErrorKind> {
    let path = match given.strip_prefix("~/") {
        Some(rest) => state.home.join(rest),
        None => PathBuf::from(given),
    };
    if !path.is_absolute() {
        return Err(invalid("give the repository's full path"));
    }
    let path = fs::canonicalize(&path)
        .map_err(|e| invalid(format!("can't open {}: {e}", path.display())))?;
    let root = root_of(&path)
        .ok_or_else(|| invalid(format!("{} isn't in a git repository", path.display())))?;
    if ours(state, &root) {
        return Err(invalid(format!(
            "{} holds Tasklings' own files; pick another repository",
            root.display()
        )));
    }
    Ok(root)
}

/// Whether sharing there would touch Tasklings' own home (a home folder
/// kept in git has it at the same path), or a run's worktree.
fn ours(state: &State, root: &Path) -> bool {
    let base = fs::canonicalize(&state.base).unwrap_or_else(|_| state.base.clone());
    let trees = store::worktrees_dir(&base);
    root.join(DIR) == base || root.starts_with(&trees)
}

fn file_of(repo: &Path, name: &str) -> PathBuf {
    repo.join(DIR).join(format!("{name}.toml"))
}

/// Whether `DIR` is a real folder there: a link could point anywhere.
fn has_dir(repo: &Path) -> bool {
    fs::symlink_metadata(repo.join(DIR)).is_ok_and(|m| m.is_dir())
}

/// A shared file: its text, the recipe in it (`Taskling::shared`), and the
/// look it suggests.
struct Shared {
    text: String,
    recipe: Taskling,
    look: Option<Look>,
}

fn read(repo: &Path, name: &str) -> Result<Shared, ErrorKind> {
    tasklings::checked_name(name)?;
    let path = file_of(repo, name);
    let wrong = |why: String| invalid(format!("{}: {why}", path.display()));
    if !has_dir(repo) {
        return Err(wrong("it isn't there".into()));
    }
    // Looked at without following a link, and still that file once open.
    let named = fs::symlink_metadata(&path).map_err(|e| wrong(e.to_string()))?;
    if !named.is_file() {
        return Err(wrong("it isn't a recipe file".into()));
    }
    let file = File::open(&path).map_err(|e| wrong(e.to_string()))?;
    let meta = file.metadata().map_err(|e| wrong(e.to_string()))?;
    if (meta.dev(), meta.ino()) != (named.dev(), named.ino()) || meta.len() > FILE_MAX {
        return Err(wrong("it isn't a recipe file".into()));
    }
    let mut text = String::new();
    file.take(FILE_MAX)
        .read_to_string(&mut text)
        .map_err(|e| wrong(e.to_string()))?;
    // A checkout may have Windows line endings (`core.autocrlf`).
    let text = text.replace("\r\n", "\n");
    let written = parse(&text).map_err(&wrong)?;
    let recipe = written.shared();
    if recipe.name != name {
        return Err(wrong(format!("it names itself {}", recipe.name)));
    }
    Ok(Shared {
        text,
        recipe,
        look: written.look,
    })
}

fn parse(text: &str) -> Result<Taskling, String> {
    if let Some(c) = spec::hidden_char(text) {
        return Err(format!(
            "it has a character that doesn't show (U+{:04X}), so what you read may not be all it says",
            u32::from(c)
        ));
    }
    let recipe: Taskling = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    let problems: Vec<String> = spec::validate(&recipe)
        .iter()
        .map(ToString::to_string)
        .collect();
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    Ok(recipe)
}

/// How a shared recipe stands against the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Standing {
    /// Not in the library: it can be added.
    New,
    /// The library has the same recipe.
    Same,
    /// It changed in the repository since: the library's can be updated.
    Update,
    /// Only the library's copy changed since.
    Ahead,
    /// The library has another taskling, or a skill, by that name.
    Taken,
}

fn standing(state: &State, repo: &Path, theirs: &Taskling) -> Result<Standing, ErrorKind> {
    let name = &theirs.name;
    if !store::taskling_path(&state.base, name).exists() {
        return Ok(if tasklings::skill_exists(state, name) {
            Standing::Taken
        } else {
            Standing::New
        });
    }
    let mine = tasklings::load(state, name)?.shared();
    if mine == *theirs {
        return Ok(Standing::Same);
    }
    Ok(
        match links(state, name)?.repos.get(&repo.display().to_string()) {
            // Where it works and which agent runs it are fixed when it's made.
            _ if mine.place != theirs.place || mine.engine != theirs.engine => Standing::Taken,
            None => Standing::Taken,
            Some(last) if *last == spec::digest(theirs) => Standing::Ahead,
            Some(_) => Standing::Update,
        },
    )
}

/// Links a repository that has the library's recipe, if it isn't already: a
/// repository that was moved or cloned again keeps sending updates.
fn keep_up(state: &State, repo: &Path, recipe: &Taskling) -> Result<(), ErrorKind> {
    let known = links(state, &recipe.name)?;
    if known.repos.get(&repo.display().to_string()) == Some(&spec::digest(recipe)) {
        return Ok(());
    }
    link(state, &recipe.name, repo, recipe, false)
}

/// The recipes shared by the repositories the user has worked in here.
/// Two checkouts with the same recipe list it once.
pub fn list(state: &mut State) -> Result<Value, ErrorKind> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for dir in super::sessions::folders(state) {
        if let Some(root) = root_of(&dir)
            && !roots.contains(&root)
            && !ours(state, &root)
        {
            roots.push(root);
        }
    }
    let mut seen: Vec<Taskling> = Vec::new();
    let mut rows = Vec::new();
    for root in roots {
        if !has_dir(&root) {
            continue;
        }
        let entries = match fs::read_dir(root.join(DIR)) {
            Ok(entries) => entries,
            Err(e) => {
                rows.push(json!({ "repo": root, "name": DIR, "problem": e.to_string() }));
                continue;
            }
        };
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".toml")?.to_owned()))
            .filter(|n| spec::name_problems(n).is_empty())
            .collect();
        names.sort();
        for name in names.into_iter().take(PER_REPO) {
            let row = read(&root, &name).and_then(|s| {
                let standing = standing(state, &root, &s.recipe)?;
                if standing == Standing::Same {
                    keep_up(state, &root, &s.recipe)?;
                }
                Ok((s, standing))
            });
            rows.push(match row {
                Ok((s, _)) if seen.contains(&s.recipe) => continue,
                Ok((Shared { recipe, look, .. }, standing)) => {
                    let row = json!({
                        "repo": root,
                        "name": name,
                        "description": recipe.description,
                        "look": look,
                        "standing": standing,
                    });
                    seen.push(recipe);
                    row
                }
                Err(e) => {
                    // The row says which file already.
                    let why = e.to_string();
                    let file = format!("{}: ", file_of(&root, &name).display());
                    let why = why.strip_prefix(&file).unwrap_or(&why);
                    json!({ "repo": root, "name": name, "problem": why })
                }
            });
        }
    }
    Ok(json!({ "shared": rows }))
}

/// One shared recipe in full, to look over before adding it. `text` goes
/// back with `add`, which installs exactly that.
pub fn get(state: &State, given: &str, name: &str) -> Result<Value, ErrorKind> {
    let repo = repo(state, given)?;
    let Shared { text, recipe, look } = read(&repo, name)?;
    let standing = standing(state, &repo, &recipe)?;
    let (current, changes) = if standing == Standing::Update {
        let mine = tasklings::load(state, name)?;
        let changes = spec::changed_sections(&mine.shared(), &recipe);
        // The user's own edits since, which an update replaces.
        let edited = links(state, name)?.repos.get(&repo.display().to_string())
            != Some(&spec::digest(&mine.shared()));
        (json!({ "taskling": mine, "edited": edited }), changes)
    } else {
        (Value::Null, Vec::new())
    };
    Ok(json!({
        "repo": repo,
        "text": text,
        "allowed": compile::run_allowed(&recipe),
        "mode": runs::mode_shown(state),
        "gh_writes": spec::gh_writes(&recipe),
        "taskling": Taskling { look, ..recipe },
        "standing": standing,
        "current": current,
        "changes": changes,
    }))
}

/// Installs a shared recipe the user has looked over, or updates the
/// library's copy to it (the version it replaces stays in the history).
pub fn add(state: &mut State, given: &str, name: &str, seen: &str) -> Result<Value, ErrorKind> {
    let repo = repo(state, given)?;
    let Shared { text, recipe, look } = read(&repo, name)?;
    if text != seen {
        return Err(invalid(format!(
            "{name} changed in the repository since you opened it; look at it again"
        )));
    }
    let result = match standing(state, &repo, &recipe)? {
        Standing::New => {
            // First, so the page can say where it came from from the start.
            link(state, name, &repo, &recipe, true)?;
            let mut result = tasklings::install(
                state,
                &Taskling {
                    look,
                    ..recipe.clone()
                },
            )?;
            result["version"] = json!(recipe.version);
            return Ok(result);
        }
        Standing::Update => {
            let mut next = recipe.clone();
            next.version = tasklings::load(state, name)?.version;
            tasklings::save(
                state,
                name,
                serde_json::to_value(&next).expect("a spec serializes"),
            )?
        }
        Standing::Same | Standing::Ahead => {
            return Err(invalid(format!("you already have this version of {name}")));
        }
        Standing::Taken => {
            return Err(invalid(format!(
                "you already have another taskling or skill called {name}"
            )));
        }
    };
    link(state, name, &repo, &recipe, false)?;
    Ok(result)
}

/// What sharing `name` would write, before anything is written.
pub fn preview(state: &State, name: &str, given: &str) -> Result<Value, ErrorKind> {
    let repo = repo(state, given)?;
    let (_, text) = to_share(state, name)?;
    let there = match read(&repo, name) {
        Ok(shared) => Some(shared.text),
        Err(_) if fs::symlink_metadata(file_of(&repo, name)).is_err() => None,
        Err(e) => return Err(e),
    };
    let home = state.home.display().to_string();
    Ok(json!({
        "repo": repo,
        "path": file_of(&repo, name),
        "same": there.as_deref() == Some(&text),
        "replaces": there.filter(|t| *t != text),
        // Lines that would tell others about this Mac.
        "ignored": git::ignores(&repo, &file_of(&repo, name)).map_err(failed)?,
        "personal": text.lines().filter(|l| l.contains(&home)).collect::<Vec<_>>(),
        "text": text,
    }))
}

/// Writes the previewed `text` into the repository. `replaces` is the file
/// the user saw there: one that changed since isn't overwritten.
pub fn write(
    state: &mut State,
    name: &str,
    given: &str,
    seen: &str,
    replaces: Option<&str>,
) -> Result<Value, ErrorKind> {
    let now = preview(state, name, given)?;
    if now["text"] != seen || now["replaces"].as_str() != replaces {
        return Err(invalid(format!(
            "{name} changed since you opened this; look at it again"
        )));
    }
    let repo = repo(state, given)?;
    let (recipe, text) = to_share(state, name)?;
    let dir = repo.join(DIR);
    match fs::create_dir(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(failed(format!("creating {}: {e}", dir.display())));
        }
        _ => {}
    }
    if !has_dir(&repo) {
        return Err(invalid(format!("{} isn't a folder", dir.display())));
    }
    let path = file_of(&repo, name);
    store::write_atomic(&path, &text)
        // Like the repository's other files, not private to the user.
        .and_then(|()| fs::set_permissions(&path, fs::Permissions::from_mode(0o644)))
        .map_err(|e| failed(format!("writing {}: {e}", path.display())))?;
    link(state, name, &repo, &recipe, false)?;
    Ok(json!({ "path": path }))
}

/// The recipe as others get it, and its file.
fn to_share(state: &State, name: &str) -> Result<(Taskling, String), ErrorKind> {
    let mine = tasklings::load(state, name)?;
    let mut recipe = mine.shared();
    let bare = recipe.clone();
    recipe.look = mine.look;
    let text = format!(
        "{HEADER}{}",
        toml::to_string_pretty(&recipe).map_err(failed)?
    );
    if let Some(c) = spec::hidden_char(&text) {
        return Err(invalid(format!(
            "{name} has a character that doesn't show (U+{:04X}); edit it out before sharing",
            u32::from(c)
        )));
    }
    Ok((bare, text))
}
