//! The terminal interview in `tasklings hatch`: pass 2's questions, the
//! optional "never" field, and the name. It reads lines from `input` and
//! writes to `out`, so tests drive it with bytes.

use std::io::{BufRead, Write};

use anyhow::bail;
use tasklings_core::distill::{Answer, Answers, Questions};
use tasklings_core::spec;

/// Asks every question in order, then the "never" field.
pub fn ask(
    questions: &Questions,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> anyhow::Result<Answers> {
    let total = questions.questions.len();
    let mut answers = Vec::new();
    for (i, q) in questions.questions.iter().enumerate() {
        writeln!(out, "\nQuestion {} of {total} · {}", i + 1, q.topic.label())?;
        writeln!(out, "{}", q.text)?;
        for (n, choice) in q.options.iter().enumerate() {
            let mark = if q.recommended == Some(n + 1) {
                " (recommended)"
            } else {
                ""
            };
            writeln!(out, "  {}) {}{mark}", n + 1, choice.label)?;
            writeln!(out, "     {}", choice.detail)?;
        }
        writeln!(out, "  Or type your own answer.")?;
        let answer = loop {
            let line = read_line(input, out, "> ")?;
            match (line.parse::<usize>(), q.recommended) {
                (Ok(n), _) if (1..=q.options.len()).contains(&n) => break Answer::Option(n),
                (Ok(_), _) => writeln!(out, "Pick 1 to {}.", q.options.len())?,
                (Err(_), Some(n)) if line.is_empty() => break Answer::Option(n),
                (Err(_), None) if line.is_empty() => writeln!(
                    out,
                    "This one needs an answer: pick a number or type your own."
                )?,
                (Err(_), _) => break Answer::Other(line),
            }
        };
        answers.push(answer);
    }
    writeln!(
        out,
        "\nAnything it must never do? Say it in your own words, or press Enter to skip."
    )?;
    let never = read_line(input, out, "> ")?;
    Ok(Answers {
        answers,
        never: (!never.is_empty()).then_some(never),
    })
}

/// Asks for the name, offering `suggested`. Re-asks until the name is valid
/// and not `taken`.
pub fn name(
    suggested: &str,
    taken: impl Fn(&str) -> bool,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> anyhow::Result<String> {
    let mut offer = Some(suggested).filter(|s| spec::name_problems(s).is_empty() && !taken(s));
    loop {
        let prompt = match offer {
            Some(s) => format!("\nName it [{s}]: "),
            None => "\nName it: ".to_owned(),
        };
        let line = read_line(input, out, &prompt)?;
        let name = match (line.is_empty(), offer) {
            (true, Some(s)) => s.to_owned(),
            _ => line,
        };
        let problems = spec::name_problems(&name);
        if let Some(problem) = problems.first() {
            writeln!(out, "That won't work: {problem}.")?;
        } else if taken(&name) {
            writeln!(out, "There's already a taskling or skill called {name}.")?;
        } else {
            return Ok(name);
        }
        offer = None;
    }
}

/// One trimmed line, after showing `prompt`. Ending input early is an error:
/// a half-answered interview must not hatch anything.
fn read_line(
    input: &mut impl BufRead,
    out: &mut impl Write,
    prompt: &str,
) -> anyhow::Result<String> {
    write!(out, "{prompt}")?;
    out.flush()?;
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        bail!("the interview ended before it was finished; nothing was hatched");
    }
    Ok(line.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tasklings_core::distill::{Choice, Question, Topic};

    fn questions() -> Questions {
        let options = vec![
            Choice {
                label: "Wait for me".into(),
                detail: "Shows the diff first.".into(),
            },
            Choice {
                label: "Go ahead".into(),
                detail: "No check-in.".into(),
            },
        ];
        Questions {
            questions: vec![
                Question {
                    topic: Topic::Gates,
                    text: "Before it pushes?".into(),
                    options: options.clone(),
                    recommended: None,
                },
                Question {
                    topic: Topic::Rules,
                    text: "Keep the CHANGELOG rule?".into(),
                    options,
                    recommended: Some(1),
                },
            ],
            not_asked: vec![],
        }
    }

    fn run(input: &str) -> (anyhow::Result<Answers>, String) {
        let mut out = Vec::new();
        let answers = ask(&questions(), &mut input.as_bytes(), &mut out);
        (answers, String::from_utf8(out).unwrap())
    }

    #[test]
    fn gates_need_an_answer_and_enter_takes_the_recommendation() {
        let (answers, out) = run("\n7\n1\n\nnever touch prod\n");
        assert_eq!(
            answers.unwrap(),
            Answers {
                answers: vec![Answer::Option(1), Answer::Option(1)],
                never: Some("never touch prod".into()),
            }
        );
        assert!(out.contains("This one needs an answer"), "{out}");
        assert!(out.contains("Pick 1 to 2."), "{out}");
        assert!(out.contains("1) Wait for me (recommended)"), "{out}");
        assert!(out.contains("Question 1 of 2 · Check-ins"), "{out}");
    }

    #[test]
    fn free_text_is_other_and_never_is_optional() {
        let (answers, _) = run("only after CI passes\n2\n\n");
        assert_eq!(
            answers.unwrap(),
            Answers {
                answers: vec![
                    Answer::Other("only after CI passes".into()),
                    Answer::Option(2)
                ],
                never: None,
            }
        );
    }

    #[test]
    fn ending_early_hatches_nothing() {
        let (answers, _) = run("1\n");
        let err = answers.unwrap_err().to_string();
        assert!(err.contains("nothing was hatched"), "{err}");
    }

    #[test]
    fn names_are_checked_and_never_reused() {
        let mut out = Vec::new();
        let taken = |n: &str| n == "fix-tests";
        let got = name(
            "fix-tests",
            taken,
            &mut "Fix Tests\nfix-tests\nfix-tests-2\n".as_bytes(),
            &mut out,
        );
        assert_eq!(got.unwrap(), "fix-tests-2");
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.starts_with("\nName it: "),
            "taken names aren't offered: {out}"
        );
        assert!(out.contains("That won't work"), "{out}");
        assert!(
            out.contains("already a taskling or skill called fix-tests"),
            "{out}"
        );

        let mut out = Vec::new();
        let got = name("ship-it", |_| false, &mut "\n".as_bytes(), &mut out);
        assert_eq!(got.unwrap(), "ship-it");
    }
}
