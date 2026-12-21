//! What the distiller's passes return, and the checks their output must pass
//! before anything is built from it.
//!
//! Pass 1 reads a session and returns a [`Draft`]: the recipe it thinks the
//! session shows, with every step, rule and omission tied to turn numbers so
//! the user can see where it came from. The JSON schema the CLI enforces is
//! [`DRAFT_SCHEMA`]; the serde types here are the second check.
//!
//! Pass 2 reads the draft and returns [`Questions`] for the interview. Pass 3
//! gets the user's [`Answers`] and returns the final recipe, again as a
//! [`Draft`], which becomes the taskling.

use std::fmt;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::spec::{self, Checkpoint, Engine, Input, Never, Show, Taskling};

/// JSON schema for pass 1, passed to `claude -p --json-schema`. Hand-written
/// so its descriptions can guide the model; a test keeps its fields in step
/// with [`Draft`].
pub const DRAFT_SCHEMA: &str = include_str!("../schemas/draft.json");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub name: String,
    pub description: String,
    pub done_when: String,
    pub steps: Vec<Step>,
    pub inputs: Vec<Input>,
    pub rules: Vec<DraftRule>,
    pub checkpoints: Vec<Checkpoint>,
    /// How the user published the work in the session; `None` when they
    /// didn't (the interview asks if the recipe publishes).
    pub publish: Option<spec::Publish>,
    pub never: Never,
    pub left_out: Vec<LeftOut>,
    pub assumed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub text: String,
    /// Turns the step was learned from.
    pub turns: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftRule {
    pub text: String,
    /// The turn where the user taught it; `None` if it came from their
    /// description of the taskling.
    pub turn: Option<u32>,
}

/// Turns the distiller chose not to turn into steps, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeftOut {
    pub turns: Vec<u32>,
    pub why: String,
}

/// The recipe a Teach proposal makes: its text and guards on the current
/// recipe's identity and permissions. Name, version, engine, model, look, trigger
/// and pre-approved tools stay as they are: the model never chooses them. A
/// rule kept word for word keeps where it was learned; a new one cites
/// nothing (`learned_from` points into the hatch session, not this one).
pub fn taught(current: &Taskling, proposal: &Draft) -> Taskling {
    let mut t = proposal.to_taskling(current.engine);
    t.name = current.name.clone();
    t.version = current.version;
    t.model = current.model.clone();
    t.look = current.look.clone();
    t.trigger = current.trigger.clone();
    t.tools = current.tools.clone();
    t.publish = proposal.publish.unwrap_or(current.publish);
    t.place = current.place;
    t.rules = proposal
        .rules
        .iter()
        .map(|r| {
            current
                .rules
                .iter()
                .find(|c| c.text == r.text)
                .cloned()
                .unwrap_or(spec::Rule {
                    text: r.text.clone(),
                    learned_from: None,
                })
        })
        .collect();
    t
}

/// JSON schema for pass 2.
pub const QUESTIONS_SCHEMA: &str = include_str!("../schemas/questions.json");

/// The interview's cap on questions (the optional "never" field is extra).
pub const MAX_QUESTIONS: usize = 5;
/// Options per question, not counting the "Other" every question gets.
pub const MIN_OPTIONS: usize = 2;
pub const MAX_OPTIONS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Questions {
    pub questions: Vec<Question>,
    /// Points decided without asking, with the choice made.
    pub not_asked: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub topic: Topic,
    pub text: String,
    pub options: Vec<Choice>,
    /// 1-based option number. Never set for [`Topic::Gates`].
    pub recommended: Option<usize>,
}

/// Why a question is asked, in priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Topic {
    /// What it may do before checking in. Always asked when the recipe has
    /// a side effect, and never preselected.
    Gates,
    /// Is a value seen once an input or a fixed convention?
    Generalize,
    /// Confirm a correction as a rule.
    Rules,
    /// What counts as finished.
    Done,
}

impl Topic {
    pub fn label(self) -> &'static str {
        match self {
            Topic::Gates => "Check-ins",
            Topic::Generalize => "Inputs",
            Topic::Rules => "Rules",
            Topic::Done => "Done",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub label: String,
    pub detail: String,
}

/// The user's answers, one per question in order, plus the "never" field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answers {
    pub answers: Vec<Answer>,
    pub never: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    /// A 1-based option number.
    Option(usize),
    /// "Other", in the user's words.
    Other(String),
}

