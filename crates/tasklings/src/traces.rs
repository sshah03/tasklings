//! `tasklings trace ls` and `tasklings trace show`: look at recorded sessions.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, bail};
use tasklings_core::trace::{self, utc_minute};

use crate::store;

/// One line per recorded session, newest first.
pub fn list(base: &Path) -> anyhow::Result<String> {
    let dir = store::traces_dir(base);
    let mut files: Vec<(SystemTime, PathBuf)> = match fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "jsonl"))
            .filter_map(|p| Some((fs::metadata(&p).ok()?.modified().ok()?, p)))
            .collect(),
        Err(_) => Vec::new(),
    };
    if files.is_empty() {
        return Ok(format!(
            "No traces yet in {}. Start one with `tasklings claude`.\n",
            dir.display()
        ));
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));

    let mut out = String::new();
    for (_, path) in files {
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let session = trace::read(&text);
        let id = path.file_stem().unwrap_or_default().to_string_lossy();
        let started = session
            .started_ms
            .map(utc_minute)
            .unwrap_or_else(|| "(no events)".to_owned());
        let prompt = trace::title(&session).unwrap_or_default();
        let turns = match session.turns.len() {
            1 => "  1 turn ".to_owned(),
            n => format!("{n:>3} turns"),
        };
        out.push_str(&format!("{started}  {id}  {turns}  {prompt}\n"));
    }
    Ok(out)
}

/// The trace file for a session ID or a path to a trace file.
pub fn find(base: &Path, which: &str) -> anyhow::Result<PathBuf> {
    let as_path = Path::new(which);
    let path = if as_path.is_file() {
        as_path.to_path_buf()
    } else {
        store::trace_path(base, which)
    };
    if !path.is_file() {
        bail!("no trace for `{which}`; see `tasklings trace ls`");
    }
    Ok(path)
}

/// The rendered session for a session ID or a path to a trace file.
pub fn show(base: &Path, which: &str) -> anyhow::Result<String> {
    let path = find(base, which)?;
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(trace::render(&trace::read(&text)))
}
