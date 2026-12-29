//! Durable plan and observations. Only object IDs, disposition and checksums
//! cross the storage boundary. Subjects and editor input remain transient.
use arbor_domain::{Oid, rebase::Verb};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayRow {
    pub original_position: usize,
    pub source: Oid,
    pub verb: Verb,
    pub message_check: [u8; 32],
    pub skipped: bool,
    pub adapted: bool,
    /// The resulting commit. During a pause, the staged tree that the user
    /// approved for a step with a conflict.
    pub rewritten: Option<Oid>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayState {
    Prepared,
    Paused([u8; 32]),
    Finished {
        operation: i64,
        tip: Oid,
        aborted: bool,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay {
    pub operation: i64,
    pub branch: Vec<u8>,
    pub original: Oid,
    pub base: Oid,
    pub target: Oid,
    pub rows: Vec<ReplayRow>,
    pub state: ReplayState,
}

impl Replay {
    pub fn result(&self) -> Option<&Oid> {
        if let ReplayState::Finished { tip, .. } = &self.state {
            Some(tip)
        } else {
            None
        }
    }

    /// Pair the reviewed rows with their expected result position and message.
    /// Folded rows share the survivor's new ID. A later squash replaces its
    /// message. Explicit skips are distinct from planned drops.
    pub fn groups(&self) -> Result<Vec<ReplayGroup>, &'static str> {
        let mut groups: Vec<ReplayGroup> = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            if row.skipped || row.verb == Verb::Drop {
                continue;
            }
            match row.verb {
                Verb::Pick | Verb::Reword => groups.push(ReplayGroup {
                    leader: i,
                    message: i,
                    members: vec![i],
                }),
                Verb::Squash | Verb::Fixup => {
                    let group = groups
                        .last_mut()
                        .ok_or("Nothing remains to combine with this commit.")?;
                    group.members.push(i);
                    if row.verb == Verb::Squash {
                        group.message = i;
                    }
                }
                Verb::Drop => unreachable!(),
            }
        }
        Ok(groups)
    }
}
pub struct ReplayGroup {
    pub leader: usize,
    pub message: usize,
    pub members: Vec<usize>,
}
