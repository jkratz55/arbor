//! Independent of checkout IDs, which do not exist when setup starts.
//! Keep one temporary, versioned entry per approved physical destination.
//! Library listing reads only private storage, never the destination.
use super::*;
use arbor_app::{operations::Lease, store::SetupNotice};
use arbor_domain::FileIdentity;
use std::ffi::OsStr;

fn valid_stage(name: &[u8]) -> bool {
    name.strip_prefix(b".arbor-clone-")
        .is_some_and(|suffix| suffix.len() == 16 && suffix.iter().all(u8::is_ascii_alphanumeric))
}

const PREFIX: &str = "setup/v1/";
const REVIEW: &str =
    "This folder has a pending setup. Choose File → Review Setup before continuing.";

fn key(path: &Path) -> String {
    format!(
        "{PREFIX}{}",
        blake3::hash(path.as_os_str().as_bytes()).to_hex()
    )
}

fn value(item: &SetupNotice) -> Vec<u8> {
    let mut bytes = item.attempt.to_vec();
    bytes.push(u8::from(item.cloning));
    bytes.extend_from_slice(item.destination.as_os_str().as_bytes());
    bytes
}

fn decode(key_text: &str, data: &[u8]) -> Result<SetupNotice> {
    let Some((attempt, [kind @ (0 | 1), bytes @ ..])) = data.split_first_chunk::<16>() else {
        anyhow::bail!("Cannot read a saved setup. Preserve the support folder.");
    };
    let destination = PathBuf::from(OsString::from_vec(bytes.to_vec()));
    ensure!(
        destination.is_absolute()
            && destination.file_name().is_some()
            && !bytes.contains(&0)
            && key(&destination) == key_text,
        "Invalid saved setup destination. Preserve the support folder."
    );
    Ok(SetupNotice {
        destination,
        preparation: None,
        directory: None,
        cloning: *kind == 1,
        attempt: *attempt,
        active: false,
    })
}

// Keep v1 path records readable across development builds. The companion
// belongs to one random attempt, never to a path that could be reused.
fn saved(db: &Connection) -> Result<Vec<SetupNotice>> {
    let mut stmt = db.prepare_cached(
        "SELECT s.key,s.value,d.value FROM settings s
         LEFT JOIN settings d ON d.key='setup-directory/v1/'||hex(substr(s.value,1,16))
         WHERE s.key GLOB 'setup/v1/*' ORDER BY s.rowid",
    )?;
    let mut results = stmt.query([])?;
    let mut items = Vec::new();
    while let Some(row) = results.next()? {
        let mut item = decode(row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_blob()?)?;
        if let Some(raw) = row.get::<_, Option<Vec<u8>>>(2)? {
            let (identity, name) = raw
                .split_at_checked(16)
                .context("Incomplete setup record.")?;
            if !name.is_empty() {
                ensure!(item.cloning && valid_stage(name), "Invalid clone folder.");
                item.preparation = Some(item.destination.with_file_name(OsStr::from_bytes(name)));
            }
            let (dev, ino) = identity.split_at(8);
            item.directory = Some((
                u64::from_le_bytes(dev.try_into()?),
                u64::from_le_bytes(ino.try_into()?),
            ));
        }
        items.push(item);
    }
    Ok(items)
}

fn same_record(a: &SetupNotice, b: &SetupNotice) -> bool {
    a.attempt == b.attempt
        && a.destination == b.destination
        && a.cloning == b.cloning
        && a.directory == b.directory
        && a.preparation == b.preparation
}

const CHANGED: &str = "This setup changed. Review it again.";

// Inspect only the ancestry of a requested folder. Never hit mounted
// volumes listed in reminders or hold the database mutex across filesystem I/O.
fn ancestry(path: &Path) -> Result<Vec<(u64, u64)>> {
    let mut ids = Vec::new();
    for folder in path.ancestors() {
        let m = folder
            .symlink_metadata()
            .context("Cannot check the setup folder. Review its location.")?;
        ensure!(m.is_dir(), "Folder changed. Review its location.");
        ids.push((m.dev(), m.ino()));
    }
    Ok(ids)
}

fn require_clear(items: &[SetupNotice], path: &Path, ids: &[(u64, u64)]) -> Result<()> {
    for item in items {
        ensure!(!path.starts_with(&item.destination), REVIEW);
        ensure!(
            !item.directory.is_some_and(|id| ids.contains(&id)),
            "This folder is part of a pending setup at a different path. Choose File → Review Setup and check the moved folder."
        );
    }
    Ok(())
}

impl Database {
    fn setup_lock(&self, dest: &Path) -> Result<fs::File> {
        self.lock_file(&format!(
            "setup-{}.lock",
            blake3::hash(dest.as_os_str().as_bytes()).to_hex()
        ))
    }

