//! Golden tests for reading traces. Each case is `tests/trace/<case>/` with a
//! `trace.jsonl`, the `show.txt` that `render` must produce for it, the
//! `transcript.txt` the distiller is shown, and the `session.json` the web
//! client gets. Run with `SNAPSHOTS=overwrite` to
//! accept new output, then review the diff.

use std::fs;
use std::path::Path;

use tasklings_core::trace::{read, render, to_json, transcript};

#[test]
fn golden_cases() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/trace");
    let overwrite = std::env::var("SNAPSHOTS").as_deref() == Ok("overwrite");
    let mut cases: Vec<_> = fs::read_dir(&dir)
        .expect("read tests/trace")
        .map(|e| e.expect("dir entry").path())
        .filter(|p| p.is_dir())
        .collect();
    cases.sort();
    assert!(!cases.is_empty());

    let mut failures = Vec::new();
    for case in cases {
        let input = fs::read_to_string(case.join("trace.jsonl")).expect("trace.jsonl");
        let session = read(&input);
        let outputs = [
            ("show.txt", render(&session)),
            ("transcript.txt", transcript(&session, 1, usize::MAX)),
            (
                "session.json",
                serde_json::to_string_pretty(&to_json(&session)).unwrap() + "\n",
            ),
        ];
        for (file, actual) in outputs {
            let expected_path = case.join(file);
            if overwrite {
                fs::write(&expected_path, &actual).expect("write golden file");
                continue;
            }
            let expected = fs::read_to_string(&expected_path).unwrap_or_default();
            if expected != actual {
                let name = case.file_name().unwrap().to_string_lossy().into_owned();
                failures.push(format!(
                    "case `{name}` {file}:\n--- expected\n{expected}--- actual\n{actual}"
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{}\nRun with SNAPSHOTS=overwrite to accept the new output.",
        failures.join("\n")
    );
}