/// Something wrong with a pass's output that parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// A turn number that isn't in the session the draft was made from.
    UnknownTurn { field: &'static str, turn: u32 },
    /// The taskling built from the draft wouldn't be valid.
    Spec(spec::Problem),
    /// The question (1-based) has too few or too many options.
    OptionCount { question: usize, count: usize },
    /// A recommended option that doesn't exist.
    UnknownRecommendation { question: usize },
    /// A gates question with an answer chosen in advance.
    GateRecommended { question: usize },
    /// The recipe has checkpoints but nothing asks about them.
    NoGateQuestion,
    /// Not one answer per question.
    AnswerCount { expected: usize, got: usize },
    /// An option number the question doesn't have.
    UnknownOption { question: usize },
    /// "Other" with nothing written, or written too long.
    BadOther { question: usize },
    /// The "never" field is too long.
    NeverTooLong,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::UnknownTurn { field, turn } => {
                write!(f, "{field} cites turn {turn}, which isn't in the session")
            }
            Problem::Spec(problem) => problem.fmt(f),
            Problem::OptionCount { question, count } => write!(
                f,
                "question {question} has {count} options; it needs {MIN_OPTIONS} to {MAX_OPTIONS}"
            ),
            Problem::UnknownRecommendation { question } => {
                write!(
                    f,
                    "question {question} recommends an option it doesn't have"
                )
            }
            Problem::GateRecommended { question } => write!(
                f,
                "question {question} is about check-ins, so it can't have a recommended answer"
            ),
            Problem::NoGateQuestion => write!(
                f,
                "the recipe has checkpoints, but no question asks when it should check in"
            ),
            Problem::AnswerCount { expected, got } => {
                write!(f, "{got} answers for {expected} questions")
            }
            Problem::UnknownOption { question } => {
                write!(f, "question {question} has no such option")
            }
            Problem::BadOther { question } => write!(
                f,
                "the answer to question {question} is empty or longer than {ANSWER_LIMIT} characters"
            ),
            Problem::NeverTooLong => {
                write!(
                    f,
                    "the \"never\" field is longer than {ANSWER_LIMIT} characters"
                )
            }
        }
    }
}

impl Draft {
    /// A recipe as a draft, for Teach to propose changes to. Its steps and
    /// rules cite no turns: the session Teach reads isn't the one it was
    /// hatched from.
    pub fn from_taskling(t: &Taskling) -> Draft {
        Draft {
            name: t.name.clone(),
            description: t.description.clone(),
            done_when: t.done_when.clone(),
            steps: t
                .steps
                .iter()
                .map(|text| Step {
                    text: text.clone(),
                    turns: Vec::new(),
                })
                .collect(),
            inputs: t.inputs.clone(),
            rules: t
                .rules
                .iter()
                .map(|r| DraftRule {
                    text: r.text.clone(),
                    turn: None,
                })
                .collect(),
            checkpoints: t.checkpoints.clone(),
            publish: Some(t.publish),
            never: t.never.clone(),
            left_out: Vec::new(),
            assumed: t.assumed.clone(),
        }
    }

    /// The taskling this draft describes, at version 1 with a manual trigger.
    /// Tool permissions and the look are chosen later, in the interview.
    pub fn to_taskling(&self, engine: Engine) -> Taskling {
        Taskling {
            format: spec::FORMAT,
            name: self.name.clone(),
            version: 1,
            engine,
            model: None,
            description: self.description.clone(),
            done_when: self.done_when.clone(),
            steps: self.steps.iter().map(|s| s.text.clone()).collect(),
            assumed: self.assumed.clone(),
            trigger: spec::Trigger {
                kind: spec::TriggerKind::Manual,
            },
            inputs: self.inputs.clone(),
            rules: self
                .rules
                .iter()
                .map(|r| spec::Rule {
                    text: r.text.clone(),
                    learned_from: r.turn.map(|turn| spec::LearnedFrom { turn }),
                })
                .collect(),
            never: self.never.clone(),
            checkpoints: self.checkpoints.clone(),
            publish: self.publish.unwrap_or_default(),
            place: spec::Place::Repo,
            tools: spec::Tools::default(),
            look: None,
        }
    }
}

