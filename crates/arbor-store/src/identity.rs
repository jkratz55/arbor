//! Durable names for a checkout. Earlier schemas stored the device number,
//! which macOS reassigns after a restart or when a drive is reconnected. Saved
//! trust, drafts and recovery copies then belonged to nobody.
use super::*;
use arbor_domain::FileIdentity;
use rusqlite::{Transaction, TransactionBehavior};
use std::{collections::HashMap, sync::LazyLock};

/// First byte of a current fingerprint, plus one for a bare repository.
/// Older fingerprints start with the bare flag alone.
const CURRENT: u8 = 2;

/// Volumes seen by this process. A drive can be ejected while its window stays
/// open, and a draft typed then must reach the row it was loaded from.
static SEEN: LazyLock<Mutex<HashMap<FileIdentity, Seen>>> = LazyLock::new(Mutex::default);
#[derive(Clone, Copy)]
struct Seen {
    volume: Option<[u8; 16]>,
    at: std::time::Instant,
}
/// Long enough to finish one storage call after its folders were checked.
const FRESH: std::time::Duration = std::time::Duration::from_secs(2);

/// Check the folders before taking the database lock. A drive that stopped
/// responding then holds up its own window only.
pub(super) fn observe(repo: &Checkout) {
    for folder in [&repo.root, &repo.git_dir, &repo.common] {
        volume(folder);
    }
}

/// Read the volume behind the path only while it is still the same folder.
/// Otherwise use what this folder reported earlier. A folder never seen here
/// keeps its device number, which cannot match a stored volume.
fn volume(folder: &FileIdentity) -> [u8; 16] {
    let seen = || SEEN.lock().unwrap_or_else(|poison| poison.into_inner());
    let known = seen().get(folder).copied();
    let volume = if let Some(known) = known
        && known.at.elapsed() < FRESH
    {
        known.volume
    } else {
        let same = folder
            .canonical
            .symlink_metadata()
            .is_ok_and(|m| (m.dev(), m.ino()) == (folder.device, folder.inode));
        let fresh = same
            .then(|| arbor_volume::uuid(&folder.canonical))
            .flatten()
            .or(known.and_then(|known| known.volume));
        let at = std::time::Instant::now();
        seen().insert(folder.clone(), Seen { volume: fresh, at });
        fresh
    };
    volume.unwrap_or_else(|| {
        let mut id = *b"device\0\0\0\0\0\0\0\0\0\0";
        id[8..].copy_from_slice(&folder.device.to_le_bytes());
        id
    })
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

/// Whether nothing can use this saved checkout any more. Its worktree was
/// removed, or it was moved and has another name now. A checkout on a drive
/// that is not connected still has its Git directory in the repository.
pub(super) fn gone(identity: &[u8]) -> bool {
    let path = |bytes| Path::new(std::ffi::OsStr::from_bytes(bytes));
    let (root, dir, inode, volume) = if let Some((_, [root, dir, _])) = folders(identity) {
        // The device number of an older record may have changed since.
        let inode = u64::from_le_bytes(dir.inode.try_into().unwrap_or_default());
        (path(root.path), path(dir.path), inode, None)
    } else {
        let Some((CURRENT..=3, mut rest)) =
            identity.split_first().map(|(kind, rest)| (*kind, rest))
        else {
            return false;
        };
        let mut next = || {
            let (volume, tail) = rest.split_first_chunk::<16>()?;
            let (inode, tail) = tail.split_first_chunk::<8>()?;
            let end = tail.iter().position(|b| *b == 0)?;
            rest = &tail[end + 1..];
            Some((*volume, u64::from_le_bytes(*inode), path(&tail[..end])))
        };
        let (Some(root), Some((volume, inode, dir))) = (next(), next()) else {
            return false;
        };
        (root.2, dir, inode, Some(volume))
    };
    match dir.symlink_metadata() {
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        Ok(meta) if meta.ino() != inode => true,
        Ok(_)
            if volume
                .zip(arbor_volume::uuid(dir))
                .is_some_and(|(then, now)| then != now) =>
        {
            true
        }
        // The old name still leads there, as through a link or with other
        // letters. The checkout itself is saved under its real name.
        Ok(_) if dir.canonicalize().is_ok_and(|now| now != dir) => true,
        // Git notes where it moved a linked worktree, possibly relative to its
        // own folder.
        Ok(_) => fs::read(dir.join("gitdir")).is_ok_and(|now| {
            dir.join(std::ffi::OsStr::from_bytes(now.trim_ascii_end()))
                .parent()
                .and_then(|now| now.canonicalize().ok())
                .is_some_and(|now| now != root)
        }),
    }
}

struct Folder<'a> {
    device: u64,
    inode: &'a [u8],
    path: &'a [u8],
}
impl Folder<'_> {
    /// The same directory, on whichever device it was last seen.
    fn is(&self, folder: &FileIdentity) -> bool {
        self.inode == folder.inode.to_le_bytes()
            && self.path == folder.canonical.as_os_str().as_bytes()
    }
}

