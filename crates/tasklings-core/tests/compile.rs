//! Golden tests for `spec::validate` and `compile::compile`.
//!
//! Each case is a directory under `tests/compile/<case>/`:
//! - `in/taskling.toml`: the spec.
//! - `out/`: what it should produce. Either `problems.txt` (validation
//!   failed) or the exported files under `claude-skills/` and
//!   `agents-skills/`, plus `dropped-tools.txt` when tools were removed,
//!   and what a run of it gets: `run/prompt.md` (its first message, with
//!   the first input given as `given`) and `run/allowed.txt`.
//!
//! Run with `SNAPSHOTS=overwrite` to rewrite every `out/` from the current
//! code, then review the diff.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tasklings_core::compile::{Root, compile, run_allowed, run_prompt};
use tasklings_core::spec::{Taskling, validate};

#[test]
fn golden_cases() {
    let cases_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/compile");
    let overwrite = std::env::var("SNAPSHOTS").as_deref() == Ok("overwrite");
    let mut failures = Vec::new();
    let mut ran = 0;

    let mut cases: Vec<PathBuf> = fs::read_dir(&cases_dir)
        .expect("read tests/compile")
        .map(|entry| entry.expect("dir entry").path())
        .filter(|path| path.is_dir())
        .collect();
    cases.sort();

    for case in cases {
        ran += 1;
        let actual = run_case(&case.join("in/taskling.toml"));
        let out_dir = case.join("out");
        if overwrite {
            let _ = fs::remove_dir_all(&out_dir);
            for (path, contents) in &actual {
                let file = out_dir.join(path);
                fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
                fs::write(file, contents).expect("write snapshot");
            }
            continue;
        }
        let expected = read_tree(&out_dir);
        if expected != actual {
            failures.push(describe_mismatch(&case, &expected, &actual));
        }
    }

    assert!(ran > 0, "no cases found in {}", cases_dir.display());
    assert!(
        failures.is_empty(),
        "{}\n\nRun with SNAPSHOTS=overwrite to accept the new output.",
        failures.join("\n\n")
    );
}

/// Relative output path → contents.
fn run_case(input: &Path) -> BTreeMap<String, String> {
    let text = fs::read_to_string(input).expect("read in/taskling.toml");
    let mut out = BTreeMap::new();
    let spec: Taskling = match toml::from_str(&text) {
        Ok(spec) => spec,
        Err(err) => {
            out.insert("parse-error.txt".to_owned(), format!("{err}"));
            return out;
        }
    };
    let problems = validate(&spec);
    if !problems.is_empty() {
        let text: String = problems.iter().map(|p| format!("{p}\n")).collect();
        out.insert("problems.txt".to_owned(), text);
        return out;
    }
    let given: Vec<(String, String)> = spec
        .inputs
        .first()
        .map(|i| (i.name.clone(), "given".to_owned()))
        .into_iter()
        .collect();
    out.insert("run/prompt.md".to_owned(), run_prompt(&spec, &given));
    let allowed: String = run_allowed(&spec)
        .iter()
        .map(|t| format!("{t}\n"))
        .collect();
    out.insert("run/allowed.txt".to_owned(), allowed);
    let compiled = compile(&spec);
    for file in compiled.files {
        let root = match file.root {
            Root::ClaudeSkills => "claude-skills",
            Root::AgentsSkills => "agents-skills",
        };
        out.insert(format!("{root}/{}", file.path), file.contents);
    }
    if !compiled.dropped_tools.is_empty() {
        let text: String = compiled
            .dropped_tools
            .iter()
            .map(|t| format!("{t}\n"))
            .collect();
        out.insert("dropped-tools.txt".to_owned(), text);
    }
    out
}

fn read_tree(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path
                    .strip_prefix(dir)
                    .expect("inside out dir")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read_to_string(&path).expect("read snapshot"));
            }
        }
    }
    out
}

fn describe_mismatch(
    case: &Path,
    expected: &BTreeMap<String, String>,
    actual: &BTreeMap<String, String>,
) -> String {
    let name = case.file_name().expect("case name").to_string_lossy();
    let mut lines = vec![format!("case `{name}` differs:")];
    let paths: std::collections::BTreeSet<&String> = expected.keys().chain(actual.keys()).collect();
    for path in paths {
        match (expected.get(path), actual.get(path)) {
            (Some(_), None) => lines.push(format!("  missing  {path}")),
            (None, Some(_)) => lines.push(format!("  extra    {path}")),
            (Some(e), Some(a)) if e != a => {
                lines.push(format!(
                    "  changed  {path}\n--- expected\n{e}\n--- actual\n{a}"
                ));
            }
            _ => {}
        }
    }
    lines.join("\n")
}
