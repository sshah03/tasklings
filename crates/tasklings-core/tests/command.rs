//! The tokenizer against real shells, and against arbitrary input.

use std::process::Command;

use tasklings_core::command::{Word, parse};

/// Commands whose words have no expansions: bash and zsh must split each into
/// exactly the words `parse` finds. A line here is a claim that the subset
/// is the same in both shells.
const CORPUS: &[&str] = &[
    "git commit -m \"fix: the flaky test\"",
    "echo 'it'\\''s'",
    "echo a\\ b c",
    "echo \"a\\\"b\" 'c\"d'",
    "echo \"back\\\\slash\" \"keep \\n\" \"dollar \\$\"",
    "echo 'x'\"y\"z",
    "echo a\"b c\"d",
    "echo \"\" ''",
    "echo -- -x --y=z",
    "echo \"$\" a$ $",
    "echo a#b",
    "echo 'single $HOME `date`'",
    "echo \"line one\nline two\"",
    "echo one\\\ntwo",
    "echo é 日本",
    "echo a=b c==d",
    "echo ] [",
];

fn shell_words(shell: &str, line: &str) -> Vec<String> {
    let args: &[&str] = if shell == "zsh" {
        &["-f", "-c"]
    } else {
        &["-c"]
    };
    let script = format!("printf '%s\\0' {line}");
    let out = Command::new(shell)
        .args(args)
        .arg(&script)
        .output()
        .expect("run the shell");
    assert!(
        out.status.success(),
        "{shell} failed on {line:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .split_terminator('\0')
        .map(str::to_owned)
        .collect()
}

#[test]
fn words_match_bash_and_zsh() {
    for line in CORPUS {
        let parsed = parse(line);
        assert_eq!(parsed.opaque, None, "{line:?}");
        assert_eq!(parsed.commands.len(), 1, "{line:?}");
        let ours: Vec<String> = parsed.commands[0]
            .words
            .iter()
            .map(|w| match w {
                Word::Lit(s) => s.clone(),
                Word::Unknown(raw) => panic!("{line:?}: {raw} should be literal"),
            })
            .collect();
        for shell in ["bash", "zsh"] {
            assert_eq!(
                ours,
                shell_words(shell, line),
                "{shell} splits {line:?} differently"
            );
        }
    }
}

/// Words whose value depends on the environment or the files present are
/// never taken literally.
#[test]
fn expansions_are_unknown() {
    for word in [
        "$HOME", "\"$X\"", "${A:-b}", "$(date)", "~/x", "*.rs", "file?", "a[12]", "{a,b}",
        "$((1+2))", "$'\\t'",
    ] {
        let parsed = parse(&format!("cmd {word}"));
        assert_eq!(parsed.opaque, None, "{word}");
        assert!(
            // The last command: one in `$( )` is listed before it.
            matches!(
                parsed.commands.last().unwrap().words.get(1),
                Some(Word::Unknown(_))
            ),
            "{word} was taken literally: {:?}",
            parsed.commands
        );
    }
}

/// No input panics or loops: a fixed-seed generator over shell's
/// metacharacters, so a failure reproduces.
#[test]
fn arbitrary_input_never_panics() {
    const ALPHABET: &[&str] = &[
        "a", " ", "'", "\"", "\\", "$", "(", ")", "{", "}", "[", "]", "<", ">", "&", "|", ";",
        "\n", "`", "#", "*", "=", "~", "-", "<<", "EOF", "$(", "<(", "git", "push", "bash", "-c",
        "eval", "find", "-exec", "\t", "!",
    ];
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..20_000 {
        let len = (next() % 24) as usize;
        let text: String = (0..len)
            .map(|_| ALPHABET[(next() % ALPHABET.len() as u64) as usize])
            .collect();
        let parsed = parse(&text);
        // Whatever it found is well formed.
        for command in &parsed.commands {
            assert!(
                command.words.len() + command.writes.len() <= text.len() + 1,
                "{text:?}"
            );
        }
    }
}

/// Every command bash and zsh actually run, `parse` must find: each line
/// calls `m <marker>`, the shells record which markers ran, and those must
/// all be among the `m` commands `parse` reports. (It may find more: it
/// doesn't evaluate conditions.)
#[test]
fn every_command_the_shells_run_is_found() {
    const RUNS: &[&str] = &[
        "m a; m b",
        "m a && m b || m c",
        "false || m a",
        "m a | m b",
        "(m a; m b)",
        "{ m a; m b; }",
        "echo $(m a) \"$(m b)\"",
        "x=$(m a); m b",
        "if m a; then m b; else m c; fi",
        "for i in 1 2; do m a; done",
        "while false; do m z; done; m a",
        "eval 'm a; m b'",
        "eval m a",
        "m a # m b",
        "cat <<'EOF'\n$(m x)\nEOF\nm a",
        "cat <<EOF\nplain text\nEOF\nm a",
        "cat <<-'EOF'\n\t$(m x)\n\tEOF\nm a",
        "[ -z \"$(m a)\" ] && m b",
        "diff <(m a) <(m b) >/dev/null; true",
        "m a 2>/dev/null >&2",
        "m 'a b'; m \"c\"\\ d",
        "m a\nm b",
        "! m a; true",
        "m a &\nwait",
        // Functions agents define to save typing: their bodies are found
        // (called or not).
        "f() { m a; }; f; m b",
        "f () {\n  m a\n  m b\n}\nf",
        "f() ( m a )\nf",
        "function f { m a; }; f",
        "function f() { m a; m b; }\nf",
    ];
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("shell-markers");
    std::fs::create_dir_all(&dir).unwrap();
    for line in RUNS {
        let parsed = parse(line);
        assert_eq!(parsed.opaque, None, "{line:?}");
        let found: Vec<String> = parsed
            .commands
            .iter()
            .filter(|c| c.words.first() == Some(&Word::Lit("m".into())))
            .filter_map(|c| match c.words.get(1) {
                Some(Word::Lit(marker)) => Some(marker.clone()),
                _ => None,
            })
            .collect();
        for shell in ["bash", "zsh"] {
            let out = dir.join(format!("{shell}.txt"));
            let _ = std::fs::remove_file(&out);
            let script = format!("m() {{ printf '%s\\n' \"$1\" >> \"$OUT\"; }}\n{line}");
            let args: &[&str] = if shell == "zsh" {
                &["-f", "-c"]
            } else {
                &["-c"]
            };
            let status = Command::new(shell)
                .args(args)
                .arg(&script)
                .env("OUT", &out)
                .output()
                .unwrap();
            assert!(
                status.status.success(),
                "{shell} failed on {line:?}: {}",
                String::from_utf8_lossy(&status.stderr)
            );
            let ran = std::fs::read_to_string(&out).unwrap_or_default();
            for marker in ran.lines() {
                assert!(
                    found.iter().any(|f| f == marker),
                    "{shell} ran `m {marker}` in {line:?}, but parse found only {found:?}"
                );
            }
        }
    }
}

/// zsh-only forms (bash rejects them, so the test above can't hold them):
/// for each, zsh runs some markers, and `parse` must either find them all
/// or say the line is outside the subset. Reviews of `f() { … }` support
/// found each of these slipping through first.
#[test]
fn zsh_only_forms_are_found_or_left_opaque() {
    const ZSH: &[&str] = &[
        "f(){m a;}; f",
        "f() {m a}; f",
        "f() { m a}; f",
        "{m a}",
        "f() {\n  m a}\nf",
        "function f g { m a; }; g",
        "function f() { m a }; f",
        "f() m a; f",
        "() { m a; }",
    ];
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("zsh-markers");
    std::fs::create_dir_all(&dir).unwrap();
    for line in ZSH {
        let out = dir.join("zsh.txt");
        let _ = std::fs::remove_file(&out);
        let script = format!("m() {{ printf '%s\\n' \"$1\" >> \"$OUT\"; }}\n{line}");
        let status = Command::new("zsh")
            .args(["-f", "-c", &script])
            .env("OUT", &out)
            .output()
            .unwrap();
        assert!(status.status.success(), "zsh failed on {line:?}");
        let ran = std::fs::read_to_string(&out).unwrap_or_default();
        assert!(!ran.is_empty(), "zsh ran nothing for {line:?}");
        let parsed = parse(line);
        if parsed.opaque.is_some() {
            continue;
        }
        let found: Vec<String> = parsed
            .commands
            .iter()
            .filter(|c| c.words.first() == Some(&Word::Lit("m".into())))
            .filter_map(|c| match c.words.get(1) {
                Some(Word::Lit(marker)) => Some(marker.clone()),
                _ => None,
            })
            .collect();
        for marker in ran.lines() {
            assert!(
                found.iter().any(|f| f == marker),
                "zsh ran `m {marker}` in {line:?}, but parse found only {found:?} and didn't call it opaque"
            );
        }
    }
}
