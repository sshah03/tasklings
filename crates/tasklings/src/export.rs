//! `tasklings compile`: read a `taskling.toml`, check it, and write the
//! skill files each engine reads.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use tasklings_core::compile::{Compiled, MARKER, compile};
use tasklings_core::spec::{Taskling, validate};

use crate::store;

/// Parses and validates a spec file. Every problem is reported at once.
pub fn load(path: &Path) -> anyhow::Result<Taskling> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let spec: Taskling = toml::from_str(&text).with_context(|| format!("in {}", path.display()))?;
    let problems = validate(&spec);
    if !problems.is_empty() {
        let list: Vec<String> = problems.iter().map(|p| format!("  - {p}")).collect();
        bail!("{} has problems:\n{}", path.display(), list.join("\n"));
    }
    Ok(spec)
}

/// Writes `compiled` under `home`, returning the paths written.
///
/// Refuses to touch a skill folder that exists without Tasklings' marker
/// file, so a skill the user wrote by hand is never overwritten. Markers are
/// written first, so a crash part-way leaves folders `compile` can still fix.
pub fn write(compiled: &Compiled, home: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let skill_dirs: BTreeSet<PathBuf> = compiled
        .files
        .iter()
        .map(|file| {
            let folder = file
                .path
                .split_once('/')
                .map_or(file.path.as_str(), |(f, _)| f);
            store::export_root(home, file.root).join(folder)
        })
        .collect();
    for dir in &skill_dirs {
        if dir.exists() && !dir.join(MARKER).exists() {
            bail!(
                "refusing to overwrite {}: it wasn't created by Tasklings",
                dir.display()
            );
        }
    }

    let (markers, rest): (Vec<_>, Vec<_>) = compiled
        .files
        .iter()
        .partition(|file| file.path.ends_with(&format!("/{MARKER}")));
    let mut written = Vec::new();
    for file in markers.into_iter().chain(rest) {
        let path = store::export_root(home, file.root).join(&file.path);
        store::write_atomic(&path, &file.contents)
            .with_context(|| format!("writing {}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

/// The whole `compile` command: load, compile, write, describe.
pub fn run(spec_path: &Path, home: &Path) -> anyhow::Result<String> {
    let spec = load(spec_path)?;
    let compiled = compile(&spec);
    let written = write(&compiled, home)?;

    let mut report = format!("Compiled {} (version {}):\n", spec.name, spec.version);
    for path in written {
        report.push_str(&format!("  {}\n", path.display()));
    }
    if !compiled.dropped_tools.is_empty() {
        report.push_str(
            "Not pre-approved, because a checkpoint or `never` covers them (they'll prompt instead):\n",
        );
        for tool in &compiled.dropped_tools {
            report.push_str(&format!("  {tool}\n"));
        }
    }
    Ok(report)
}
