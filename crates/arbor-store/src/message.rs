use super::*;
use arbor_app::message::{Record, Request};
use rusqlite::TransactionBehavior;

impl Database {
    pub(super) fn reviewed_message(&self, repo: &Checkout, request: Request) -> Result<Record> {
        identity::observe(repo);
        let mut conn = self.lock()?;
        let (target, behavior) = match &request {
            Request::Load(target) => (target, TransactionBehavior::Deferred),
            Request::Save(record) | Request::Retire(record) => {
                (&record.target, TransactionBehavior::Immediate)
            }
        };
        let db = conn.transaction_with_behavior(behavior)?;
        let id = fingerprint(repo);
        let mode = target.mode();
        let enabled = drafts_enabled(&db)?;
        let empty = || Record {
            target: target.clone(),
            revision: 0,
            message: String::new(),
            enabled,
        };
        if !enabled {
            return Ok(empty());
        }
        let read = || -> Result<Record> {
            let row=db.query_row("SELECT revision,message,head FROM drafts WHERE checkout=? AND branch=? AND mode=?",
                params![id,target.branch,mode],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?))).optional()?;
            let Some((revision, message, head)) = row else {
                return Ok(empty());
            };
            ensure!(
                head.as_deref() == Some(target.tip.full()) && revision > 0,
                "Draft belongs to a different commit."
            );
            Ok(Record {
                target: target.clone(),
                revision,
                message,
                enabled,
            })
        };
        let current = read()?;
        let message = match &request {
            Request::Load(_) => return Ok(current),
            Request::Retire(old) if &current != old => return Ok(current),
            Request::Retire(_) => "",
            Request::Save(value) => {
                ensure!(
                    value.enabled && value.revision == current.revision,
                    "The saved message changed elsewhere. Copy your edits and reopen the editor."
                );
                ensure!(
                    !value.message.contains('\0'),
                    "The message contains a NUL character."
                );
                &value.message
            }
        };
        // Keep a revision even for a cleared draft, so a stale editor cannot
        // recreate an already submitted message using an old revision.
        let revision = current
            .revision
            .checked_add(1)
            .context("Draft revision limit reached.")?
            .max(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
                    .try_into()?,
            );
        db.execute("INSERT INTO drafts(checkout,branch,mode,revision,message,head) VALUES(?,?,?,?,?,?)
        ON CONFLICT(checkout,branch,mode) DO UPDATE SET revision=excluded.revision,message=excluded.message,updated=unixepoch()",
            params![id,target.branch,mode,revision,message,target.tip.full()])?;
        let stored = read()?;
        ensure!(
            stored.revision == revision && stored.message == message,
            "Draft save could not be verified."
        );
        db.commit()?;
        Ok(stored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbor_app::message::Target;
    use arbor_domain::{FileIdentity, Oid};

    #[test]
    fn reviewed_drafts_are_scoped_by_checkout_branch_and_both_tips() {
        for width in [40, 64] {
            let temp = arbor_fixtures::Fixture::new("sha1");
            let dir = temp.home().join("data");
            let db = Database::open(&dir).unwrap();
            let peer = Database::open(&dir).unwrap();
            let identity = FileIdentity {
                device: 1,
                inode: 2,
                canonical: dir.clone(),
            };
            let repo = Checkout {
                root: identity.clone(),
                common: identity.clone(),
                git_dir: identity,
                bare: false,
            };
            let id = |c: u8| Oid::parse(&vec![c; width]).unwrap();
            let target = Target {
                branch: b"topic/\xff".to_vec(),
                tip: id(b'a'),
                incoming: None,
            };
            let other = Target {
                incoming: Some(id(b'b')),
                ..target.clone()
            };
            let load = |t: &Target| peer.message(&repo, Request::Load(t.clone())).unwrap();
            let save = |mut row: Record, msg: &str| {
                row.message = msg.into();
                db.message(&repo, Request::Save(row))
            };
            let clear = |row: &Record| db.message(&repo, Request::Retire(row.clone())).unwrap();
            db.draft(&repo, &target.branch, Some((5, "ordinary".into())))
                .unwrap();
            let old = load(&target);
            let amend = save(old.clone(), "amend 🔖").unwrap();
            let merge = save(load(&other), "merge").unwrap();
            assert!(save(old, "stale").is_err());
            assert_eq!(load(&target), amend);
            assert_eq!(load(&other), merge);
            for t in [
                Target {
                    tip: id(b'd'),
                    ..target.clone()
                },
                Target {
                    incoming: Some(id(b'c')),
                    ..other.clone()
                },
                Target {
                    tip: id(b'c'),
                    ..other.clone()
                },
                Target {
                    branch: b"main".to_vec(),
                    ..target.clone()
                },
            ] {
                assert!(load(&t).message.is_empty())
            }
            let mut linked = repo.clone();
            linked.git_dir.inode += 1;
            linked.root.inode += 1;
            assert!(
                db.message(&linked, Request::Load(other.clone()))
                    .unwrap()
                    .message
                    .is_empty()
            );
            let newer = save(merge.clone(), "newer").unwrap();
            assert_eq!(clear(&merge), newer);
            assert!(clear(&newer).message.is_empty());
            assert!(save(newer, "late").is_err());
            assert_eq!(load(&target), amend);
            assert_eq!(db.draft(&repo, &target.branch, None).unwrap().1, "ordinary");
            assert!(clear(&amend).message.is_empty());
            let _saved = save(load(&other), "before privacy").unwrap();
            peer.draft_policy(Some(false)).unwrap();
            assert!(!save(amend, "private").unwrap().enabled);
            peer.draft_policy(Some(true)).unwrap();
            assert!(load(&target).message.is_empty() && load(&other).message.is_empty());
        }
    }
}