/// Every problem with `draft`, made from the selected `turns` of a session.
/// Empty means it can go on to the interview. A bad name isn't a problem
/// here: the interview asks for the name anyway.
pub fn check(draft: &Draft, turns: RangeInclusive<usize>, engine: Engine) -> Vec<Problem> {
    let mut problems = Vec::new();
    let cited = draft
        .steps
        .iter()
        .flat_map(|s| s.turns.iter().map(|t| ("steps", *t)))
        .chain(
            draft
                .rules
                .iter()
                .filter_map(|r| r.turn.map(|t| ("rules", t))),
        )
        .chain(
            draft
                .left_out
                .iter()
                .flat_map(|l| l.turns.iter().map(|t| ("left_out", *t))),
        );
    for (field, turn) in cited {
        if !turns.contains(&(turn as usize)) {
            problems.push(Problem::UnknownTurn { field, turn });
        }
    }
    let name_problems = spec::name_problems(&draft.name);
    problems.extend(
        spec::validate(&draft.to_taskling(engine))
            .into_iter()
            .filter(|p| !name_problems.contains(p))
            .map(Problem::Spec),
    );
    problems
}

/// Drops inputs that nothing in the recipe uses (no `{name}` in a step, rule,
/// the done-when or a checkpoint), saying so in `assumed`: such an input
/// still reaches the agent as a value and can contradict the recipe
/// (checkpoint E: `branch = main` left behind after the interview made the
/// build use whatever is checked out). Returns the names dropped.
pub fn drop_unused_inputs(draft: &mut Draft) -> Vec<String> {
    let texts: Vec<&str> = draft
        .steps
        .iter()
        .map(|s| s.text.as_str())
        .chain(draft.rules.iter().map(|r| r.text.as_str()))
        .chain([draft.done_when.as_str()])
        .chain(
            draft
                .checkpoints
                .iter()
                .flat_map(|c| c.before.iter().map(String::as_str)),
        )
        .collect();
    let used = |name: &str| texts.iter().any(|t| spec::placeholders(t).contains(&name));
    let (kept, dropped): (Vec<_>, Vec<_>) = std::mem::take(&mut draft.inputs)
        .into_iter()
        .partition(|i| used(&i.name));
    draft.inputs = kept;
    for input in &dropped {
        draft.assumed.push(format!(
            "Left out the input `{}` (default `{}`): nothing in the recipe uses it.",
            input.name, input.default
        ));
    }
    dropped.into_iter().map(|i| i.name).collect()
}

/// Applies the cap: keeps the first [`MAX_QUESTIONS`] questions, after a
/// stable sort by topic priority, and turns the rest into assumptions using
/// their recommended answer.
pub fn cap(mut questions: Questions) -> Questions {
    questions.questions.sort_by_key(|q| q.topic);
    if questions.questions.len() > MAX_QUESTIONS {
        for dropped in questions.questions.split_off(MAX_QUESTIONS) {
            let choice = dropped
                .recommended
                .and_then(|n| dropped.options.get(n.wrapping_sub(1)))
                .map_or("the distiller's best guess", |c| c.label.as_str());
            questions
                .not_asked
                .push(format!("{} Assumed: {choice} (not asked).", dropped.text));
        }
    }
    questions
}

/// Every problem with pass 2's questions for `draft`. Run after [`cap`].
pub fn check_questions(questions: &Questions, draft: &Draft) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (i, q) in questions.questions.iter().enumerate() {
        let question = i + 1;
        let count = q.options.len();
        if !(MIN_OPTIONS..=MAX_OPTIONS).contains(&count) {
            problems.push(Problem::OptionCount { question, count });
        }
        match q.recommended {
            Some(_) if q.topic == Topic::Gates => {
                problems.push(Problem::GateRecommended { question })
            }
            Some(n) if n == 0 || n > count => {
                problems.push(Problem::UnknownRecommendation { question })
            }
            _ => {}
        }
    }
    let gated = !draft.checkpoints.is_empty();
    if gated && !questions.questions.iter().any(|q| q.topic == Topic::Gates) {
        problems.push(Problem::NoGateQuestion);
    }
    problems
}

