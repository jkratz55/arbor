//! One per open checkout. Only one request owns Slot::Draft at a time.
//! A load or a newer save must never cancel an unacknowledged write.
use arbor_domain::Head;
use std::collections::VecDeque;

/// Existing branch keys stay compatible. NUL cannot be part of a Git ref.
pub fn key(head: &Head) -> Vec<u8> {
    match head {
        Head::Unborn(name) | Head::Attached(name, _) => name.clone(),
        Head::Detached(id) => [b"\0".as_slice(), id.full().as_bytes()].concat(),
    }
}

pub fn base(head: &Head) -> String {
    head.oid()
        .map(|id| id.full().to_owned())
        .unwrap_or_else(|| "unborn".into())
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Save {
    pub branch: Vec<u8>,
    pub base: Option<String>,
    pub revision: i64,
    pub message: String,
}

#[derive(Default)]
pub struct Drafts {
    queued: VecDeque<Save>,
    active: Option<Save>,
    read: Option<Vec<u8>>,
    blocked: bool,
    failed_at: Option<std::time::Instant>,
    /// Retrying without having been asked to.
    quiet: bool,
}

#[derive(Debug)]
pub enum Request {
    Save(Save),
    Load(Vec<u8>),
}

impl Drafts {
    pub fn unsaved(&self) -> bool {
        self.active.is_some() || !self.queued.is_empty()
    }
    pub fn pending(&self, branch: &[u8]) -> Option<&Save> {
        self.queued
            .iter()
            .chain(self.active.iter())
            .find(|v| v.branch == branch)
    }
    pub fn edit(&mut self, save: Save) {
        if let Some(item) = self.queued.iter_mut().find(|v| v.branch == save.branch) {
            if save.revision > item.revision {
                *item = save;
            }
        } else if self
            .active
            .as_ref()
            .is_none_or(|s| s.branch != save.branch || s.revision < save.revision)
        {
            self.queued.push_back(save);
        }
    }
    pub fn load(&mut self, branch: Vec<u8>) {
        self.read = Some(branch);
    }
    /// Called only with a vacant request slot. Loading the new branch is safe
    /// even if persistence for the previous one requires user intervention.
    pub fn begin(&mut self) -> Option<Request> {
        if self.active.is_some() {
            return None;
        }
        if !self.blocked
            && let Some(item) = self.queued.pop_front()
        {
            self.active = Some(item.clone());
            return Some(Request::Save(item));
        }
        self.read.take().map(Request::Load)
    }
    pub fn failed(&self) -> Option<&Save> {
        self.queued.front().filter(|_| self.blocked)
    }
    /// A failed revision may already have been superseded while SQLite was busy.
    /// Only the most recent text for its branch needs to be retried.
    pub fn fail(&mut self) -> bool {
        let Some(item) = self.active.take() else {
            return false;
        };
        let next = self
            .queued
            .iter()
            .position(|v| v.branch == item.branch)
            .and_then(|i| self.queued.remove(i))
            .unwrap_or(item);
        self.queued.push_front(next);
        self.blocked = true;
        self.failed_at = Some(std::time::Instant::now());
        true
    }
    /// Autosave again some time after a failure. Another branch goes first, so
    /// one draft that cannot be saved does not hold back the rest.
    pub fn resume(&mut self, after: std::time::Duration) {
        if self.blocked && self.failed_at.is_some_and(|at| at.elapsed() >= after) {
            self.blocked = false;
            self.quiet = true;
            self.queued.rotate_left(1);
        }
    }
    pub fn quiet(&self) -> bool {
        self.quiet
    }
    /// A zero revision and empty result is the store's explicit privacy opt-out.
    /// A different stored revision must never replace unacknowledged editor text.
    pub fn acknowledge(&mut self, stored: &Save) -> bool {
        if let Some(item) = &self.active
            && (item.branch != stored.branch
                || !(item == stored || (stored.revision == 0 && stored.message.is_empty())))
        {
            self.fail();
            return false;
        }
        self.active = None;
        if self.queued.is_empty() {
            self.quiet = false;
        }
        true
    }
    pub fn retry(&mut self) {
        self.blocked = false;
        self.quiet = false;
    }
    pub fn discard_failed(&mut self) -> Option<Save> {
        self.failed()?;
        self.blocked = false;
        self.queued.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbor_domain::Oid;
    fn edit(key: u8, revision: i64) -> Save {
        Save {
            branch: vec![key],
            base: None,
            revision,
            message: format!("Revision {revision}"),
        }
    }

    #[test]
    fn a_branch_load_waits_for_the_previous_save_and_latest_edit() {
        let mut d = Drafts::default();
        d.edit(edit(b'a', 1));
        assert!(matches!(d.begin(),Some(Request::Save(v)) if v.revision==1));
        d.load(b"b".to_vec());
        d.edit(edit(b'a', 2));
        d.edit(edit(b'a', 3));
        assert!(d.begin().is_none());
        assert!(d.acknowledge(&edit(b'a', 1)));
        assert!(matches!(d.begin(),Some(Request::Save(v)) if v.revision==3));
        assert!(d.unsaved());
        assert!(d.acknowledge(&edit(b'a', 3)));
        assert!(!d.unsaved());
        assert!(matches!(d.begin(),Some(Request::Load(v)) if v==b"b"));
    }

    #[test]
    fn failed_save_survives_branch_switch_and_retries_the_newest_revision() {
        let mut d = Drafts::default();
        d.edit(edit(b'a', 1));
        d.begin().unwrap();
        d.edit(edit(b'b', 2));
        d.edit(edit(b'a', 3));
        assert!(d.fail());
        d.load(b"c".to_vec());
        assert!(matches!(d.begin(),Some(Request::Load(v)) if v==b"c"));
        assert!(d.acknowledge(&edit(b'c', 4)));
        assert!(d.failed() == Some(&edit(b'a', 3)));
        d.edit(edit(b'a', 4));
        assert!(d.begin().is_none());
        d.retry();
        assert!(matches!(d.begin(),Some(Request::Save(v)) if v==edit(b'a',4)));
        assert!(d.acknowledge(&edit(b'a', 4)));
        assert!(matches!(d.begin(),Some(Request::Save(v)) if v.branch==b"b"));
        assert!(d.acknowledge(&edit(b'b', 2)));
        assert!(!d.unsaved());
    }

    #[test]
    fn autosave_resumes_later_and_one_bad_draft_does_not_block_the_others() {
        use std::time::Duration;
        let mut d = Drafts::default();
        d.edit(edit(b'a', 1));
        d.begin().unwrap();
        d.fail();
        assert!(!d.quiet());
        d.edit(edit(b'b', 2));
        d.resume(Duration::from_secs(30));
        assert!(d.begin().is_none());
        d.resume(Duration::ZERO);
        assert!(matches!(d.begin(),Some(Request::Save(v)) if v.branch==b"b"));
        assert!(d.acknowledge(&edit(b'b', 2)));
        assert!(matches!(d.begin(),Some(Request::Save(v)) if v.branch==b"a"));
        d.fail();
        assert!(d.quiet() && d.unsaved());
        assert!(d.failed() == Some(&edit(b'a', 1)));
        d.retry();
        assert!(!d.quiet());
        d.begin().unwrap();
        assert!(d.acknowledge(&edit(b'a', 1)) && !d.unsaved());
    }

    #[test]
    fn different_stored_text_is_a_conflict_and_opt_out_is_an_acknowledgment() {
        let mut d = Drafts::default();
        d.edit(edit(b'a', 1));
        d.begin().unwrap();
        assert!(!d.acknowledge(&edit(b'a', 2)));
        assert!(d.unsaved());
        d.edit(edit(b'b', 3));
        assert!(d.discard_failed() == Some(edit(b'a', 1)));
        assert!(d.unsaved());
        d.begin().unwrap();
        assert!(d.acknowledge(&Save {
            message: String::new(),
            ..edit(b'b', 0)
        }));
        assert!(!d.unsaved());
        assert!(!d.fail());
    }

    #[test]
    fn detached_drafts_have_distinct_keys_and_cannot_alias_named_branches() {
        let id = Oid::parse(&[b'a'; 40]).unwrap();
        let other = Oid::parse(&[b'b'; 40]).unwrap();
        let named = Head::Attached(id.full().as_bytes().to_vec(), other.clone());
        assert_eq!(
            key(&named),
            key(&Head::Unborn(id.full().as_bytes().to_vec()))
        );
        assert_ne!(key(&named), key(&Head::Detached(id.clone())));
        assert_ne!(key(&Head::Detached(id)), key(&Head::Detached(other)));
    }
}
