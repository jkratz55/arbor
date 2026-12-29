use crate::Oid;
use std::collections::HashSet;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Pick,
    Drop,
    Reword,
    Fixup,
    Squash,
}
impl Verb {
    pub fn opcode(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Drop => "drop",
            Self::Reword => "reword",
            Self::Fixup => "fixup",
            Self::Squash => "squash",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub id: Oid,
    pub subject: String,
    pub original_message: String,
    pub verb: Verb,
    pub message: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Series {
    pub base: Oid,
    pub target: Oid,
    pub original: Vec<Oid>,
    pub steps: Vec<Step>,
}
impl Series {
    pub fn validate(&self) -> Result<usize, &'static str> {
        let mut allowed = self.original.iter().collect::<HashSet<_>>();
        if allowed.len() != self.original.len() || self.steps.len() != allowed.len() {
            return Err("Replay range changed.");
        }
        let mut survivors = 0;
        for step in &self.steps {
            if !allowed.remove(&step.id) {
                return Err("Commit missing or duplicated.");
            }
            match step.verb {
                Verb::Pick | Verb::Reword => survivors += 1,
                Verb::Fixup | Verb::Squash if survivors == 0 => {
                    return Err("The first surviving commit cannot be combined.");
                }
                _ => {}
            }
            if matches!(step.verb, Verb::Reword | Verb::Squash)
                && step
                    .message
                    .as_ref()
                    .is_none_or(|m| m.trim().is_empty() || m.contains('\0') || m.len() > 65536)
            {
                return Err("Provide a replacement message.");
            }
        }
        if survivors == 0 {
            return Err("Keep at least one commit.");
        }
        Ok(survivors)
    }
}

/// Bounded, read-only summary of Git's current sequencer. Commands from Git
/// are never treated as instructions for the GUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    pub branch: Option<Vec<u8>>,
    pub original: Option<Oid>,
    pub onto: Option<Oid>,
    pub current: Option<String>,
    pub remaining: Vec<(String, Option<Oid>)>,
    /// Git could not make this commit and nobody else has. Git still holds its
    /// message, or HEAD has not moved since the rebase stopped.
    pub unfinished: bool,
    pub blocked: Option<&'static str>,
}

impl crate::Snapshot {
    pub fn resolution_allowed(&self) -> bool {
        !self.repo.bare
            && matches!(
                self.operation,
                crate::Operation::Merge
                    | crate::Operation::CherryPick
                    | crate::Operation::Revert
                    | crate::Operation::Rebase
                    | crate::Operation::Unmerged
            )
    }

    fn step_known(&self) -> bool {
        self.sequence_commit.is_some()
            && !self.status.untracked_unknown
            && match self.operation {
                crate::Operation::Rebase => self
                    .rebase_stop
                    .as_ref()
                    .is_some_and(|v| v.blocked.is_none()),
                crate::Operation::CherryPick => true,
                _ => false,
            }
    }
    /// Git put this step back on the list, because a file was in its way or
    /// the commit could not be signed. It is still to come.
    pub fn step_repeats(&self) -> bool {
        self.operation == crate::Operation::Rebase
            && self.sequence_commit.is_some()
            && self.rebase_stop.as_ref().is_some_and(|stop| {
                stop.remaining
                    .first()
                    .is_some_and(|(_, id)| *id == self.sequence_commit)
            })
    }
    /// Git's own Skip would only apply a repeated step again.
    pub fn skip_allowed(&self) -> bool {
        self.step_known() && !self.step_repeats()
    }

    /// Git leaves a commit out without a word if its resolution stages
    /// nothing. That differs from a step committed in a terminal, and from one
    /// that Git put back on the list because a file was in its way.
    fn drops_commit(&self) -> bool {
        let staged = |side| self.status.changes.iter().any(|c| c.side == side);
        !staged(crate::Side::Staged)
            && !staged(crate::Side::Conflict)
            && !self.step_repeats()
            && self
                .rebase_stop
                .as_ref()
                .is_some_and(|stop| stop.unfinished)
    }

    /// Why Continue is unavailable.
    pub fn continue_issue(&self) -> &'static str {
        if self.operation == crate::Operation::Rebase && self.step_known() && self.drops_commit() {
            "Nothing is staged for this commit, so Git would leave it out. Choose Skip to do that, or stage a change first."
        } else {
            "Check the active operation and resolve any remaining conflicts first."
        }
    }

    pub fn continue_allowed(&self) -> bool {
        if self
            .status
            .changes
            .iter()
            .any(|c| c.side == crate::Side::Conflict)
        {
            return false;
        }
        match self.operation {
            crate::Operation::Merge => {
                self.merge_parent.is_some() && self.prepared_message.is_some()
            }
            crate::Operation::Rebase => self.step_known() && !self.drops_commit(),
            crate::Operation::CherryPick | crate::Operation::Revert => {
                self.sequence_commit.is_some()
                    && self.prepared_message.is_some()
                    && self
                        .status
                        .changes
                        .iter()
                        .any(|c| c.side == crate::Side::Staged)
            }
            _ => false,
        }
    }
}