/// The root, Git directory and common directory of an older fingerprint.
fn folders(identity: &[u8]) -> Option<(bool, [Folder<'_>; 3])> {
    let (kind @ (0 | 1), mut rest) = identity.split_first()? else {
        return None;
    };
    let mut next = || -> Option<Folder<'_>> {
        let (device, tail) = rest.split_first_chunk::<8>()?;
        let (inode, tail) = tail.split_at_checked(8)?;
        let end = tail.iter().position(|b| *b == 0)?;
        rest = &tail[end + 1..];
        Some(Folder {
            device: u64::from_le_bytes(*device),
            inode,
            path: &tail[..end],
        })
    };
    let all = [next()?, next()?, next()?];
    rest.is_empty().then_some((*kind == 1, all))
}

impl Database {
    /// Move rows saved by an earlier schema to this checkout's durable name.
    /// The path and directory numbers must match. Trust also needs the same
    /// device, since another volume can be mounted at the same path.
    pub(super) fn adopt(&self, repo: &Checkout) -> Result<()> {
        identity::observe(repo);
        let mut conn = self.lock()?;
        if Older::find(&conn, repo)?.is_empty() {
            return Ok(());
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let older = Older::find(&tx, repo)?;
        for (identity, same_device) in &older.checkouts {
            move_checkout(&tx, repo, identity, *same_device)?;
        }
        for shared in &older.shared {
            tx.execute(
                "UPDATE operations SET shared=?1 WHERE shared=?2",
                params![shared_key(repo).as_bytes(), shared],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// Rows an earlier schema saved for this checkout, and separately for its
/// common directory. Linked worktrees share the second kind, so whichever is
/// opened first has to bring the push history along.
struct Older {
    checkouts: Vec<(Vec<u8>, bool)>,
    shared: Vec<Vec<u8>>,
}
impl Older {
    fn is_empty(&self) -> bool {
        self.checkouts.is_empty() && self.shared.is_empty()
    }

    fn find(db: &Connection, repo: &Checkout) -> Result<Self> {
        const OLD: &str =
            "SELECT identity FROM bookmarks WHERE substr(identity,1,1) IN (x'00',x'01')
            UNION SELECT checkout FROM drafts WHERE substr(checkout,1,1) IN (x'00',x'01')
            UNION SELECT checkout FROM operations WHERE substr(checkout,1,1) IN (x'00',x'01')";
        let ours = [&repo.root, &repo.git_dir, &repo.common];
        // An older shared key has no path. The current device finds it even
        // after the repository was moved. Any device a fingerprint recorded
        // for the same common directory finds it after a reconnect.
        let mut devices = std::collections::BTreeSet::from([repo.common.device]);
        let mut checkouts = Vec::new();
        let mut query = db.prepare(OLD)?;
        for identity in query.query_map([], |r| r.get::<_, Vec<u8>>(0))? {
            let identity = identity?;
            let Some((bare, saved)) = folders(&identity) else {
                continue;
            };
            if saved[2].is(&repo.common) {
                devices.insert(saved[2].device);
            }
            if bare == repo.bare && saved.iter().zip(ours).all(|(old, now)| old.is(now)) {
                let same = saved
                    .iter()
                    .zip(ours)
                    .all(|(old, now)| old.device == now.device);
                checkouts.push((identity, same));
            }
        }
        let mut known = db.prepare("SELECT EXISTS(SELECT 1 FROM operations WHERE shared=?1)")?;
        let mut shared = Vec::new();
        for device in devices {
            let key = format!("{device}-{}", repo.common.inode).into_bytes();
            if known.query_row([&key], |r| r.get(0))? {
                shared.push(key);
            }
        }
        Ok(Self { checkouts, shared })
    }
}

fn move_checkout(
    tx: &Transaction<'_>,
    repo: &Checkout,
    old: &[u8],
    same_device: bool,
) -> Result<()> {
    let new = fingerprint(repo);
    tx.execute(
        "UPDATE bookmarks SET identity=?1,trusted=trusted AND ?3 WHERE identity=?2",
        params![new, old, same_device],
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
    fn shared_history_follows_a_linked_worktree_and_a_moved_repository() {
        use arbor_app::operations::Journal;
        for moved in [false, true] {
            let f = arbor_fixtures::Fixture::new("sha1");
            let db = Database::open(&f.home().join("db")).unwrap();
            let main = checkout(&f.root);
            let device = main.common.device;
            db.lock()
                .unwrap()
                .execute(
                    "INSERT INTO operations(id,checkout,shared,action,phase,finished,remote_name,destination,proposed_tip)
                     VALUES(1,?1,?2,'Push','Uncertain',1,'origin','refs/heads/topic',?3)",
                    params![
                        old_fingerprint(&main, device),
                        format!("{device}-{}", main.common.inode).as_bytes(),
                        "a".repeat(40)
                    ],
                )
                .unwrap();
            let opened = if moved {
                let path = f.home().join("moved");
                fs::rename(&f.root, &path).unwrap();
                checkout(&path)
            } else {
                // Its own root, with the common directory of the main checkout.
                let side = f.home().join("side");
                fs::create_dir(&side).unwrap();
                Checkout {
                    common: main.common.clone(),
                    ..checkout(&side)
                }
            };
            drop(db.checkout_lease(&opened, CheckoutUse::Open).unwrap());
            assert_eq!(db.publication_candidates(&opened).unwrap().len(), 1);
            // The entry itself still belongs to the main checkout.
            assert!(
                db.timeline(&opened, false)
                    .unwrap()
                    .iter()
                    .all(|e| e.sibling)
            );
            assert_eq!(db.timeline(&opened, true).unwrap().len(), 1);
        }
    }

    #[test]
    fn a_draft_typed_while_the_folder_is_away_is_found_again() {
        let f = arbor_fixtures::Fixture::new("sha1");
        let db = Database::open(&f.home().join("db")).unwrap();
        let repo = checkout(&f.root);
        db.draft(&repo, &[1], Some((5, "before".into()))).unwrap();
        let away = f.home().join("away");
        fs::rename(&f.root, &away).unwrap();
        for replaced in [false, true] {
            if replaced {
                // Another folder at the path must not receive or lose anything.
                fs::create_dir(&f.root).unwrap();
                let other = checkout(&f.root);
                assert_eq!(db.draft(&other, &[1], None).unwrap().1, "");
            }
            let revision = 6 + i64::from(replaced);
            db.draft(&repo, &[1], Some((revision, "typed while away".into())))
                .unwrap();
        }
        fs::remove_dir(&f.root).unwrap();
        fs::rename(&away, &f.root).unwrap();
        assert_eq!(
            db.draft(&repo, &[1], None).unwrap(),
            (7, "typed while away".into())
        );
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
