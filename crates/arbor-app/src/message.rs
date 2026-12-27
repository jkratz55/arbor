//! Drafts for reviewed operations. Ordinary composition is independent.
use crate::operations::{Action, Integration, Plan};
use arbor_domain::{Head, Oid, Operation, Snapshot};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub branch: Vec<u8>,
    pub tip: Oid,
    pub incoming: Option<Oid>,
}

impl Target {
    pub fn new(s: &Snapshot, incoming: Option<Oid>) -> Option<Self> {
        let Head::Attached(name, tip) = s.status.head.as_ref()? else {
            return None;
        };
        Some(Self {
            branch: name.clone(),
            tip: tip.clone(),
            incoming,
        })
    }

    pub fn mode(&self) -> String {
        match &self.incoming {
            None => format!("amend/{}", self.tip.full()),
            Some(other) => format!("merge/{}/{}", self.tip.full(), other.full()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub target: Target,
    pub revision: i64,
    pub message: String,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub enum Request {
    Load(Target),
    /// The revision is the one the editor observed before making the edit.
    Save(Record),
    /// Only after verification. Competing edits take precedence.
    Retire(Record),
}

impl Record {
    /// A draft can only be retired for the action and tips that produced it.
    pub fn matches(&self, plan: &Plan) -> bool {
        if !self.enabled || self.revision <= 0 || self.message.is_empty() {
            return false;
        }
        let s = &plan.expected;
        let incoming = match &plan.action {
            Action::Amend { message, .. } if message == &self.message => None,
            Action::Integrate(Integration::Merge(review)) if review.message == self.message => {
                Some(review.target.clone())
            }
            Action::Integrate(Integration::Continue) if s.operation == Operation::Merge => {
                let (Some(parent), Some(text)) = (&s.merge_parent, &s.prepared_message) else {
                    return false;
                };
                if !prepared_matches(&self.message, text) {
                    return false;
                }
                Some(parent.clone())
            }
            _ => return false,
        };
        Target::new(s, incoming).as_ref() == Some(&self.target)
    }
}

fn prepared_matches(saved: &str, prepared: &str) -> bool {
    let saved = saved.trim_end();
    !saved.is_empty()
        && prepared.trim_end().strip_prefix(saved).is_some_and(|tail| {
            tail.is_empty()
                || (tail.starts_with('\n')
                    && tail
                        .lines()
                        .all(|l| l.trim().is_empty() || l.starts_with('#')))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_rewrite_names_use_the_same_case_insensitive_gate() {
        use crate::operations::rewrite_branch_issue;
        let tip = Oid::parse(&[b'a'; 40]).unwrap();
        let check =
            |name: &[u8]| rewrite_branch_issue(Some(&Head::Attached(name.to_vec(), tip.clone())));
        for name in [
            "MAIN",
            "master",
            "release",
            "Develop",
            "Release/2026",
            "production",
        ] {
            assert_eq!(check(name.as_bytes()), Some("This branch is protected."));
        }
        assert!(check(b"my-release").is_none());
        assert!(check(b"topic/main").is_none());
        assert!(rewrite_branch_issue(Some(&Head::Detached(tip.clone()))).is_some());
        assert!(rewrite_branch_issue(Some(&Head::Unborn(b"topic".to_vec()))).is_some());
    }

    #[test]
    fn merge_notes_may_follow_but_cannot_replace_the_submitted_text() {
        assert!(prepared_matches(
            "Into main\n\nBody\n",
            "Into main\n\nBody\n\n# Conflicts:\n#\tfile\n"
        ));
        assert!(prepared_matches("Into main", "Into main\n"));
        assert!(!prepared_matches("Into main", "Into mainline"));
        assert!(!prepared_matches("Into main", "Into main\n\nedited"));
        assert!(!prepared_matches("Into main", "Into main#1"));
        assert!(!prepared_matches("", ""));
    }
}
