use super::*;
use arbor_app::operations::ProtectedFile;
use arbor_app::operations::{
    Archive, CopyAccess, PublicationCheck, RecoveryAudit, RemoteObservation, SentRef, UnrecordedRef,
};
use arbor_app::operations::{Backup, Entry, Journal, Lease, Plan};
use arbor_domain::{Head, Oid, RepoPath};
use std::io::Write;
const MIB: usize = 1024 * 1024;

fn parse_oid(value: Option<String>) -> Option<Oid> {
    value.and_then(|s| Oid::parse(s.as_bytes()))
}

impl Database {
    fn backup_location(&self, repo: &Checkout) -> Result<()> {
        check_support(&self.dir, &self.support)?;
        let support = self.dir.canonicalize()?;
        for ancestor in support.ancestors() {
            let meta = ancestor.metadata()?;
            ensure!(
                [&repo.root, &repo.git_dir, &repo.common]
                    .iter()
                    .all(|dir| !(dir.device == meta.dev() && dir.inode == meta.ino())
                        && dir.canonical != ancestor),
                "Private backups require Arbor’s data folder outside the checkout and Git metadata. Save your changes separately."
            );
        }
        Ok(())
    }

    /// This checkout first, then former ones of the same repository. Nobody
    /// else can show, use or expire what those left in Recovery.
    fn owners(&self, repo: &Checkout) -> Result<Vec<Vec<u8>>> {
        identity::observe(repo);
        let own = fingerprint(repo);
        let others: Vec<Vec<u8>> = {
            let db = self.lock()?;
            let mut stmt = db.prepare("SELECT DISTINCT checkout FROM recovery r JOIN operations o ON r.operation=o.id WHERE shared=?1 AND checkout<>?2")?;
            stmt.query_map(params![shared_key(repo).as_bytes(), own], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        // Look at the folders without holding the database.
        let gone = others.into_iter().filter(|saved| identity::gone(saved));
        Ok(std::iter::once(own).chain(gone).collect())
    }

    fn lease(&self, shared: &str) -> Result<Lease> {
        let lock = self.lock_file(&format!("{shared}.lock"))?;
        Lease::acquire(lock).map_err(|error| {
            if matches!(
                error.downcast_ref::<std::fs::TryLockError>(),
                Some(std::fs::TryLockError::WouldBlock)
            ) {
                error.context(arbor_app::operations::RepositoryBusy)
            } else {
                error.context("Could not lock this repository. Check the support folder.")
            }
        })
    }
}

// Run only after a clean audit, while holding this common directory's lease.
// A finished timestamp alone does not imply a known outcome. Retain all
// publication evidence and both sides of a saved replay, even after expiry.
fn expire_activity(db: &mut Connection, shared: &[u8]) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let last: Option<i64> = tx.query_row("SELECT max(id) FROM operations", [], |r| r.get(0))?;
    if let Some(last) = last {
        tx.execute(
            "DELETE FROM operations WHERE shared=?1
             AND finished <= unixepoch('now','-90 days')
             AND phase IN ('Applied','Fetched','Failed','Canceled')
             AND action NOT IN ('Publish','Push','Replace remote tip','Publish tag')
             AND proposed_tip IS NULL
             AND NOT EXISTS (SELECT 1 FROM recovery WHERE operation=operations.id)
             AND NOT EXISTS (SELECT 1 FROM replays WHERE operation=operations.id OR completed=operations.id)",
            [shared],
        )?;
        // INTEGER PRIMARY KEY can recycle the highest ID. Keep a single
        // anonymous floor for recovery names and receipts in other windows.
        tx.execute(
            "DELETE FROM operations WHERE shared=x'' AND phase='Expired' AND id<?",
            [last],
        )?;
        tx.execute(
            "INSERT INTO operations(id,checkout,shared,action,phase,created,finished)
             SELECT ?1,x'',x'','Expired','Expired',0,0
             WHERE NOT EXISTS(SELECT 1 FROM operations WHERE id=?1)",
            [last],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn endpoint_check(url: &str) -> [u8; 32] {
    blake3::derive_key("dev.arbor.git publication endpoint v1", url.as_bytes())
}

fn recorded_endpoint(
    db: &Connection,
    repo: &Checkout,
    id: i64,
    sent: &SentRef,
) -> Result<[u8; 32]> {
    ensure!(
        sent.bound,
        "No saved endpoint for this older receipt. Verify the remote manually."
    );
    db.query_row(
        "SELECT endpoint_check FROM operations WHERE id=?1 AND shared=?2
        AND finished IS NOT NULL AND remote_name=?3 AND destination=?4 AND previous_tip IS ?5
        AND proposed_tip=?6 AND observation_no=?7 AND observed_at IS ?8 AND observed_tip IS ?9",
        params![
            id,
            shared_key(repo).as_bytes(),
            sent.remote,
            sent.destination,
            sent.previous.as_ref().map(Oid::full),
            sent.proposed.full(),
            sent.observation.as_ref().map_or(0, |o| o.version),
            sent.observation.as_ref().map(|o| o.checked),
            sent.observation
                .as_ref()
                .and_then(|o| o.tip.as_ref())
                .map(Oid::full)
        ],
        |r| r.get(0),
    )
    .context("The publication record is unavailable or changed. Refresh Activity.")
}

impl Journal for Database {
    fn save_replay(&self, repo: &Checkout, replay: &arbor_app::replay::Replay) -> Result<()> {
        self.save_plan(repo, replay)
    }
    fn pending_replay(&self, repo: &Checkout) -> Result<Option<arbor_app::replay::Replay>> {
        self.pending_plan(repo)
    }

    fn audit(
        &self,
        repo: &Checkout,
        mut refs: arbor_app::operations::RecoveryRefs,
    ) -> Result<RecoveryAudit> {
        identity::observe(repo);
        let shared = shared_key(repo);
        let _lease = self.lease(&shared)?;
        let mut db = self.lock()?;
        let mut warnings = Vec::new();
        let mut files = std::collections::HashSet::new();
        let mut operations = std::collections::HashSet::new();
        let mut pending = Vec::new();
        {
            let mut stmt =
                db.prepare("SELECT id,finished IS NULL FROM operations WHERE shared=?")?;
            let mut rows = stmt.query([shared.as_bytes()])?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                operations.insert(id);
                if row.get::<_, bool>(1)? {
                    pending.push(id)
                }
            }
        }
        let mut stmt=db.prepare("SELECT operation,kind,locator,checksum,size,r.id FROM recovery r JOIN operations o ON r.operation=o.id WHERE o.shared=?")?;
        let mut rows = stmt.query([shared.as_bytes()])?;
        while let Some(row) = rows.next()? {
            let op: i64 = row.get(0)?;
            let name: String = row.get(2)?;
            match row.get::<_, String>(1)?.as_str() {
                "ref" => {
                    let expected =
                        Oid::parse(&row.get::<_, Vec<u8>>(3)?).context("Invalid saved object")?;
                    use arbor_app::operations::RecoveryTarget;
                    match refs.remove(name.as_bytes()) {
                        Some(RecoveryTarget::Symbolic) => warnings.push(format!(
                            "Protection #{op} is symbolic · {name} · expected a direct ref at {}",
                            expected.full()
                        )),
                        Some(RecoveryTarget::Direct(id)) if id == expected => (),
                        Some(RecoveryTarget::Direct(id)) => warnings.push(format!(
                            "Protection #{op} changed · {name} · expected {} · found {}",
                            expected.full(),
                            id.full()
                        )),
                        None => warnings.push(format!(
                            "Protection #{op} missing · {name} · expected {}",
                            expected.full()
                        )),
                    }
                }
                "file" => {
                    ensure!(
                        name.starts_with("copy-") && !name.contains('/'),
                        "Invalid protection path"
                    );
                    let size = u64::try_from(row.get::<_, i64>(4)?)?;
                    let pending = format!("{name}.removing");
                    if self.dir.join(&pending).symlink_metadata().is_ok() {
                        let copy: i64 = row.get(5)?;
                        warnings.push(format!("Interrupted removal of copy #{copy} · Operation #{op}\nUse Save Copy if verification succeeds. Keep the file ending in .removing in the support folder."));
                    } else if !fs::symlink_metadata(self.dir.join(&name))
                        .is_ok_and(|m| m.is_file() && m.nlink() == 1 && m.len() == size)
                    {
                        warnings.push(format!("Missing or damaged file protection #{op} · {name}"));
                    }
                    files.insert(name);
                }
                _ => anyhow::bail!("Unknown recovery item"),
            }
        }
        let mut unrecorded = Vec::new();
        for (raw, target) in refs {
            let display = arbor_domain::display_bytes(&raw);
            let arbor_app::operations::RecoveryTarget::Direct(id) = target else {
                warnings.push(format!(
                    "Unrecorded symbolic ref · {display} · inspect in Git"
                ));
                continue;
            };
            warnings.push(format!("Unrecorded ref · {display} · {}", id.full()));
            if let Ok(name) = String::from_utf8(raw)
                && UnrecordedRef::recognized(&name)
            {
                unrecorded.push(UnrecordedRef { name, object: id });
            }
        }
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let base = name.strip_suffix(".removing").unwrap_or(name);
            if let Some((op, suffix)) = base.strip_prefix("copy-").and_then(|s| s.split_once('-'))
                && op.parse::<i64>().is_ok_and(|id| operations.contains(&id))
                && suffix.len() == 64
                && suffix.bytes().all(|b| b.is_ascii_hexdigit())
                && !files.contains(base)
            {
                warnings.push(format!("Unrecorded file in Arbor support folder · {name}"));
            }
        }
        if !pending.is_empty() {
            db.execute("UPDATE operations SET phase='Interrupted',finished=unixepoch() WHERE shared=?1 AND finished IS NULL",[shared.as_bytes()])?;
            for id in pending {
                warnings.push(format!(
                    "Interrupted operation #{id} · check Activity and Git state before retrying"
                ));
            }
        }
        drop(rows);
        drop(stmt);
        // Retain ownership information whenever a protection might be orphaned.
        if warnings.is_empty() {
            expire_activity(&mut db, shared.as_bytes())?;
        }
        warnings.sort();
        Ok(RecoveryAudit {
            notices: warnings,
            unrecorded,
        })
    }

    fn recorded_ref(&self, repo: &Checkout, name: &str) -> Result<bool> {
        identity::observe(repo);
        Ok(self.lock()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM recovery r JOIN operations o ON r.operation=o.id
             WHERE o.shared=? AND r.kind='ref' AND r.locator=?)",
            params![shared_key(repo).as_bytes(), name],
            |row| row.get(0),
        )?)
    }