    pub(super) fn start_setup(
        &self,
        destination: PathBuf,
        cloning: bool,
    ) -> Result<(SetupNotice, Lease)> {
        ensure!(
            destination.is_absolute()
                && destination.file_name().is_some()
                && !destination.as_os_str().as_bytes().contains(&0),
            "Invalid setup destination."
        );
        let lease = Lease::acquire(self.setup_lock(&destination)?)
            .context("Setup is already running for this folder. Wait for Git to finish.")?;
        let ids = match destination.symlink_metadata() {
            Ok(_) => ancestry(&destination)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                ancestry(destination.parent().context("Missing parent")?)?
            }
            Err(e) => return Err(e.into()),
        };
        let mut db = self.lock()?;
        let db = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        require_clear(&saved(&db)?, &destination, &ids)?;
        let attempt = db.query_row("SELECT randomblob(16)", [], |r| r.get(0))?;
        let item = SetupNotice {
            destination,
            preparation: None,
            directory: None,
            cloning,
            attempt,
            active: false,
        };
        let inserted = db.execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO NOTHING",
            params![key(&item.destination), value(&item)],
        )?;
        ensure!(inserted == 1, REVIEW);
        db.commit()?;
        Ok((item, lease))
    }

    pub(super) fn record_directory(
        &self,
        item: &SetupNotice,
        folder: &FileIdentity,
    ) -> Result<SetupNotice> {
        ensure!(
            item.directory.is_none() && item.preparation.is_none(),
            CHANGED
        );
        let name = if item.destination == folder.canonical {
            &[][..]
        } else {
            let name = folder.canonical.file_name().context(CHANGED)?.as_bytes();
            ensure!(
                item.cloning
                    && item.destination.parent() == folder.canonical.parent()
                    && valid_stage(name),
                CHANGED
            );
            name
        };
        let ids = ancestry(&folder.canonical)?;
        let id = (folder.device, folder.inode);
        ensure!(ids.first() == Some(&id), CHANGED);
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut pending = saved(&tx)?;
        let index = pending
            .iter()
            .position(|other| same_record(other, item))
            .context(CHANGED)?;
        pending.swap_remove(index);
        require_clear(&pending, &item.destination, &ids)?;
        let mut encoded = [id.0.to_le_bytes(), id.1.to_le_bytes()].concat();
        encoded.extend_from_slice(name);
        tx.execute(
            "INSERT INTO settings(key,value) VALUES('setup-directory/v1/'||hex(?1),?2)",
            params![item.attempt, encoded],
        )?;
        tx.commit()?;
        Ok(SetupNotice {
            preparation: (!name.is_empty()).then(|| folder.canonical.clone()),
            directory: Some(id),
            ..item.clone()
        })
    }

    pub(super) fn check_directory(&self, item: &SetupNotice, path: &Path) -> Result<PathBuf> {
        let id = item
            .directory
            .context("The folder was never recorded. Check the location manually.")?;
        let path = path.canonicalize().context(
            "Cannot find this folder. Choose Check Folder and select its current location.",
        )?;
        let m = path.symlink_metadata()?;
        ensure!(
            m.is_dir() && (m.dev(), m.ino()) == id,
            "This is a different folder. The reminder is still saved. Choose Check Folder and select the original folder in its new location."
        );
        let db = self.lock()?;
        ensure!(
            saved(&db)?.iter().any(|other| same_record(other, item)),
            CHANGED
        );
        Ok(path)
    }

    pub(super) fn read_setups(&self) -> Result<Vec<SetupNotice>> {
        let mut rows = {
            let db = self.lock()?;
            saved(&db)?
        };
        for item in &mut rows {
            let file = self.setup_lock(&item.destination)?;
            match file.try_lock() {
                Ok(()) => file.unlock()?,
                Err(fs::TryLockError::WouldBlock) => item.active = true,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(rows)
    }

    pub(super) fn clear_setup(&self, item: &SetupNotice) -> Result<()> {
        let _lease = Lease::acquire(self.setup_lock(&item.destination)?)
            .context("Git may still be running. Wait, then review setup again.")?;
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            saved(&tx)?.iter().any(|other| same_record(other, item)),
            CHANGED
        );
        tx.execute(
            "DELETE FROM settings WHERE key='setup-directory/v1/'||hex(?1)",
            [item.attempt],
        )?;
        let n = tx.execute(
            "DELETE FROM settings WHERE key=?1 AND value=?2",
            params![key(&item.destination), value(item)],
        )?;
        ensure!(n == 1, CHANGED);
        tx.commit()?;
        Ok(())
    }

    pub(super) fn require_setup_clear(&self, folder: &FileIdentity) -> Result<()> {
        let items = {
            let db = self.lock()?;
            saved(&db)?
        };
        if items.is_empty() {
            return Ok(());
        }
        let ids = ancestry(&folder.canonical)?;
        ensure!(ids.first() == Some(&(folder.device, folder.inode)), CHANGED);
        require_clear(&items, &folder.canonical, &ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_dismissal_cannot_clear_a_later_attempt_or_change_files() {
        let f = arbor_fixtures::Fixture::new("sha1");
        let db = || Database::open(&f.home().join("data")).unwrap();
        let home = f.home().canonicalize().unwrap();
        let raw = home.join(OsString::from_vec(b"old-\xff\npath".to_vec()));
        let (unusual, guard) = db().begin_setup(raw, false).unwrap();
        drop(guard);
        assert_eq!(
            db().setup_notices().unwrap(),
            std::slice::from_ref(&unusual)
        );
        db().dismiss_setup(&unusual).unwrap();
        let dest = home.join("New project");
        let (original, guard) = db().begin_setup(dest.clone(), true).unwrap();
        assert!(db().setup_notices().unwrap()[0].active);
        drop(guard);
        assert_eq!(vec![original.clone()], db().setup_notices().unwrap());
        assert!(!dest.exists());
        db().dismiss_setup(&original).unwrap();
        let (fresh, guard) = db().begin_setup(dest.clone(), true).unwrap();
        drop(guard);
        assert_ne!(fresh.attempt, original.attempt);
        assert!(db().dismiss_setup(&original).is_err());
        assert_eq!(db().setup_notices().unwrap(), std::slice::from_ref(&fresh));
        fs::write(&dest, "unrelated replacement").unwrap();
        db().dismiss_setup(&fresh).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"unrelated replacement");
    }
}
