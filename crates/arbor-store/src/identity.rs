//! Durable names for a checkout. Earlier schemas stored the device number,
//! which macOS reassigns after a restart or when a drive is reconnected. Saved
//! trust, drafts and recovery copies then belonged to nobody.
use super::*;
use arbor_domain::FileIdentity;
use rusqlite::{Transaction, TransactionBehavior};

/// First byte of a current fingerprint, plus one for a bare repository.
/// Older fingerprints start with the bare flag alone.
const CURRENT: u8 = 2;

/// Read the volume behind the path only while it is still the same folder.
/// Otherwise keep the device number, which cannot match a stored volume.
fn volume(folder: &FileIdentity) -> [u8; 16] {
    let same = folder
        .canonical
        .symlink_metadata()
        .is_ok_and(|m| (m.dev(), m.ino()) == (folder.device, folder.inode));
    if same && let Some(id) = arbor_volume::uuid(&folder.canonical) {
        return id;
    }
    let mut id = *b"device\0\0\0\0\0\0\0\0\0\0";
    id[8..].copy_from_slice(&folder.device.to_le_bytes());
    id
}

/// Encode all three physical directories, not just the visible path. A relocated
/// gitdir or a replaced checkout must invalidate the trust decision.
pub(super) fn fingerprint(repo: &Checkout) -> Vec<u8> {
    let mut v = vec![CURRENT + u8::from(repo.bare)];
    for folder in [&repo.root, &repo.git_dir, &repo.common] {
        v.extend(volume(folder));
        v.extend(folder.inode.to_le_bytes());
        v.extend(folder.canonical.as_os_str().as_bytes());
        v.push(0);
    }
    v
}