    fn publication_check(
        &self,
        repo: &Checkout,
        id: i64,
        sent: &SentRef,
        mut hosts: Vec<(String, String)>,
    ) -> Result<PublicationCheck> {
        let db = self.lock()?;
        let recorded = recorded_endpoint(&db, repo, id, sent)?;
        hosts.sort_by_key(|(name, _)| name != &sent.remote);
        let (remote,url)=hosts.into_iter().find(|(_,url)|endpoint_check(url)==recorded)
            .context("The original push address is no longer configured. Check Remotes before verifying this receipt.")?;
        Ok(PublicationCheck {
            operation: id,
            sent: sent.clone(),
            remote,
            url,
        })
    }

    fn record_observation(
        &self,
        repo: &Checkout,
        check: &PublicationCheck,
        tip: Option<Oid>,
    ) -> Result<RemoteObservation> {
        identity::observe(repo);
        let _lease = self.lease(&shared_key(repo))?;
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            recorded_endpoint(&tx, repo, check.operation, &check.sent)?
                == endpoint_check(&check.url),
            "The saved push endpoint changed."
        );
        ensure!(
            tip.as_ref()
                .is_none_or(|value| value.full().len() == check.sent.proposed.full().len()),
            "Different remote object format."
        );
        let (version,checked)=tx.query_row("UPDATE operations SET observed_tip=?1,observed_at=unixepoch(),observation_no=observation_no+1
            WHERE id=?2 RETURNING observation_no,observed_at",params![tip.as_ref().map(Oid::full),check.operation],|r|Ok((r.get(0)?,r.get(1)?)))?;
        tx.commit()?;
        Ok(RemoteObservation {
            version,
            checked,
            tip,
        })
    }
    fn publication_candidates(&self, repo: &Checkout) -> Result<Vec<(Oid, i64)>> {
        identity::observe(repo);
        let db = self.lock()?;
        let mut q=db.prepare("SELECT coalesce(proposed_tip,before_id) AS tip,max(created) FROM operations WHERE shared=? AND action IN ('Publish','Push','Replace remote tip','Publish tag') AND phase NOT IN ('Canceled','Failed') AND coalesce(proposed_tip,before_id) IS NOT NULL GROUP BY tip")?;
        q.query_map([shared_key(repo).as_bytes()], |r| {
            Ok((r.get::<_, String>(0)?, r.get(1)?))
        })?
        .map(|row| {
            let (id, when) = row?;
            let id =
                Oid::parse(id.as_bytes()).context("Invalid remote observation in Activity.")?;
            Ok((id, when))
        })
        .collect()
    }
    fn archives(&self, repo: &Checkout) -> Result<Vec<Archive>> {
        let owners = self.owners(repo)?;
        let db = self.lock()?;
        let mut stmt=db.prepare("SELECT r.id,operation,action,locator,datetime(expires,'unixepoch','localtime'),expires<=unixepoch(),kind,checksum,path,mode,restore_check,checkout FROM recovery r JOIN operations o ON r.operation=o.id WHERE shared=? ORDER BY r.id DESC")?;
        let mut rows = stmt.query([shared_key(repo).as_bytes()])?;
        let mut result = Vec::new();
        while let Some(r) = rows.next()? {
            let owner: Vec<u8> = r.get(11)?;
            if !owners.contains(&owner) {
                continue;
            }
            let elsewhere = owner != owners[0];
            let kind: String = r.get(6)?;
            let path: Option<Vec<u8>> = r.get(8)?;
            let oid = if kind == "ref" {
                Some(Oid::parse(&r.get::<_, Vec<u8>>(7)?).context("Invalid protection")?)
            } else {
                None
            };
            let locator: String = r.get(3)?;
            // Save Copy works. The path may mean another file here.
            let mut expected = r.get::<_, Option<Vec<u8>>>(10)?.filter(|_| !elsewhere);
            let mut access = CopyAccess::Ordinary;
            if kind == "file" {
                ensure!(
                    locator.starts_with("copy-") && !locator.contains('/'),
                    "Invalid recovery location"
                );
                let parked = self
                    .dir
                    .join(format!("{locator}.removing"))
                    .symlink_metadata()
                    .is_ok();
                let missing = self.dir.join(&locator).symlink_metadata().is_err();
                if missing || parked {
                    expected = None;
                    access = if missing && parked {
                        CopyAccess::ExportOnly
                    } else {
                        CopyAccess::Unavailable
                    };
                }
            }
            result.push(Archive {
                access,
                elsewhere,
                id: r.get(0)?,
                operation: r.get(1)?,
                label: r.get(2)?,
                locator,
                deadline: r.get(4)?,
                expired: r.get(5)?,
                oid,
                path: path.and_then(|p| RepoPath::new(&p)),
                mode: r.get::<_, Option<u32>>(9)?.unwrap_or(0),
                expected,
            });
        }
        Ok(result)
    }
    fn allow_copies(&self, update: Option<bool>) -> Result<bool> {
        let db = self.lock()?;
        if let Some(on) = update {
            db.execute(
                "INSERT OR REPLACE INTO settings(key,value) VALUES('copies',?)",
                [&[u8::from(on)][..]],
            )?;
        }
        let flag: Option<Vec<u8>> = db
            .query_row("SELECT value FROM settings WHERE key='copies'", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(flag.is_none_or(|f| f == [1]))
    }
    fn remove_copy(&self, repo: &Checkout, archive: &Archive) -> Result<()> {
        let owners = self.owners(repo)?;
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(oid) = &archive.oid {
            let owner = tx
                .query_row(
                    "SELECT checkout FROM operations WHERE id=?",
                    [archive.operation],
                    |r| r.get(0),
                )
                .optional()?;
            let count = tx.execute(
                "DELETE FROM recovery WHERE id=? AND operation=? AND kind='ref'
                 AND locator=? AND checksum=?",
                params![
                    archive.id,
                    archive.operation,
                    archive.locator,
                    oid.full().as_bytes()
                ],
            )?;
            ensure!(
                count == 1 && owner.is_some_and(|owner| owners.contains(&owner)),
                "Recovery record changed."
            );
        } else {
            let saved =
                copies::Saved::load(&self.support, &tx, &owners, archive.id, Some(archive))?;
            // Check the database write first. Roll it back if the file has changed.
            ensure!(
                tx.execute("DELETE FROM recovery WHERE id=?", [archive.id])? == 1,
                "Missing recovery file."
            );
            saved.remove()?;
        }
        tx.commit()?;
        Ok(())
    }
    fn record_restore(&self, id: i64, expected: &[u8]) -> Result<()> {
        self.lock()?.execute(
            "UPDATE recovery SET restore_check=? WHERE id=? AND kind='file'",
            params![expected, id],
        )?;
        Ok(())
    }
    fn begin(&self, plan: &Plan) -> Result<(i64, Lease)> {
        let repo = &plan.expected.repo;
        let shared = shared_key(repo);
        let lock = self.lease(&shared)?;
        identity::observe(repo);
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        // Owning the common-dir lease proves no Arbor command is still running.
        tx.execute("UPDATE operations SET phase='Interrupted',finished=unixepoch() WHERE shared=?1 AND finished IS NULL",[shared.as_bytes()])?;
        let branch = match &plan.expected.status.head {
            Some(Head::Attached(name, _) | Head::Unborn(name)) => Some(name.as_slice()),
            _ => None,
        };
        let before = plan
            .expected
            .status
            .head
            .as_ref()
            .and_then(Head::oid)
            .map(Oid::full);
        use arbor_app::operations::{Action, Transfer};
        let update = match &plan.action {
            Action::Transfer(p) | Action::Replace { plan: p, .. }
                if matches!(
                    p.kind,
                    Transfer::Publish | Transfer::Push | Transfer::Replace
                ) =>
            {
                Some((
                    &p.remote,
                    &p.url,
                    format!("refs/heads/{}", p.target),
                    p.previous.as_ref().map(Oid::full),
                    before,
                ))
            }
            Action::PublishTag(name, object, remote, url) => Some((
                remote,
                url,
                format!("refs/tags/{name}"),
                None,
                Some(object.full()),
            )),
            _ => None,
        };
        if let Some((_, url, dest, _, _)) = &update {
            let pending:Option<i64>=tx.query_row("SELECT id FROM operations WHERE shared=?1 AND endpoint_check=?2 AND destination=?3
                AND phase IN ('Uncertain','Interrupted') AND observed_at IS NULL ORDER BY id DESC LIMIT 1",
                params![shared.as_bytes(),endpoint_check(url),dest],|r|r.get(0)).optional()?;
            if let Some(prior) = pending {
                // Preserve the interruption marker even when this attempt is refused.
                tx.commit()?;
                anyhow::bail!(
                    "Verify operation #{prior} in Activity before sending another update to this ref. Use All Worktrees if needed."
                );
            }
        }
        tx.execute("INSERT INTO operations(checkout,shared,action,phase,branch,before_id) VALUES(?,?,?,'Validating',?,?)",
            params![fingerprint(repo),shared.as_bytes(),plan.action.title(),branch,before])?;
        let id = tx.last_insert_rowid();
        if let Some((remote, url, dest, old, Some(proposed))) = update {
            tx.execute("UPDATE operations SET remote_name=?,endpoint_check=?,destination=?,previous_tip=?,proposed_tip=? WHERE id=?",params![remote,endpoint_check(url),dest,old,proposed,id])?;
        }
        tx.commit()?;
        Ok((id, lock))
    }
    fn phase(&self, id: i64, phase: &str, after: Option<&Oid>, done: bool) -> Result<()> {
        let db = self.lock()?;
        let count=db.execute("UPDATE operations SET phase=?1,after_id=?2,finished=CASE WHEN ?3 THEN unixepoch() ELSE NULL END WHERE id=?4 AND finished IS NULL",
            params![phase,after.map(Oid::full),done,id])?;
        ensure!(count == 1, "Operation journal changed unexpectedly");
        Ok(())
    }
    fn record_refs(&self, id: i64, refs: &[(String, Oid)]) -> Result<()> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (name, oid) in refs {
            ensure!(tx.execute("INSERT INTO recovery(operation,kind,locator,checksum,expires)
                SELECT id,'ref',?2,?3,unixepoch()+2592000 FROM operations WHERE id=?1 AND finished IS NULL",
                params![id,name,oid.full().as_bytes()])?==1,"Could not record the new recovery ref. Inspect Recovery before continuing.");
        }
        tx.commit()?;
        Ok(())
    }
    fn protect(&self, repo: &Checkout, backup: Backup<'_>) -> Result<ProtectedFile> {
        identity::observe(repo);
        use rustix::fs::{Mode, OFlags, openat};
        self.backup_location(repo)?;
        ensure!(
            backup.data.len() <= 32 * MIB,
            "Recovery copy exceeds the 32 MiB file limit"
        );
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let enabled: Option<Vec<u8>> = tx
            .query_row("SELECT value FROM settings WHERE key='copies'", [], |r| {
                r.get(0)
            })
            .optional()?;
        ensure!(
            enabled.is_none_or(|f| f == [1]),
            "This action needs a private copy. Enable file backups in Recovery or preserve your changes separately."
        );
        ensure!(tx.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE id=? AND checkout=? AND finished IS NULL)",
            params![backup.operation,fingerprint(repo)], |row|row.get::<_,bool>(0))?,
            "Backup operation changed or is no longer active.");
        let used:i64=tx.query_row("SELECT COALESCE(SUM(size),0) FROM recovery JOIN operations ON operation=operations.id WHERE shared=(SELECT shared FROM operations WHERE id=?1)",[backup.operation],|r|r.get(0))?;
        ensure!(
            (0..=(256 * MIB - backup.data.len()) as i64).contains(&used),
            "Recovery storage limit reached. Save your changes before continuing."
        );
        let checksum = blake3::hash(backup.data);
        let name = copies::name(backup.operation, backup.path.bytes());
        let mut file = fs::File::from(openat(
            &self.support,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::from_raw_mode(0o600),
        )?);
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o7777 == 0o600,
            "Cannot create a private backup."
        );
        #[cfg(test)]
        if tests::stop_at("partial", &self.dir) {
            file.write_all(&backup.data[..backup.data.len() / 2])?;
            std::process::exit(72);
        }
        file.write_all(backup.data)?;
        file.sync_all()?;
        self.support.sync_all()?;
        self.backup_location(repo)?;
        let id=tx.query_row("INSERT INTO recovery(operation,kind,path,locator,size,checksum,mode,expires) VALUES(?,'file',?,?,?,?,?,unixepoch()+604800) RETURNING id",
            params![backup.operation,backup.path.bytes(),name,backup.data.len() as i64,checksum.as_bytes().as_slice(),backup.mode],|row|row.get(0))
            .context("Could not record the private backup. Preserve the Arbor support folder.")?;
        #[cfg(test)]
        if tests::stop_at("pending", &self.dir) {
            std::process::exit(73);
        }
        tx.commit()?;
        #[cfg(test)]
        if tests::stop_at("committed", &self.dir) {
            std::process::exit(74);
        }
        Ok(ProtectedFile {
            id,
            path: backup.path.clone(),
            mode: backup.mode,
            checksum: *checksum.as_bytes(),
        })
    }

    fn verify_backups(
        &self,
        repo: &Checkout,
        operation: i64,
        files: &[ProtectedFile],
        refs: &[(String, Oid)],
    ) -> Result<()> {
        if !files.is_empty() {
            self.backup_location(repo)?;
        }
        identity::observe(repo);
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        ensure!(tx.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE id=? AND checkout=? AND finished IS NULL)",
            params![operation,fingerprint(repo)], |r|r.get::<_,bool>(0))?,
            "Operation journal changed while checking backups.");
        if !refs.is_empty() {
            let mut query=tx.prepare("SELECT EXISTS(SELECT 1 FROM recovery WHERE operation=? AND kind='ref' AND locator=? AND checksum=?)")?;
            for (name, object) in refs {
                ensure!(
                    query.query_row(params![operation, name, object.full().as_bytes()], |r| {
                        r.get::<_, bool>(0)
                    })?,
                    "The recorded backup no longer matches the protected object."
                );
            }
        }
        for proof in files {
            ensure!(tx.query_row("SELECT EXISTS(SELECT 1 FROM recovery WHERE id=? AND operation=? AND path=? AND mode=? AND checksum=?)",
                params![proof.id,operation,proof.path.bytes(),proof.mode,proof.checksum],|row|row.get::<_,bool>(0))?,
                "The backup record no longer matches the approved file.");
            copies::Saved::load(&self.support, &tx, &[fingerprint(repo)], proof.id, None)?
                .verify_live()?;
        }
        tx.commit()?;
        check_support(&self.dir, &self.support)
    }
    fn read_copy(&self, repo: &Checkout, copy: i64) -> Result<Vec<u8>> {
        let owners = self.owners(repo)?;
        let db = self.lock()?;
        copies::Saved::load(&self.support, &db, &owners, copy, None)?.read()
    }
    fn save_copy(&self, repo: &Checkout, copy: i64, out: PathBuf) -> Result<()> {
        let data = self.read_copy(repo, copy)?;
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&out)?;
        let created = file.metadata()?;
        if let Err(error) = write_export(&mut file, &data) {
            // Remove only this file, never one that took its name meanwhile.
            if out
                .symlink_metadata()
                .is_ok_and(|now| (now.dev(), now.ino()) == (created.dev(), created.ino()))
            {
                let _ = fs::remove_file(&out);
            }
            return Err(error);
        }
        Ok(())
    }
    fn timeline(&self, repo: &Checkout, siblings: bool) -> Result<Vec<Entry>> {
        let shared = shared_key(repo);
        let lease = self.lease(&shared).ok();
        identity::observe(repo);
        let db = self.lock()?;
        if lease.is_some() {
            db.execute("UPDATE operations SET phase='Interrupted',finished=unixepoch() WHERE shared=?1 AND finished IS NULL",[shared.as_bytes()])?;
        }
        // Keep unresolved local outcomes and remote checks reachable
        // after ordinary rows roll off.
        let mut stmt=db.prepare("WITH recent AS (
             SELECT id FROM operations WHERE checkout=?1 OR (?2 AND shared=?3) ORDER BY id DESC LIMIT 500
        ) SELECT id,action,phase,branch,before_id,after_id,created,remote_name,destination,previous_tip,proposed_tip,checkout<>?1,
            endpoint_check IS NOT NULL,observed_at,observed_tip,observation_no,finished IS NULL FROM operations
            WHERE id IN recent OR (shared=?3 AND (?2 OR checkout=?1)
                AND phase IN ('Uncertain','Interrupted') AND observed_at IS NULL) ORDER BY id DESC")?;
        let mut rows = stmt
            .query_map(
                params![fingerprint(repo), siblings, shared.as_bytes()],
                |r| {
                    Ok(Entry {
                        unfinished: r.get(16)?,
                        dropped_stash: None,
                        replay: None,
                        sibling: r.get(11)?,
                        protections: vec![],
                        sent: if let Some(proposed) = parse_oid(r.get(10)?) {
                            Some(SentRef {
                                bound: r.get(12)?,
                                observation: match r.get::<_, Option<i64>>(13)? {
                                    Some(checked) => Some(RemoteObservation {
                                        checked,
                                        tip: parse_oid(r.get(14)?),
                                        version: r.get(15)?,
                                    }),
                                    None => None,
                                },
                                remote: r.get(7)?,
                                destination: r.get(8)?,
                                previous: parse_oid(r.get(9)?),
                                proposed,
                            })
                        } else {
                            None
                        },
                        id: r.get(0)?,
                        title: r.get(1)?,
                        phase: r.get(2)?,
                        branch: r.get(3)?,
                        before: parse_oid(r.get(4)?),
                        after: parse_oid(r.get(5)?),
                        created: r.get(6)?,
                        copies: vec![],
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut copies =
            db.prepare("SELECT id,path,kind,locator,datetime(expires,'unixepoch','localtime'),checksum FROM recovery WHERE operation=? ORDER BY id")?;
        for entry in &mut rows {
            entry.replay = super::replay::read(&db, entry.id)?;
            let mut items = copies.query([entry.id])?;
            while let Some(r) = items.next()? {
                let label = if r.get::<_, String>(2)? == "file" {
                    let path =
                        RepoPath::new(&r.get::<_, Vec<u8>>(1)?).context("Invalid recovery path")?;
                    let name = path.display();
                    entry.copies.push((r.get(0)?, path));
                    name
                } else {
                    let locator: String = r.get(3)?;
                    if !entry.sibling
                        && entry.title == "Drop stash"
                        && locator == format!("refs/arbor/recovery/{}", entry.id)
                    {
                        entry.dropped_stash = Oid::parse(&r.get::<_, Vec<u8>>(5)?);
                    }
                    locator
                };
                entry.protections.push((label, r.get(4)?));
            }
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbor_domain::FileIdentity;

    const HOME: &str = "ARBOR_TEST_COPY_EXIT_DIR";
    const PHASE: &str = "ARBOR_TEST_COPY_EXIT_PHASE";
    pub(super) fn stop_at(step: &str, dir: &Path) -> bool {
        std::env::var_os(HOME).as_deref() == Some(dir.as_os_str())
            && std::env::var(PHASE).as_deref() == Ok(step)
    }
    #[test]
    fn abrupt_exit_during_private_backup_exposes_only_committed_copies() {
        let repo = |dir: &Path| {
            let root = FileIdentity {
                device: 1,
                inode: 1,
                canonical: dir.parent().unwrap().join("atlas"),
            };
            Checkout {
                root: root.clone(),
                git_dir: root.clone(),
                common: root,
                bare: false,
            }
        };
        let path = RepoPath::new(b"old staged bytes").unwrap();
        let data = b"private\0contents";
        if let Some(child) = std::env::var_os(HOME) {
            let dir = PathBuf::from(child);
            assert_eq!(
                fs::read(dir.join("marker")).unwrap(),
                b"disposable recovery test"
            );
            let db = Database::open(&dir).unwrap();
            let checkout = repo(&dir);
            let shared = shared_key(&checkout);
            let _lease = db.lease(&shared).unwrap();
            db.lock().unwrap().execute("INSERT INTO operations(id,checkout,shared,action,phase) VALUES(1,?,?,'Stage','Protecting')",
                params![fingerprint(&checkout),shared.as_bytes()]).unwrap();
            db.protect(
                &checkout,
                Backup {
                    operation: 1,
                    path: &path,
                    mode: 0o100644,
                    data,
                },
            )
            .unwrap();
            panic!("Missed the requested exit point")
        }
        for (step, exit) in [("partial", 72), ("pending", 73), ("committed", 74)] {
            let f = arbor_fixtures::Fixture::mixed("sha256");
            let dir = f.home().join("db");
            let checkout = repo(&dir);
            let staged = f.git(&["ls-files", "--stage", "-z"]);
            fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            fs::write(dir.join("marker"), b"disposable recovery test").unwrap();
            let child=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","journal::tests::abrupt_exit_during_private_backup_exposes_only_committed_copies","--nocapture"])
                .env(HOME,&dir).env(PHASE,step).output().unwrap();
            assert_eq!(
                child.status.code(),
                Some(exit),
                "{}",
                String::from_utf8_lossy(&child.stderr)
            );
            let saved = dir.join(copies::name(1, path.bytes()));
            for pass in 0..2 {
                let db = Database::open(&dir).unwrap();
                let audit = db.audit(&checkout, Default::default()).unwrap();
                assert_eq!(
                    audit
                        .notices
                        .iter()
                        .any(|n| n.contains("Interrupted operation")),
                    pass == 0
                );
                assert_eq!(
                    audit.notices.iter().any(|n| n.contains("Unrecorded file")),
                    step != "committed"
                );
                let records = db.archives(&checkout).unwrap();
                assert_eq!(db.activity(&checkout).unwrap()[0].phase, "Interrupted");
                assert_eq!(
                    fs::read(&saved).unwrap(),
                    if step == "partial" {
                        &data[..data.len() / 2]
                    } else {
                        data
                    }
                );
                if step == "committed" {
                    assert_eq!(records.len(), 1);
                    assert_eq!(db.read_copy(&checkout, records[0].id).unwrap(), data);
                } else {
                    assert!(records.is_empty());
                    assert!(db.read_copy(&checkout, 1).is_err());
                }
            }
            assert_eq!(f.git(&["ls-files", "--stage", "-z"]), staged);
        }
    }

    #[test]
    fn unchecked_publications_stay_visible_across_paging_and_worktrees() {
        let f = arbor_fixtures::Fixture::new("sha1");
        let root = FileIdentity {
            device: 1,
            inode: 1,
            canonical: f.root.clone(),
        };
        let repo = Checkout {
            root: root.clone(),
            git_dir: root.clone(),
            common: root,
            bare: false,
        };
        let mut peer = repo.clone();
        peer.root.inode = 23;
        let store = Database::open(&f.home().join("db")).unwrap();
        let address = "https://git.example.invalid/shared/project";
        let shared = shared_key(&repo);
        {
            let db = store.lock().unwrap();
            db.execute("INSERT INTO operations(id,checkout,shared,action,phase,finished,remote_name,destination,proposed_tip,endpoint_check) VALUES(1,?1,?2,'Publish','Uncertain',unixepoch(),'origin','refs/heads/new',?3,?4)",params![fingerprint(&repo),shared.as_bytes(),"a".repeat(40),endpoint_check(address)]).unwrap();
            db.execute("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<505)
                INSERT INTO operations(checkout,shared,action,phase,finished) SELECT ?1,?2,'Stage','Applied',unixepoch() FROM n",params![fingerprint(&repo),shared.as_bytes()]).unwrap();
        }
        assert!(store.activity(&peer).unwrap().is_empty());
        let rows = store.timeline(&peer, true).unwrap();
        assert_eq!(rows.len(), 501);
        let last = rows.last().unwrap();
        assert!(last.sibling && last.id == 1);
        let sent = last.sent.as_ref().unwrap();
        let review = store
            .publication_check(&peer, 1, sent, vec![("alias".into(), address.into())])
            .unwrap();
        let absent = store.record_observation(&peer, &review, None).unwrap();
        assert!(absent.tip.is_none() && absent.checked > 0);
        assert_eq!(store.activity(&repo).unwrap().len(), 500);
        assert!(
            store
                .record_observation(&repo, &review, Some(sent.proposed.clone()))
                .is_err()
        );
        let mut newer = sent.clone();
        newer.observation = Some(absent);
        let next = store
            .publication_check(&repo, 1, &newer, vec![("origin".into(), address.into())])
            .unwrap();
        let again = store
            .record_observation(&repo, &next, Some(sent.proposed.clone()))
            .unwrap();
        assert_eq!(again.version, 2);
    }

    #[test]
    fn audit_expires_only_safe_activity_without_recycling_ids() {
        let f = arbor_fixtures::Fixture::new("sha1");
        let root = FileIdentity {
            device: 1,
            inode: 1,
            canonical: f.root.clone(),
        };
        let repo = Checkout {
            root: root.clone(),
            git_dir: root.clone(),
            common: root,
            bare: false,
        };
        let data = f.home().join("db");
        let store = Database::open(&data).unwrap();
        let insert = "INSERT INTO operations(checkout,shared,action,phase,finished)
        VALUES(?1,?2,'Stage','Applied',unixepoch('now','-91 days'))";
        let key = shared_key(&repo);
        {
            let db = store.lock().unwrap();
            for _ in 1..=13 {
                db.execute(insert, params![fingerprint(&repo), key.as_bytes()])
                    .unwrap();
            }
            db.execute_batch("UPDATE operations SET finished=unixepoch('now','-89 days') WHERE id=2;
                UPDATE operations SET phase='Uncertain' WHERE id=3;
                UPDATE operations SET phase='Paused' WHERE id=4;
                UPDATE operations SET phase='Interrupted' WHERE id=5;
                UPDATE operations SET action='Push',before_id=printf('%040d',1) WHERE id=6;
                UPDATE operations SET shared=x'77' WHERE id=7;
                INSERT INTO replays(operation,completed,base,target,result) VALUES (8,9,'a','b','c');
                UPDATE operations SET phase='Canceled' WHERE id=10;
                UPDATE operations SET proposed_tip='tip' WHERE id=11;
                INSERT INTO recovery(operation,kind,locator,expires,size) VALUES(12,'file','copy-12-test',1,0);").unwrap();
        }
        // A missing copy defers cleanup across the common directory.
        assert!(
            !store
                .audit(&repo, Default::default())
                .unwrap()
                .notices
                .is_empty()
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM operations WHERE shared=?",
                    [key.as_bytes()],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            12
        );
        fs::write(data.join("copy-12-test"), b"").unwrap();
        let stray = data.join(format!("copy-1-{}", "a".repeat(64)));
        fs::write(&stray, b"x").unwrap();
        assert!(
            !store
                .audit(&repo, Default::default())
                .unwrap()
                .notices
                .is_empty()
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM operations WHERE shared=?",
                    [key.as_bytes()],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            12
        );
        fs::rename(stray, data.join("rescued")).unwrap();
        assert!(
            store
                .audit(&repo, Default::default())
                .unwrap()
                .notices
                .is_empty()
        );
        assert_eq!(store.publication_candidates(&repo).unwrap().len(), 1);
        drop(store);
        let store = Database::open(&data).unwrap();
        {
            let db = store.lock().unwrap();
            let ids = db
                .prepare("SELECT id FROM operations WHERE phase <> 'Expired' ORDER BY id")
                .unwrap()
                .query_map([], |r| r.get::<_, i64>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(ids, [2, 3, 4, 5, 6, 7, 8, 9, 11, 12]);
            db.execute(insert, params![fingerprint(&repo), key.as_bytes()])
                .unwrap();
            assert_eq!(db.last_insert_rowid(), 14);
        }
        assert!(
            store
                .audit(&repo, Default::default())
                .unwrap()
                .notices
                .is_empty()
        );
        let marker:(i64,i64)=store.lock().unwrap().query_row("SELECT count(*),max(id) FROM operations WHERE phase='Expired' AND shared=x'' AND checkout=x''",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(marker, (1, 14));
    }
}