/// One difference between the recipe the user reviewed and pass 3's final
/// recipe, shown before installing so pass 3 can't silently undo an edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    StepAdded {
        text: String,
    },
    StepRemoved {
        text: String,
    },
    /// A step reworded: most of its words kept (`likeness`).
    StepChanged {
        from: String,
        to: String,
    },
    /// How approved work is published (`None`: not set, so a pull request).
    PublishChanged {
        from: Option<spec::Publish>,
        to: Option<spec::Publish>,
    },
    RuleAdded {
        text: String,
    },
    RuleRemoved {
        text: String,
    },
    CheckpointAdded {
        before: Vec<String>,
    },
    CheckpointRemoved {
        before: Vec<String>,
    },
    InputAdded {
        name: String,
        default: String,
    },
    InputRemoved {
        name: String,
    },
    InputDefaultChanged {
        name: String,
        from: String,
        to: String,
    },
    /// The same steps in a different order (e.g. pass 3 undid a reorder).
    StepsReordered {
        before: Vec<String>,
        after: Vec<String>,
    },
    CheckpointShowChanged {
        before: Vec<String>,
        from: Show,
        to: Show,
    },
    DoneWhenChanged {
        from: String,
        to: String,
    },
    NeverCommandAdded {
        pattern: String,
    },
    NeverCommandRemoved {
        pattern: String,
    },
    NeverPathAdded {
        pattern: String,
    },
    NeverPathRemoved {
        pattern: String,
    },
}