fn hex(volume: &[u8; 16]) -> String {
    volume.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn shared_key(repo: &Checkout) -> String {
    format!("{}-{}", hex(&volume(&repo.common)), repo.common.inode)
}

pub(super) fn open_name(folder: &FileIdentity) -> String {
    format!("open-{}-{}.lock", hex(&volume(folder)), folder.inode)
}

/// The same lock name from a saved row, when its folder may be unavailable.
pub(super) fn saved_open_name(identity: &[u8]) -> Result<String> {
    let missing = "Missing saved location identity";
    let (kind, rest) = identity.split_first().context(missing)?;
    if *kind < CURRENT {
        let (device, rest) = rest.split_first_chunk::<8>().context(missing)?;
        let inode = rest.first_chunk::<8>().context(missing)?;
        return Ok(format!(
            "open-{}-{}.lock",
            u64::from_le_bytes(*device),
            u64::from_le_bytes(*inode)
        ));
    }
    let (volume, rest) = rest.split_first_chunk::<16>().context(missing)?;
    let inode = rest.first_chunk::<8>().context(missing)?;
    Ok(format!(
        "open-{}-{}.lock",
        hex(volume),
        u64::from_le_bytes(*inode)
    ))
}

/// Device numbers of an older fingerprint for the same three folders.
fn earlier(repo: &Checkout, identity: &[u8]) -> Option<[u64; 3]> {
    let mut rest = identity.strip_prefix(&[u8::from(repo.bare)])?;
    let mut devices = [0; 3];
    for (folder, device) in [&repo.root, &repo.git_dir, &repo.common]
        .into_iter()
        .zip(&mut devices)
    {
        let (raw, tail) = rest.split_first_chunk::<8>()?;
        *device = u64::from_le_bytes(*raw);
        rest = tail
            .strip_prefix(&folder.inode.to_le_bytes())?
            .strip_prefix(folder.canonical.as_os_str().as_bytes())?
            .strip_prefix(&[0])?;
    }
    rest.is_empty().then_some(devices)
}

impl Database {
    /// Move rows saved by an earlier schema to this checkout's durable name.
    /// The path and directory numbers must match. Trust also needs the same
    /// device, since another volume can be mounted at the same path.
    pub(super) fn adopt(&self, repo: &Checkout) -> Result<()> {
        const OLD: &str =
            "SELECT identity FROM bookmarks WHERE substr(identity,1,1) IN (x'00',x'01')
            UNION SELECT checkout FROM drafts WHERE substr(checkout,1,1) IN (x'00',x'01')
            UNION SELECT checkout FROM operations WHERE substr(checkout,1,1) IN (x'00',x'01')";
        let mut conn = self.lock()?;
        let found = |db: &Connection| -> Result<Vec<(Vec<u8>, [u64; 3])>> {
            let mut query = db.prepare(OLD)?;
            let rows = query
                .query_map([], |r| r.get::<_, Vec<u8>>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows
                .into_iter()
                .filter_map(|id| earlier(repo, &id).map(|devices| (id, devices)))
                .collect())
        };
        if found(&conn)?.is_empty() {
            return Ok(());
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (old, devices) in found(&tx)? {
            move_rows(&tx, repo, &old, devices)?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn move_rows(tx: &Transaction<'_>, repo: &Checkout, old: &[u8], devices: [u64; 3]) -> Result<()> {
    let new = fingerprint(repo);
    let same = devices == [&repo.root, &repo.git_dir, &repo.common].map(|f| f.device);
    tx.execute(
        "UPDATE bookmarks SET identity=?1,trusted=trusted AND ?3 WHERE identity=?2",
        params![new, old, same],
    )?;
    // A device change could already have split one draft into several rows.
    tx.execute(
        "INSERT INTO drafts(checkout,branch,mode,revision,message,head,updated)
         SELECT ?1,branch,mode,revision,message,head,updated FROM drafts WHERE checkout=?2
         ON CONFLICT(checkout,branch,mode) DO UPDATE SET revision=excluded.revision,
         message=excluded.message,head=excluded.head,updated=excluded.updated
         WHERE excluded.revision>drafts.revision",
        params![new, old],
    )?;
    tx.execute("DELETE FROM drafts WHERE checkout=?1", [old])?;
    tx.execute(
        "UPDATE operations SET checkout=?1 WHERE checkout=?2",
        params![new, old],
    )?;
    // Linked worktrees share this key and move together.
    let shared = format!("{}-{}", devices[2], repo.common.inode);
    tx.execute(
        "UPDATE operations SET shared=?1 WHERE shared=?2",
        params![shared_key(repo).as_bytes(), shared.as_bytes()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbor_app::store::{CheckoutUse, Local, Store};

    fn old_fingerprint(repo: &Checkout, device: u64) -> Vec<u8> {
        let mut v = vec![u8::from(repo.bare)];
        for folder in [&repo.root, &repo.git_dir, &repo.common] {
            v.extend(device.to_le_bytes());
            v.extend(folder.inode.to_le_bytes());
            v.extend(folder.canonical.as_os_str().as_bytes());
            v.push(0);
        }
        v
    }

    fn checkout(path: &Path) -> Checkout {
        let canonical = path.canonicalize().unwrap();
        let meta = canonical.metadata().unwrap();
        let folder = FileIdentity {
            device: meta.dev(),
            inode: meta.ino(),
            canonical,
        };
        Checkout {
            root: folder.clone(),
            git_dir: folder.clone(),
            common: folder,
            bare: false,
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn names_ignore_the_device_number_and_never_guess_for_a_replaced_folder() {
        let f = arbor_fixtures::Fixture::new("sha1");
        let repo = checkout(&f.root);
        let id = arbor_volume::uuid(&repo.root.canonical).unwrap();
        assert_eq!(fingerprint(&repo)[1..17], id);
        assert_eq!(
            saved_open_name(&fingerprint(&repo)).unwrap(),
            open_name(&repo.root)
        );
        let mut other = repo.clone();
        other.root.inode += 1;
        // The path now holds a different folder, so its volume proves nothing.
        assert_eq!(&fingerprint(&other)[1..7], b"device");
        let old = old_fingerprint(&repo, 42);
        assert_eq!(
            saved_open_name(&old).unwrap(),
            format!("open-42-{}.lock", repo.root.inode)
        );
        assert!(saved_open_name(&old[..9]).is_err());
    }

    #[test]
    fn first_open_adopts_older_rows_once_and_trust_only_on_the_same_device() {
        for remounted in [false, true] {
            let f = arbor_fixtures::Fixture::new("sha1");
            let db = Database::open(&f.home().join("db")).unwrap();
            let repo = checkout(&f.root);
            let device = repo.root.device;
            let old = old_fingerprint(&repo, if remounted { device + 7 } else { device });
            let elsewhere = old_fingerprint(&checkout(f.home()), device);
            let shared = |device: u64| format!("{device}-{}", repo.common.inode);
            {
                let conn = db.lock().unwrap();
                let device = if remounted { device + 7 } else { device };
                conn.execute(
                    "INSERT INTO bookmarks(path,identity,trusted) VALUES(?1,?2,1)",
                    params![repo.root.canonical.as_os_str().as_bytes(), old],
                )
                .unwrap();
                for (id, revision, message) in [
                    (&old, 5, "kept"),
                    (&old_fingerprint(&repo, 99), 3, "older"),
                    (&elsewhere, 1, "other checkout"),
                ] {
                    conn.execute(
                        "INSERT INTO drafts(checkout,branch,mode,revision,message) VALUES(?1,x'01','commit',?2,?3)",
                        params![id, revision, message],
                    )
                    .unwrap();
                }
                conn.execute(
                    "INSERT INTO operations(id,checkout,shared,action,phase,finished) VALUES(1,?1,?2,'Discard changes','Applied',1),(2,x'0100',?2,'Commit','Applied',1)",
                    params![old, shared(device).as_bytes()],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO recovery(operation,kind,locator,checksum,expires) VALUES(1,'ref','refs/arbor/recovery/1',?1,1)",
                    ["a".repeat(40).as_bytes()],
                )
                .unwrap();
            }
            for _ in 0..2 {
                assert_eq!(db.trusted(&repo).unwrap(), !remounted);
                drop(db.checkout_lease(&repo, CheckoutUse::Open).unwrap());
                assert_eq!(db.draft(&repo, &[1], None).unwrap(), (5, "kept".to_owned()));
                use arbor_app::operations::Journal;
                assert_eq!(db.archives(&repo).unwrap().len(), 1);
                assert_eq!(db.timeline(&repo, true).unwrap().len(), 2);
            }
            let rows = db.library(Local::Bookmarks).unwrap();
            assert_eq!(rows[0].identity, fingerprint(&repo));
            let conn = db.lock().unwrap();
            let left: i64 = conn
                .query_row(
                    "SELECT count(*) FROM drafts WHERE checkout=?1",
                    [&elsewhere],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(left, 1);
        }
    }
}
