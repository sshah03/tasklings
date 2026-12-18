//! A hatch attempt's progress, derived from which files its directory holds.
//! Nothing records "the current step": a daemon restart, a crash or the CLI
//! reading the same directory all see the same stage.

/// The files that mark progress, by presence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Files {
    pub pass1: bool,
    pub pass2: bool,
    pub interview: bool,
    pub pass3: bool,
    pub installed: bool,
}

/// Where an attempt is. A stage waiting on a pass may have that pass running
/// (the daemon knows) or not (it failed or the daemon restarted: retry).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Pass 1 is drafting the recipe.
    Drafting,
    /// The user reviews and edits the draft (step 2).
    Review,
    /// The user answers the questions (step 3).
    Interview,
    /// Pass 3 is writing the final recipe.
    Finalizing,
    /// The user checks the final recipe and names it (step 4).
    Naming,
    Installed,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::Drafting => "drafting",
            Stage::Review => "review",
            Stage::Interview => "interview",
            Stage::Finalizing => "finalizing",
            Stage::Naming => "naming",
            Stage::Installed => "installed",
        }
    }

    /// The pass this stage waits for, if any. Review waits for nothing until
    /// the user asks for questions (pass 2).
    pub fn pending_pass(self) -> Option<u8> {
        match self {
            Stage::Drafting => Some(1),
            Stage::Finalizing => Some(3),
            _ => None,
        }
    }
}

/// What going back to `to` from `now` throws away, so the step's file is
/// the latest again: the later passes' results (and their errors), never
/// the user's recipe edits. None if `to` isn't a step the user can go back
/// to (the recipe or the questions) or isn't earlier than `now`; an
/// installed hatch is done.
pub fn back(now: Stage, to: Stage) -> Option<&'static [&'static str]> {
    let order = |stage| match stage {
        Stage::Drafting => 0,
        Stage::Review => 1,
        Stage::Interview => 2,
        Stage::Finalizing => 3,
        Stage::Naming => 4,
        Stage::Installed => 5,
    };
    if now == Stage::Installed || order(to) >= order(now) {
        return None;
    }
    match to {
        Stage::Review => Some(&[
            "pass2.json",
            "pass2.error.json",
            "interview.json",
            "pass3.json",
            "pass3.error.json",
        ]),
        Stage::Interview => Some(&["interview.json", "pass3.json", "pass3.error.json"]),
        _ => None,
    }
}

pub fn stage(files: Files) -> Stage {
    if files.installed {
        Stage::Installed
    } else if files.pass3 {
        Stage::Naming
    } else if files.interview {
        Stage::Finalizing
    } else if files.pass2 {
        Stage::Interview
    } else if files.pass1 {
        Stage::Review
    } else {
        Stage::Drafting
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn going_back_drops_only_later_passes() {
        assert_eq!(back(Stage::Naming, Stage::Interview).unwrap().len(), 3);
        assert!(
            back(Stage::Interview, Stage::Review)
                .unwrap()
                .contains(&"pass2.json")
        );
        assert!(
            !back(Stage::Naming, Stage::Review)
                .unwrap()
                .contains(&"draft.json")
        );
        assert_eq!(back(Stage::Review, Stage::Review), None);
        assert_eq!(back(Stage::Review, Stage::Interview), None);
        assert_eq!(back(Stage::Installed, Stage::Review), None);
        assert_eq!(back(Stage::Naming, Stage::Drafting), None);
        // Each leaves the step it goes back to as the latest.
        for (now, to) in [
            (Stage::Naming, Stage::Review),
            (Stage::Finalizing, Stage::Interview),
        ] {
            let gone = back(now, to).unwrap();
            let has = |name| !gone.contains(&name);
            let files = Files {
                pass1: true,
                pass2: has("pass2.json"),
                interview: has("interview.json"),
                pass3: has("pass3.json"),
                installed: false,
            };
            assert_eq!(stage(files), to);
        }
    }

    #[test]
    fn the_latest_file_decides() {
        let none = Files::default();
        assert_eq!(stage(none), Stage::Drafting);
        let mut files = Files {
            pass1: true,
            ..none
        };
        assert_eq!(stage(files), Stage::Review);
        files.pass2 = true;
        assert_eq!(stage(files), Stage::Interview);
        files.interview = true;
        assert_eq!(stage(files), Stage::Finalizing);
        files.pass3 = true;
        assert_eq!(stage(files), Stage::Naming);
        files.installed = true;
        assert_eq!(stage(files), Stage::Installed);
        assert_eq!(Stage::Drafting.pending_pass(), Some(1));
        assert_eq!(Stage::Review.pending_pass(), None);
    }
}