/// What pass 3 changed. Steps and rules are compared by their text; a
/// removed step and an added one sharing most of their words are one
/// reworded step (`StepChanged`), so an edit doesn't read as a loss plus a
/// gain.
/// Whether two step texts are one step reworded: they open with the same
/// words for at least half of the shorter one (and at least a few words).
/// How alike two steps' wording is, 0 to 1: the share of their words
/// (lowercased, punctuation dropped) they have in common. A reworded step
/// keeps most of its words even when it starts differently.
fn likeness(a: &str, b: &str) -> f64 {
    let words = |s: &str| {
        s.split(|c: char| !(c.is_alphanumeric() || "_{}<>/-".contains(c)))
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect::<std::collections::BTreeSet<_>>()
    };
    let (a, b) = (words(a), words(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    2.0 * a.intersection(&b).count() as f64 / (a.len() + b.len()) as f64
}

/// Steps at least this alike count as one step reworded, not one removed
/// and another added.
const SAME_STEP: f64 = 0.6;

pub fn changes(reviewed: &Draft, final_draft: &Draft) -> Vec<Change> {
    fn diff<T: PartialEq + Clone>(a: &[T], b: &[T]) -> (Vec<T>, Vec<T>) {
        let added = b.iter().filter(|x| !a.contains(x)).cloned().collect();
        let removed = a.iter().filter(|x| !b.contains(x)).cloned().collect();
        (added, removed)
    }
    let texts = |d: &Draft| {
        d.steps
            .iter()
            .map(|s| s.text.trim().to_owned())
            .collect::<Vec<_>>()
    };
    let rules = |d: &Draft| {
        d.rules
            .iter()
            .map(|r| r.text.trim().to_owned())
            .collect::<Vec<_>>()
    };
    let gates = |d: &Draft| {
        d.checkpoints
            .iter()
            .map(|c| c.before.clone())
            .collect::<Vec<_>>()
    };
    let mut out = Vec::new();
    let (added, removed) = diff(&texts(reviewed), &texts(final_draft));
    // Reworded steps: each removed one paired with the added one most like
    // it, best pairs first; the rest were removed or added outright.
    let mut pairs: Vec<(f64, usize, usize)> = removed
        .iter()
        .enumerate()
        .flat_map(|(r, from)| {
            added
                .iter()
                .enumerate()
                .map(move |(a, to)| (likeness(from, to), r, a))
        })
        .filter(|(l, _, _)| *l >= SAME_STEP)
        .collect();
    pairs.sort_by(|x, y| y.0.total_cmp(&x.0));
    // For each removed step, the added step it became, if any.
    let mut became: Vec<Option<usize>> = vec![None; removed.len()];
    let mut taken = vec![false; added.len()];
    for (_, r, a) in pairs {
        if became[r].is_none() && !taken[a] {
            became[r] = Some(a);
            taken[a] = true;
        }
    }
    for (from, to) in removed.iter().zip(&became) {
        out.push(match to {
            Some(a) => Change::StepChanged {
                from: from.clone(),
                to: added[*a].clone(),
            },
            None => Change::StepRemoved { text: from.clone() },
        });
    }
    out.extend(
        added
            .iter()
            .zip(&taken)
            .filter(|(_, taken)| !**taken)
            .map(|(text, _)| Change::StepAdded { text: text.clone() }),
    );
    if reviewed.publish != final_draft.publish {
        out.push(Change::PublishChanged {
            from: reviewed.publish,
            to: final_draft.publish,
        });
    }
    let (added, removed) = diff(&rules(reviewed), &rules(final_draft));
    out.extend(removed.into_iter().map(|text| Change::RuleRemoved { text }));
    out.extend(added.into_iter().map(|text| Change::RuleAdded { text }));
    let (added, removed) = diff(&gates(reviewed), &gates(final_draft));
    out.extend(
        removed
            .into_iter()
            .map(|before| Change::CheckpointRemoved { before }),
    );
    out.extend(
        added
            .into_iter()
            .map(|before| Change::CheckpointAdded { before }),
    );
    for input in &reviewed.inputs {
        match final_draft.inputs.iter().find(|i| i.name == input.name) {
            None => out.push(Change::InputRemoved {
                name: input.name.clone(),
            }),
            Some(after) if after.default != input.default => {
                out.push(Change::InputDefaultChanged {
                    name: input.name.clone(),
                    from: input.default.clone(),
                    to: after.default.clone(),
                })
            }
            Some(_) => {}
        }
    }
    for input in &final_draft.inputs {
        if !reviewed.inputs.iter().any(|i| i.name == input.name) {
            out.push(Change::InputAdded {
                name: input.name.clone(),
                default: input.default.clone(),
            });
        }
    }
    let (added, removed) = diff(&reviewed.never.commands, &final_draft.never.commands);
    out.extend(
        removed
            .into_iter()
            .map(|pattern| Change::NeverCommandRemoved { pattern }),
    );
    out.extend(
        added
            .into_iter()
            .map(|pattern| Change::NeverCommandAdded { pattern }),
    );
    let (added, removed) = diff(&reviewed.never.paths, &final_draft.never.paths);
    out.extend(
        removed
            .into_iter()
            .map(|pattern| Change::NeverPathRemoved { pattern }),
    );
    out.extend(
        added
            .into_iter()
            .map(|pattern| Change::NeverPathAdded { pattern }),
    );
    // The steps both drafts have, in a different order: membership alone
    // can't see it, even when steps were also added or removed.
    let (before, after) = (texts(reviewed), texts(final_draft));
    let kept_before: Vec<String> = before
        .iter()
        .filter(|s| after.contains(s))
        .cloned()
        .collect();
    let kept_after: Vec<String> = after
        .iter()
        .filter(|s| before.contains(s))
        .cloned()
        .collect();
    if kept_before != kept_after {
        out.push(Change::StepsReordered { before, after });
    }
    for c in &reviewed.checkpoints {
        let same = final_draft
            .checkpoints
            .iter()
            .find(|f| f.before == c.before);
        if let Some(after) = same.filter(|f| f.show != c.show) {
            out.push(Change::CheckpointShowChanged {
                before: c.before.clone(),
                from: c.show,
                to: after.show,
            });
        }
    }
    if reviewed.done_when.trim() != final_draft.done_when.trim() {
        out.push(Change::DoneWhenChanged {
            from: reviewed.done_when.clone(),
            to: final_draft.done_when.clone(),
        });
    }
    out
}

/// Characters allowed in a free-text answer or the "never" field: plenty for
/// a sentence or two, and a bound on what reaches the prompt.
pub const ANSWER_LIMIT: usize = 2_000;

/// Every problem with answers to `questions`, as a UI might send them. Run
/// before `render_answers`, which trusts them.
pub fn check_answers(questions: &Questions, answers: &Answers) -> Vec<Problem> {
    let mut problems = Vec::new();
    let (expected, got) = (questions.questions.len(), answers.answers.len());
    if expected != got {
        problems.push(Problem::AnswerCount { expected, got });
    }
    for (i, (q, answer)) in questions.questions.iter().zip(&answers.answers).enumerate() {
        let question = i + 1;
        match answer {
            Answer::Option(n) if *n == 0 || *n > q.options.len() => {
                problems.push(Problem::UnknownOption { question })
            }
            Answer::Other(text)
                if text.trim().is_empty() || text.chars().count() > ANSWER_LIMIT =>
            {
                problems.push(Problem::BadOther { question })
            }
            _ => {}
        }
    }
    if answers
        .never
        .as_deref()
        .is_some_and(|n| n.chars().count() > ANSWER_LIMIT)
    {
        problems.push(Problem::NeverTooLong);
    }
    problems
}

/// The interview written out for pass 3. `check_answers` must pass first.
pub fn render_answers(questions: &Questions, answers: &Answers) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for (i, (q, answer)) in questions.questions.iter().zip(&answers.answers).enumerate() {
        let _ = writeln!(out, "{}. [{}] {}", i + 1, q.topic.label(), q.text);
        let _ = match answer {
            Answer::Option(n) => {
                let choice = &q.options[n - 1];
                writeln!(out, "   Answer: {} ({})", choice.label, choice.detail)
            }
            Answer::Other(text) => writeln!(out, "   Answer, in the user's words: {text}"),
        };
    }
    if questions.questions.is_empty() {
        out.push_str("(No questions were asked.)\n");
    }
    let never = answers
        .never
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    let _ = writeln!(
        out,
        "\nThings it must never do, in the user's words: {}",
        never.unwrap_or("(nothing added)")
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn full_draft() -> Draft {
        Draft {
            name: "fix-tests".into(),
            description: "Fix failing tests.".into(),
            done_when: "Tests pass.".into(),
            steps: vec![Step {
                text: "Run {suite}".into(),
                turns: vec![1],
            }],
            inputs: vec![Input {
                name: "suite".into(),
                default: "unit".into(),
                from: Some("the user".into()),
            }],
            rules: vec![DraftRule {
                text: "Lint first.".into(),
                turn: Some(2),
            }],
            checkpoints: vec![Checkpoint {
                before: vec!["git push*".into()],
                show: spec::Show::Diff,
            }],
            publish: Some(spec::Publish::Pr),
            never: Never {
                commands: vec!["rm -rf*".into()],
                paths: vec!["vendor/**".into()],
            },
            left_out: vec![LeftOut {
                turns: vec![3],
                why: "one-off".into(),
            }],
            assumed: vec!["CI runs the same suite.".into()],
        }
    }

    /// Every object in the schema lists exactly the fields serde writes for
    /// a fully filled-in value, and requires all of them.
    #[test]
    fn schemas_match_types() {
        fn compare(schema: &Value, value: &Value, path: &str) {
            match value {
                Value::Object(fields) => {
                    let props = schema["properties"]
                        .as_object()
                        .unwrap_or_else(|| panic!("{path}: schema has no properties"));
                    let mut want: Vec<&String> = fields.keys().collect();
                    let mut have: Vec<&String> = props.keys().collect();
                    want.sort();
                    have.sort();
                    assert_eq!(have, want, "{path}: schema properties");
                    let mut required: Vec<&str> = schema["required"]
                        .as_array()
                        .unwrap_or_else(|| panic!("{path}: nothing required"))
                        .iter()
                        .map(|v| v.as_str().unwrap())
                        .collect();
                    required.sort();
                    let want: Vec<&str> = want.iter().map(|s| s.as_str()).collect();
                    assert_eq!(required, want, "{path}: required");
                    assert_eq!(schema["additionalProperties"], false, "{path}");
                    for (key, field) in fields {
                        compare(&props[key], field, &format!("{path}.{key}"));
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        compare(&schema["items"], item, &format!("{path}[]"));
                    }
                }
                _ => {}
            }
        }
        let schema: Value = serde_json::from_str(DRAFT_SCHEMA).unwrap();
        let value = serde_json::to_value(full_draft()).unwrap();
        compare(&schema, &value, "draft");
        let schema: Value = serde_json::from_str(QUESTIONS_SCHEMA).unwrap();
        let value = serde_json::to_value(questions(vec![gate(None)])).unwrap();
        compare(&schema, &value, "questions");
    }

    fn gate(recommended: Option<usize>) -> Question {
        Question {
            topic: Topic::Gates,
            text: "Before it pushes?".into(),
            options: vec![
                Choice {
                    label: "Show the diff".into(),
                    detail: "Waits for approval.".into(),
                },
                Choice {
                    label: "Just push".into(),
                    detail: "No checkpoint.".into(),
                },
            ],
            recommended,
        }
    }

    fn question(topic: Topic, text: &str) -> Question {
        Question {
            topic,
            text: text.into(),
            recommended: Some(2),
            ..gate(None)
        }
    }

    fn questions(questions: Vec<Question>) -> Questions {
        Questions {
            questions,
            not_asked: vec!["Kept the .flaky list (not asked).".into()],
        }
    }

    #[test]
    fn cap_keeps_the_most_important_and_assumes_the_rest() {
        let capped = cap(questions(vec![
            question(Topic::Done, "D?"),
            question(Topic::Rules, "R1?"),
            question(Topic::Generalize, "G1?"),
            question(Topic::Rules, "R2?"),
            question(Topic::Generalize, "G2?"),
            gate(None),
        ]));
        let order: Vec<&str> = capped.questions.iter().map(|q| q.text.as_str()).collect();
        assert_eq!(order, ["Before it pushes?", "G1?", "G2?", "R1?", "R2?"]);
        assert_eq!(
            capped.not_asked.last().unwrap(),
            "D? Assumed: Just push (not asked)."
        );
    }

    #[test]
    fn checks_questions() {
        let draft = full_draft();
        assert_eq!(
            check_questions(&questions(vec![gate(None)]), &draft),
            vec![]
        );

        let mut bad = question(Topic::Rules, "R?");
        bad.options.truncate(1);
        let found = check_questions(&questions(vec![gate(Some(1)), bad]), &draft);
        assert_eq!(
            found,
            vec![
                Problem::GateRecommended { question: 1 },
                Problem::OptionCount {
                    question: 2,
                    count: 1
                },
                Problem::UnknownRecommendation { question: 2 },
            ]
        );
        let found = check_questions(&questions(vec![]), &draft);
        assert_eq!(found, vec![Problem::NoGateQuestion]);
    }

    #[test]
    fn a_reworded_step_is_one_change_and_publishing_is_shown() {
        let mut reviewed = full_draft();
        reviewed.steps = vec![
            Step {
                text: "Find the bug in the source code and make the smallest fix.".into(),
                turns: vec![1],
            },
            Step {
                text: "Push the branch.".into(),
                turns: vec![2],
            },
        ];
        let mut final_draft = reviewed.clone();
        final_draft.steps[0].text =
            "Find the bug in the source code and make the smallest fix. Never edit tests.".into();
        final_draft.steps[1].text = "Open a pull request.".into();
        final_draft.publish = Some(spec::Publish::Branch);
        assert_eq!(
            changes(&reviewed, &final_draft),
            vec![
                Change::StepChanged {
                    from: "Find the bug in the source code and make the smallest fix.".into(),
                    to: "Find the bug in the source code and make the smallest fix. Never edit tests."
                        .into(),
                },
                Change::StepRemoved {
                    text: "Push the branch.".into()
                },
                Change::StepAdded {
                    text: "Open a pull request.".into()
                },
                Change::PublishChanged {
                    from: Some(spec::Publish::Pr),
                    to: Some(spec::Publish::Branch),
                },
            ]
        );
    }

    #[test]
    fn an_input_nothing_uses_is_left_out_and_said_so() {
        let mut draft = full_draft();
        let used = draft.inputs[0].name.clone();
        draft.inputs.push(spec::Input {
            name: "branch".into(),
            default: "main".into(),
            from: None,
        });
        assert!(
            draft
                .steps
                .iter()
                .any(|s| s.text.contains(&format!("{{{used}}}"))),
            "the fixture's first input is used by a step"
        );
        assert_eq!(super::drop_unused_inputs(&mut draft), ["branch"]);
        assert!(draft.inputs.iter().any(|i| i.name == used));
        assert!(draft.assumed.last().unwrap().contains("`branch`"));
    }

    #[test]
    fn a_reworded_step_reads_as_changed_not_removed_and_added() {
        // From dogfood 2's pass 3: three steps reworded (one now starting
        // differently), one new.
        let step = |text: &str| Step {
            text: text.into(),
            turns: vec![1],
        };
        let mut reviewed = full_draft();
        reviewed.steps = vec![
            step(
                "List the tracked files, read the source and test files, run {suite} to see what fails, and check the git remotes.",
            ),
            step("Create a new branch named fix/<short-description> from the current HEAD."),
            step(
                "Push the branch to origin and set it to track upstream. If you are rewriting commits that were already pushed, use git push --force-with-lease.",
            ),
        ];
        let mut final_draft = reviewed.clone();
        final_draft.steps = vec![
            step(
                "List the tracked files, read the source and test files, work out the test command from the project's setup (for example {suite}), run it to see what fails, and check the git remotes.",
            ),
            step("From the current HEAD, create a new branch named fix/<short-description>."),
            step(
                "Show the user a summary of each fix commit and its regression test, and wait for their approval before pushing.",
            ),
            step(
                "Once approved, push the branch to origin and set it to track upstream. If you are rewriting commits that were already pushed, use git push --force-with-lease.",
            ),
        ];
        let kinds: Vec<&str> = changes(&reviewed, &final_draft)
            .iter()
            .filter_map(|c| match c {
                Change::StepChanged { .. } => Some("changed"),
                Change::StepAdded { .. } => Some("added"),
                Change::StepRemoved { .. } => Some("removed"),
                _ => None,
            })
            .collect();
        assert_eq!(kinds, ["changed", "changed", "changed", "added"]);
    }

    #[test]
    fn lists_what_the_final_pass_changed() {
        let reviewed = full_draft();
        let mut final_draft = reviewed.clone();
        final_draft.steps.push(Step {
            text: "Report back".into(),
            turns: vec![],
        });
        final_draft.rules.clear();
        final_draft.inputs[0].default = "integration".into();
        final_draft.never.commands.push("git push --force*".into());
        assert_eq!(
            changes(&reviewed, &final_draft),
            vec![
                Change::StepAdded {
                    text: "Report back".into()
                },
                Change::RuleRemoved {
                    text: "Lint first.".into()
                },
                Change::InputDefaultChanged {
                    name: "suite".into(),
                    from: "unit".into(),
                    to: "integration".into()
                },
                Change::NeverCommandAdded {
                    pattern: "git push --force*".into()
                },
            ]
        );
        assert_eq!(changes(&reviewed, &reviewed), vec![]);

        // A reorder (with a step added too), a new done-when, what a check-in
        // shows, a path.
        let mut two = full_draft();
        two.steps.push(Step {
            text: "Lint".into(),
            turns: vec![1],
        });
        let mut swapped = two.clone();
        swapped.steps.reverse();
        // Reordered and added to at once.
        swapped.steps.push(Step {
            text: "Format".into(),
            turns: vec![1],
        });
        swapped.done_when = "All green.".into();
        swapped.checkpoints[0].show = spec::Show::Summary;
        swapped.never.paths.clear();
        let found = changes(&two, &swapped);
        assert!(
            found
                .iter()
                .any(|c| matches!(c, Change::StepsReordered { .. })),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|c| matches!(c, Change::DoneWhenChanged { .. })),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|c| matches!(c, Change::CheckpointShowChanged { .. })),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|c| matches!(c, Change::NeverPathRemoved { .. })),
            "{found:?}"
        );
    }

    #[test]
    fn checks_answers_before_they_reach_a_prompt() {
        let asked = questions(vec![gate(None), question(Topic::Rules, "Keep it?")]);
        let good = Answers {
            answers: vec![Answer::Option(2), Answer::Other("only on Fridays".into())],
            never: None,
        };
        assert_eq!(check_answers(&asked, &good), vec![]);
        let bad = Answers {
            answers: vec![
                Answer::Option(3),
                Answer::Other("  ".into()),
                Answer::Option(1),
            ],
            never: Some("x".repeat(ANSWER_LIMIT + 1)),
        };
        assert_eq!(
            check_answers(&asked, &bad),
            vec![
                Problem::AnswerCount {
                    expected: 2,
                    got: 3
                },
                Problem::UnknownOption { question: 1 },
                Problem::BadOther { question: 2 },
                Problem::NeverTooLong,
            ]
        );
    }

    #[test]
    fn renders_answers_for_pass_three() {
        let asked = questions(vec![gate(None), question(Topic::Rules, "Keep it?")]);
        let answers = Answers {
            answers: vec![Answer::Option(1), Answer::Other("only on Fridays".into())],
            never: Some("  touch prod  ".into()),
        };
        assert_eq!(
            render_answers(&asked, &answers),
            "1. [Check-ins] Before it pushes?\n   Answer: Show the diff (Waits for approval.)\n\
             2. [Rules] Keep it?\n   Answer, in the user's words: only on Fridays\n\
             \nThings it must never do, in the user's words: touch prod\n"
        );
    }

    #[test]
    fn checks_turns_and_spec() {
        let mut draft = full_draft();
        assert_eq!(check(&draft, 1..=3, Engine::Claude), vec![]);

        draft.steps[0].turns.push(9);
        draft.rules[0].turn = Some(0);
        // The interview asks for the name, so a bad suggestion isn't fatal.
        draft.name = "Fix Tests".into();
        draft.done_when = "Done, then !`id`".into();
        assert_eq!(
            check(&draft, 1..=3, Engine::Claude),
            vec![
                Problem::UnknownTurn {
                    field: "steps",
                    turn: 9
                },
                Problem::UnknownTurn {
                    field: "rules",
                    turn: 0
                },
                Problem::Spec(spec::Problem::SkillSyntax {
                    field: "done_when",
                    found: "a `!` command"
                }),
            ]
        );
        // Turns outside the selected range are rejected too.
        let draft = full_draft();
        assert_eq!(
            check(&draft, 2..=3, Engine::Claude),
            vec![Problem::UnknownTurn {
                field: "steps",
                turn: 1
            }]
        );
    }
}
