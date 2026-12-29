#![forbid(unsafe_code)]
#![cfg(unix)]
use anyhow::{Context, Result, ensure};
use arbor_app::store::{Bookmark, Local, Store};
use arbor_domain::Checkout;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    ffi::OsString,
    fs,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::Mutex,
};

mod copies;
mod identity;
use identity::{fingerprint, open_name, saved_open_name, shared_key};
mod journal;
mod message;
mod replay;
mod setup;
pub struct Database {
    dir: PathBuf,
    support: fs::File,
    conn: Mutex<Connection>,
}
const SCHEMA: i64 = 7;
const MIGRATION: &str = include_str!("001.sql");

impl Database {
    pub fn standard() -> Result<Self> {
        let root = PathBuf::from(std::env::var_os("HOME").context("No home directory")?);
        Self::open(&root.join("Library/Application Support/Arbor"))
    }
    pub fn open(dir: &Path) -> Result<Self> {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)?;
        let metadata = dir.symlink_metadata()?;
        ensure!(
            metadata.is_dir() && metadata.permissions().mode() & 0o077 == 0,
            "Arbor data folder must be private"
        );
        // Serialize first launch, schema checks and upgrade across processes.
        // A crash releases the advisory lock without a stale lock-file policy.
        let guard = fs::File::from(rustix::fs::open(
            dir,
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?);
        check_support(dir, &guard)?;
        let started = std::time::Instant::now();
        loop {
            match guard.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if started.elapsed().as_secs() < 2 => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(e) => {
                    return Err(e).context(
                        "Another process may be opening Arbor data. Try again after it finishes.",
                    );
                }
            }
        }
        let file = dir.join("Arbor.sqlite");
        match fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&file)
        {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let meta = file.symlink_metadata()?;
                ensure!(
                    meta.is_file() && meta.nlink() == 1 && meta.permissions().mode() & 0o077 == 0,
                    "Unsafe database permissions"
                );
            }
            Err(e) => return Err(e.into()),
        }
        let mut db = Connection::open(&file)?;
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(
            version <= SCHEMA,
            "This database needs a newer Arbor. Existing data has been preserved."
        );
        ensure!(
            db.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
            "Arbor database integrity check failed"
        );
        if version < SCHEMA {
            if file.metadata()?.len() > 0 {
                backup_database(&db, dir, version)?;
            }
            let mut migration = if version == 0 {
                MIGRATION.to_owned()
            } else {
                String::new()
            };
            if version < 2 {
                migration.push_str(include_str!("002.sql"));
            }
            if version < 3 {
                migration.push_str(include_str!("003.sql"));
            }
            if version < 4 {
                migration.push_str(include_str!("004.sql"));
            }
            if version < 5 {
                migration.push_str(include_str!("005.sql"));
            }
            if version < 6 {
                migration.push_str(include_str!("006.sql"));
            }
            migration.push_str(include_str!("007.sql"));
            migrate(&mut db, &migration)?;
        }
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
        )?;
        guard.unlock()?;
        Ok(Self {
            dir: dir.to_owned(),
            support: guard,
            conn: Mutex::new(db),
        })
    }
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        check_support(&self.dir, &self.support)?;
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Local data store unavailable"))
    }
}
fn check_support(path: &Path, pinned: &fs::File) -> Result<()> {
    let expected = pinned.metadata()?;
    let actual = path
        .symlink_metadata()
        .context("Arbor data folder unavailable. Reopen Arbor.")?;
    ensure!(
        actual.is_dir()
            && actual.mode() & 0o077 == 0
            && actual.dev() == expected.dev()
            && actual.ino() == expected.ino(),
        "Arbor data folder changed or is no longer private. Check its location and permissions before reopening Arbor."
    );
    Ok(())
}

fn backup_database(db: &Connection, dir: &Path, version: i64) -> Result<()> {
    // An interrupted VACUUM may have left an incomplete file. Never reuse,
    // truncate or remove a prior attempt, even if it looks empty.
    for attempt in 0..1000 {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!("-{attempt}")
        };
        let name = format!("before-{SCHEMA}{suffix}.sqlite");
        let path = dir.join(&name);
        if ["-wal", "-shm", "-journal"]
            .iter()
            .any(|ext| dir.join(format!("{name}{ext}")).symlink_metadata().is_ok())
        {
            continue;
        }
        let output = match fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        db.execute(
            "VACUUM INTO ?1",
            [path.to_str().context("Invalid backup path")?],
        )?;
        output.sync_all()?;
        let copy = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        ensure!(
            copy.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == version
                && copy.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
            "The private database backup failed verification. Upgrade stopped."
        );
        fs::File::open(dir)?.sync_all()?;
        return Ok(());
    }
    anyhow::bail!("Too many previous backup attempts. Check Arbor’s private data directory.")
}
fn migrate(conn: &mut Connection, sql: &str) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute_batch(sql)?;
    tx.pragma_update(None, "user_version", SCHEMA)?;
    #[cfg(test)]
    if std::env::var_os("ARBOR_TEST_STOP_BEFORE_MIGRATION_COMMIT").is_some() {
        std::process::exit(83);
    }
    tx.commit()?;
    Ok(())
}

fn drafts_enabled(db: &Connection) -> Result<bool> {
    let flag: Option<Vec<u8>> = db
        .query_row("SELECT value FROM settings WHERE key='drafts'", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(flag.is_none_or(|v| v == [1]))
}
impl Database {
    /// Keep one inode per name. Removing a lock file while another instance
    /// still holds an old descriptor would split the lock domain.
    fn lock_file(&self, name: &str) -> Result<fs::File> {
        use rustix::fs::{Mode, OFlags, openat};
        check_support(&self.dir, &self.support)?;
        let file = fs::File::from(openat(
            &self.support,
            name,
            OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::from_raw_mode(0o600),
        )?);
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() == 0 && meta.nlink() == 1 && meta.mode() & 0o077 == 0,
            "Unsafe Arbor lock file."
        );
        Ok(file)
    }
}
fn read_bookmarks(db: &Connection) -> Result<Vec<Bookmark>> {
    let mut stmt = db.prepare(
            "SELECT path,pinned,trusted,opened,(SELECT value FROM settings WHERE key='last-head/'||hex(bookmarks.path)),identity FROM bookmarks ORDER BY pinned DESC,opened DESC,rowid DESC",
        )?;
    let rows = stmt.query_map([], |r| {
        Ok(Bookmark {
            identity: r.get(5)?,
            path: PathBuf::from(OsString::from_vec(r.get(0)?)),
            pinned: r.get(1)?,
            trusted: r.get(2)?,
            opened: r.get(3)?,
            last_head: r
                .get::<_, Option<Vec<u8>>>(4)?
                .and_then(|v| String::from_utf8(v).ok()),
        })
    })?;
    let items = rows.collect::<Result<_, _>>()?;
    drop(stmt);
    Ok(items)
}
/// Some network shares refuse the full sync that macOS asks for. An ordinary
/// one still reports a disk that is full.
fn write_export(file: &mut fs::File, bytes: &[u8]) -> Result<()> {
    use rustix::io::Errno;
    use std::io::Write;
    file.write_all(bytes)?;
    if let Err(error) = file.sync_all() {
        let code = error.raw_os_error();
        let unsupported = [Errno::NOTSUP, Errno::INVAL, Errno::NOTTY];
        if !unsupported.iter().any(|n| Some(n.raw_os_error()) == code) {
            return Err(error.into());
        }
        match rustix::fs::fsync(&*file) {
            Err(e) if !unsupported.contains(&e) => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

impl Store for Database {
    fn begin_setup(
        &self,
        destination: PathBuf,
        cloning: bool,
    ) -> Result<(arbor_app::store::SetupNotice, arbor_app::operations::Lease)> {
        self.start_setup(destination, cloning)
    }
    fn bind_setup(
        &self,
        notice: &arbor_app::store::SetupNotice,
        folder: &arbor_domain::FileIdentity,
    ) -> Result<arbor_app::store::SetupNotice> {
        self.record_directory(notice, folder)
    }
    fn verify_setup(
        &self,
        notice: &arbor_app::store::SetupNotice,
        candidate: &Path,
    ) -> Result<PathBuf> {
        self.check_directory(notice, candidate)
    }
    fn setup_notices(&self) -> Result<Vec<arbor_app::store::SetupNotice>> {
        self.read_setups()
    }
    fn dismiss_setup(&self, notice: &arbor_app::store::SetupNotice) -> Result<()> {
        self.clear_setup(notice)
    }
    fn check_setup(&self, destination: &arbor_domain::FileIdentity) -> Result<()> {
        self.require_setup_clear(destination)
    }

    fn checkout_lease(
        &self,
        repo: &Checkout,
        usage: arbor_app::store::CheckoutUse,
    ) -> Result<arbor_app::operations::Lease> {
        use arbor_app::{operations::Lease, store::CheckoutUse};
        self.check_setup(&repo.root)?;
        let file = self.lock_file(&open_name(&repo.root))?;
        match usage {
            CheckoutUse::Open => {
                let lease = Lease::shared(file)
                    .context("This worktree is being removed. Refresh the worktree list.")?;
                self.adopt(repo)?;
                Ok(lease)
            }
            CheckoutUse::Remove => Lease::acquire(file)
                .context("This worktree is open in Arbor. Close its windows before removing it."),
        }
    }
    fn export_bytes(&self, repo: &Checkout, path: PathBuf, bytes: &[u8]) -> Result<()> {
        use rustix::fs::{Mode, OFlags, open, openat};
        let folder = path
            .parent()
            .context("Select an output folder.")?
            .canonicalize()?;
        ensure!(
            [
                &repo.git_dir.canonical,
                &repo.common.canonical,
                &repo.root.canonical,
                &self.dir
            ]
            .iter()
            .all(|d| !folder.starts_with(d))
                && !folder
                    .components()
                    .any(|c| c.as_os_str().as_bytes().eq_ignore_ascii_case(b".git")),
            "Save outside this checkout, Git metadata and Arbor’s support folder."
        );
        let directory = fs::File::from(open(
            &folder,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?);
        let support = self.support.metadata()?;
        for parent in folder.ancestors() {
            let meta = parent.metadata()?;
            ensure!(
                (meta.dev(), meta.ino()) != (support.dev(), support.ino())
                    && [&repo.root, &repo.git_dir, &repo.common].iter().all(|id| (
                        meta.dev(),
                        meta.ino()
                    ) != (
                        id.device, id.inode
                    )),
                "Select a folder outside the checkout and Arbor data."
            );
        }
        let current = folder.metadata()?;
        let opened = directory.metadata()?;
        ensure!(
            (current.dev(), current.ino()) == (opened.dev(), opened.ino()),
            "Destination changed. Choose the folder again."
        );
        let name = path.file_name().context("Enter a new file name.")?;
        let mut file = fs::File::from(
            openat(
                &directory,
                name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            )
            .context("Choose an unused destination.")?,
        );
        // A USB drive may keep no permissions. The user chose that place.
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.nlink() == 1,
            "Cannot create the export here. Choose another folder."
        );
        if let Err(error) = write_export(&mut file, bytes) {
            // Never leave something that looks like a saved copy.
            let _ = rustix::fs::unlinkat(&directory, name, rustix::fs::AtFlags::empty());
            return Err(error);
        }
        let _ = directory.sync_all();
        Ok(())
    }
    fn draft_policy(&self, change: Option<bool>) -> Result<bool> {
        let mut db = self.lock()?;
        if let Some(allow) = change {
            let tx = db.transaction()?;
            tx.execute(
                "INSERT OR REPLACE INTO settings(key,value) VALUES('drafts',?)",
                [&[u8::from(allow)][..]],
            )?;
            if !allow {
                tx.execute("DELETE FROM drafts", [])?;
            }
            tx.commit()?;
        }
        drafts_enabled(&db)
    }
    fn message(
        &self,
        repo: &Checkout,
        request: arbor_app::message::Request,
    ) -> Result<arbor_app::message::Record> {
        self.reviewed_message(repo, request)
    }
    fn commit_draft(
        &self,
        repo: &Checkout,
        request: arbor_app::drafts::Request,
    ) -> Result<arbor_app::drafts::Save> {
        use arbor_app::drafts::{Request, Save};
        identity::observe(repo);
        // Read the privacy policy, update and acknowledge in one transaction.
        // A second process disabling drafts must not race a late writer.
        let mut conn = self.lock()?;
        let db = conn.transaction_with_behavior(match &request {
            Request::Load(_) => rusqlite::TransactionBehavior::Deferred,
            Request::Save(_) => rusqlite::TransactionBehavior::Immediate,
        })?;
        let branch = match &request {
            Request::Load(branch) => branch,
            Request::Save(item) => &item.branch,
        };
        let empty = || Save {
            branch: branch.clone(),
            base: None,
            revision: 0,
            message: String::new(),
        };
        if !drafts_enabled(&db)? {
            return Ok(empty());
        }
        let id = fingerprint(repo);
        if let Request::Save(item) = &request {
            db.execute("INSERT INTO drafts(checkout,branch,mode,revision,message,head) VALUES(?,?,'commit',?,?,?)
                ON CONFLICT(checkout,branch,mode) DO UPDATE SET revision=excluded.revision,message=excluded.message,head=excluded.head,updated=unixepoch() WHERE excluded.revision>drafts.revision",
                params![id,branch,item.revision,item.message,item.base])?;
        }
        let result = db.query_row("SELECT revision,message,head FROM drafts WHERE checkout=? AND branch=? AND mode='commit'",params![id,branch],
            |r|Ok(Save{branch:branch.clone(),revision:r.get(0)?,message:r.get(1)?,base:r.get(2)?})).optional()?;
        if let Request::Save(item) = &request {
            anyhow::ensure!(
                item.revision > 0 && result.is_some(),
                "Draft was not stored."
            );
        }
        db.commit()?;
        Ok(result.unwrap_or_else(empty))
    }
    fn trusted(&self, repo: &Checkout) -> Result<bool> {
        self.adopt(repo)?;
        identity::observe(repo);
        let db = self.lock()?;
        Ok(db
            .query_row(
                "SELECT trusted FROM bookmarks WHERE path=?1 AND identity=?2",
                params![
                    repo.root.canonical.as_os_str().as_bytes(),
                    fingerprint(repo)
                ],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }
    fn library(&self, action: Local) -> Result<Vec<Bookmark>> {
        if let Local::Remember(repo, _) | Local::Relocate(_, repo, _) = &action {
            identity::observe(repo);
        }
        let mut conn = self.lock()?;
        let db = conn.transaction()?;
        // Keep all exclusive checkout leases until after the commit. A missed
        // guard rolls back the entire reviewed set, including last-head values.
        let mut leases = Vec::new();
        match action {
            Local::Bookmarks => {}
            Local::Privacy(action) => {
                use arbor_app::store::PrivacyEdit;
                let targets = match &action {
                    PrivacyEdit::Inspect => &[][..],
                    PrivacyEdit::Revoke(b) | PrivacyEdit::Forget(b) => std::slice::from_ref(b),
                    PrivacyEdit::ClearRecents(rows) => {
                        ensure!(!rows.is_empty(), "No recent repositories selected.");
                        rows.as_slice()
                    }
                };
                if !targets.is_empty() {
                    let rows = read_bookmarks(&db)?;
                    let known: std::collections::HashMap<_, _> =
                        rows.iter().map(|row| (&row.path, row)).collect();
                    for b in targets {
                        ensure!(
                            known.get(&b.path) == Some(&b)
                                && match &action {
                                    PrivacyEdit::ClearRecents(_) => !b.pinned,
                                    PrivacyEdit::Revoke(_) => b.trusted,
                                    PrivacyEdit::Forget(_) => true,
                                    PrivacyEdit::Inspect => false,
                                },
                            "Saved repositories changed. Refresh Privacy and review again."
                        );
                        let lock = self.lock_file(&saved_open_name(&b.identity)?)?;
                        leases.push(arbor_app::operations::Lease::acquire(lock).context(
                            "A repository in this list is open. Close its windows and retry.",
                        )?);
                        let path = b.path.as_os_str().as_bytes();
                        if !matches!(&action, PrivacyEdit::Revoke(_)) {
                            ensure!(
                                db.execute(
                                    "DELETE FROM bookmarks WHERE path=?1 AND pinned=?2",
                                    params![path, b.pinned]
                                )? == 1,
                                "Duplicate or missing bookmark."
                            );
                            db.execute(
                                "DELETE FROM settings WHERE key='last-head/'||hex(?1)",
                                [path],
                            )?;
                        } else {
                            ensure!(
                                db.execute(
                                    "UPDATE bookmarks SET trusted=0 WHERE path=?1 AND trusted=1",
                                    [path]
                                )? == 1,
                                "No saved trust."
                            );
                        }
                    }
                }
            }
            Local::LastHead(repo, name) => {
                db.execute("INSERT OR REPLACE INTO settings(key,value) SELECT 'last-head/'||hex(path),?3 FROM bookmarks WHERE path=?1 AND identity=?2",
                params![repo.root.canonical.as_os_str().as_bytes(),fingerprint(&repo),name.as_bytes()])?;
            }
            Local::Relocate(old, repo, trust) => {
                ensure!(
                    !old.try_exists()?,
                    "The old folder is back. Refresh the library."
                );
                ensure!(db.execute("UPDATE bookmarks SET path=?2,identity=?3,trusted=?4,opened=unixepoch() WHERE path=?1",
                    params![old.as_os_str().as_bytes(),repo.root.canonical.as_os_str().as_bytes(),fingerprint(&repo),trust])?==1,"The bookmark changed.");
                db.execute(
                    "DELETE FROM settings WHERE key='last-head/'||hex(?1)",
                    [old.as_os_str().as_bytes()],
                )?;
            }
            Local::Remember(repo, trust) => {
                db.execute("DELETE FROM settings WHERE key='last-head/'||hex(?1) AND EXISTS (SELECT 1 FROM bookmarks WHERE path=?1 AND identity<>?2)",params![repo.root.canonical.as_os_str().as_bytes(),fingerprint(&repo)])?;
                db.execute("INSERT INTO bookmarks(path,identity,trusted) VALUES (?1,?2,?3)
                    ON CONFLICT(path) DO UPDATE SET identity=excluded.identity,trusted=excluded.trusted,opened=unixepoch()",
                    params![repo.root.canonical.as_os_str().as_bytes(),fingerprint(&repo),trust])?;
            }
            Local::TogglePin(path) => {
                db.execute(
                    "UPDATE bookmarks SET pinned=NOT pinned WHERE path=?1",
                    [path.as_os_str().as_bytes()],
                )?;
            }
        }
        let items = read_bookmarks(&db)?;
        db.commit()?;
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbor_domain::FileIdentity;
    use arbor_fixtures::Fixture;
    use std::sync::Arc;
    #[test]
    fn draft_base_survives_stale_writes_and_privacy_blocks_other_connections() {
        use arbor_app::drafts::{Request, Save};
        let f = Fixture::new("sha256");
        let root = FileIdentity {
            device: 1,
            inode: 1,
            canonical: f.root.canonicalize().unwrap(),
        };
        let repo = Checkout {
            root: root.clone(),
            git_dir: root.clone(),
            common: root,
            bare: false,
        };
        let dir = f.home().join("db");
        let db = Database::open(&dir).unwrap();
        let peer = Database::open(&dir).unwrap();
        let record = Save {
            branch: b"\0detached".to_vec(),
            revision: 8,
            message: "Keep this 🔖".into(),
            base: Some("a".repeat(64)),
        };
        let save = |item| db.commit_draft(&repo, Request::Save(item));
        assert_eq!(save(record.clone()).unwrap(), record);
        assert_eq!(
            save(Save {
                revision: 7,
                base: Some("unborn".into()),
                message: String::new(),
                ..record.clone()
            })
            .unwrap(),
            record
        );
        let read = || {
            peer.commit_draft(&repo, Request::Load(record.branch.clone()))
                .unwrap()
        };
        assert_eq!(read(), record);
        peer.draft_policy(Some(false)).unwrap();
        assert_eq!(save(record.clone()).unwrap().revision, 0);
        peer.draft_policy(Some(true)).unwrap();
        assert!(read().message.is_empty());
        db.lock().unwrap().execute_batch("CREATE TRIGGER ignore_save BEFORE INSERT ON drafts BEGIN SELECT RAISE(IGNORE); END;").unwrap();
        assert!(save(record.clone()).is_err());
    }
    #[test]
    fn full_sqlite_and_copy_quota_preserve_existing_data() {
        use arbor_app::operations::{Backup, Journal};
        use arbor_domain::RepoPath;
        let f = Fixture::new("sha1");
        let root = FileIdentity {
            device: 1,
            inode: 1,
            canonical: f.root.canonicalize().unwrap(),
        };
        let repo = Checkout {
            root: root.clone(),
            git_dir: root.clone(),
            common: root,
            bare: false,
        };
        let dir = f.home().join("db");
        let db = Database::open(&dir).unwrap();
        db.draft(&repo, b"draft", Some((7, "last durable text".into())))
            .unwrap();
        {
            let conn = db.lock().unwrap();
            let pages: i64 = conn
                .query_row("PRAGMA page_count", [], |r| r.get(0))
                .unwrap();
            let cap: i64 = conn
                .query_row(&format!("PRAGMA max_page_count={pages}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(cap, pages);
        }
        let error = db
            .draft(&repo, b"draft", Some((8, "a".repeat(1_000_000))))
            .unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<rusqlite::Error>()
                .unwrap()
                .sqlite_error_code(),
            Some(rusqlite::ErrorCode::DiskFull)
        );
        drop(db);
        let db = Database::open(&dir).unwrap();
        assert_eq!(
            db.draft(&repo, b"draft", None).unwrap(),
            (7, "last durable text".into())
        );
        {
            let conn = db.lock().unwrap();
            conn.execute("INSERT INTO operations(checkout,shared,action,phase) VALUES(?,x'01','Discard','Protecting')",[fingerprint(&repo)]).unwrap();
        }
        let first = RepoPath::new(b"saved").unwrap();
        let copy = db
            .protect(
                &repo,
                Backup {
                    operation: 1,
                    path: &first,
                    mode: 0o100644,
                    data: b"durable",
                },
            )
            .unwrap();
        // Simulate the rest of a full quota without creating 256 MiB on disk.
        db.lock().unwrap().execute("INSERT INTO recovery(operation,kind,path,locator,expires,size) VALUES(1,'file',x'01','unavailable',unixepoch()+60,256*1024*1024-7)",[]).unwrap();
        let next = RepoPath::new(b"blocked").unwrap();
        let err = db
            .protect(
                &repo,
                Backup {
                    operation: 1,
                    path: &next,
                    mode: 0o100644,
                    data: b"x",
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("storage limit"));
        assert_eq!(db.read_copy(&repo, copy.id).unwrap(), b"durable");
        assert_eq!(
            fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .filter(|f| f.file_name().to_string_lossy().starts_with("copy-"))
                .count(),
            1
        );
    }

    #[test]
    fn resolution_export_is_private_exclusive_and_outside_checkout() {
        let f = Fixture::new("sha1");
        let root = FileIdentity {
            device: 1,
            inode: 1,
            canonical: f.root.canonicalize().unwrap(),
        };
        let repo = Checkout {
            root: root.clone(),
            git_dir: root.clone(),
            common: root,
            bare: false,
        };
        let db = Database::open(&f.home().join("db")).unwrap();
        let p = f.home().join("draft");
        db.export_draft(&repo, p.clone(), "a\nb\n").unwrap();
        assert!(db.export_draft(&repo, p.clone(), "overwritten").is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "a\nb\n");
        assert_eq!(p.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(db.export_draft(&repo, f.root.join("draft"), "bad").is_err());
        std::os::unix::fs::symlink(&f.root, f.home().join("link")).unwrap();
        assert!(
            db.export_draft(&repo, f.home().join("link/draft"), "bad")
                .is_err()
        );
        assert!(!f.root.join("draft").exists());
    }
    #[test]
    fn lease_release_does_not_depend_on_duplicate_descriptor_lifetime() {
        use arbor_app::operations::Lease;
        let f = Fixture::new("sha1");
        let path = f.home().join("lock");
        fs::write(&path, []).unwrap();
        let open = || {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap()
        };
        let first = open();
        let inherited = first.try_clone().unwrap();
        let lock = Lease::acquire(first).unwrap();
        assert!(Lease::acquire(open()).is_err());
        drop(lock);
        let second = Lease::acquire(open()).unwrap();
        drop(inherited);
        assert!(Lease::acquire(open()).is_err());
        drop(second);
    }
    #[test]
    fn reviewed_recents_protect_pin_lease_identity_and_unrelated_data() {
        use arbor_app::store::{CheckoutUse, PrivacyEdit};
        let f = Fixture::new("sha256");
        let dir = f.home().join("db");
        let db = Database::open(&dir).unwrap();
        let peer = Database::open(&dir).unwrap();
        let repo = |name: &str, inode| {
            let folder = FileIdentity {
                device: 4,
                inode,
                canonical: f.root.join(name),
            };
            Arc::new(Checkout {
                root: folder.clone(),
                git_dir: folder.clone(),
                common: folder,
                bare: false,
            })
        };
        let a = repo("a", 4);
        let b = repo("b", 5);
        let c = repo("c", 6);
        let saved = |r: &Arc<Checkout>| {
            db.library(Local::Remember(r.clone(), true)).unwrap();
            db.library(Local::LastHead(r.clone(), "topic".into()))
                .unwrap()
                .into_iter()
                .find(|row| row.path == r.root.canonical)
                .unwrap()
        };
        let one = saved(&a);
        let two = saved(&b);
        let clear = |rows| db.library(Local::Privacy(PrivacyEdit::ClearRecents(rows)));
        let revoke = |row| db.library(Local::Privacy(PrivacyEdit::Revoke(row)));
        let inspect = || db.library(Local::Privacy(PrivacyEdit::Inspect)).unwrap();
        let opened = peer.checkout_lease(&b, CheckoutUse::Open).unwrap();
        assert!(clear(vec![one.clone(), two.clone()]).is_err());
        assert!(revoke(two.clone()).is_err());
        assert!(
            db.library(Local::Privacy(PrivacyEdit::Forget(two.clone())))
                .is_err()
        );
        assert!(inspect().contains(&one));
        drop(opened);
        let pin = peer
            .library(Local::TogglePin(b.root.canonical.clone()))
            .unwrap()[0]
            .clone();
        assert!(clear(vec![one.clone(), two.clone()]).is_err());
        assert!(clear(vec![pin.clone()]).is_err());
        assert!(inspect().contains(&one));
        revoke(pin).unwrap();
        assert!(!peer.trusted(&b).unwrap());
        assert!(inspect()[0].pinned);
        let fresh = saved(&repo("a", 8));
        assert!(clear(vec![one]).is_err());
        assert!(inspect().contains(&fresh));
        let extra = saved(&c);
        db.draft(&repo("a", 8), b"topic", Some((7, "kept".into())))
            .unwrap();
        let after = clear(vec![fresh]).unwrap();
        assert!(after.contains(&extra) && after.len() == 2);
        assert_eq!(
            db.draft(&repo("a", 8), b"topic", None).unwrap(),
            (7, "kept".into())
        );
        let rows = db.library(Local::Remember(repo("a", 8), false)).unwrap();
        assert!(
            rows.iter()
                .find(|r| r.path == a.root.canonical)
                .unwrap()
                .last_head
                .is_none()
        );
        assert!(!db.trusted(&repo("a", 8)).unwrap());
    }
    #[test]
    fn relocate_keeps_pin_and_rechecks_identity_without_trust_or_metadata_transfer() {
        let f = Fixture::new("sha1");
        let db = Database::open(&f.home().join("db")).unwrap();
        let folder = FileIdentity {
            device: 1,
            inode: 7,
            canonical: f.root.clone(),
        };
        let repo = Arc::new(Checkout {
            root: folder.clone(),
            git_dir: folder.clone(),
            common: folder,
            bare: false,
        });
        db.library(Local::Remember(repo.clone(), true)).unwrap();
        db.library(Local::TogglePin(f.root.clone())).unwrap();
        let rows = db
            .library(Local::LastHead(repo.clone(), "topic".into()))
            .unwrap();
        assert_eq!(rows[0].last_head.as_deref(), Some("topic"));
        assert!(rows[0].opened > 0);
        let mut moved = (*repo).clone();
        moved.root.canonical = f.home().join("moved");
        let moved = Arc::new(moved);
        assert!(
            db.library(Local::Relocate(f.root.clone(), moved.clone(), false))
                .is_err()
        );
        fs::rename(&f.root, &moved.root.canonical).unwrap();
        let rows = db
            .library(Local::Relocate(f.root.clone(), moved.clone(), false))
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].pinned && !rows[0].trusted && rows[0].last_head.is_none());
        assert!(!db.trusted(&repo).unwrap() && !db.trusted(&moved).unwrap());
        db.library(Local::LastHead(repo, "stale".into())).unwrap();
        assert!(db.library(Local::Bookmarks).unwrap()[0].last_head.is_none());
    }

    #[test]
    fn replacement_revocation_and_forget() {
        let f = Fixture::new("sha1");
        let folder = FileIdentity {
            device: 1,
            inode: 2,
            canonical: f.root.clone(),
        };
        let mut repo = Checkout {
            root: folder.clone(),
            git_dir: folder.clone(),
            common: folder,
            bare: false,
        };
        let dir = f.home().join("db");
        let db = Database::open(&dir).unwrap();
        assert!(!db.trusted(&repo).unwrap());
        db.library(Local::Remember(Arc::new(repo.clone()), true))
            .unwrap();
        drop(db);
        let db = Database::open(&dir).unwrap();
        assert!(db.trusted(&repo).unwrap());
        repo.common.inode = 3;
        assert!(!db.trusted(&repo).unwrap());
        repo.common.inode = 2;
        use arbor_app::store::PrivacyEdit;
        let selected = || db.library(Local::Bookmarks).unwrap().remove(0);
        db.library(Local::Privacy(PrivacyEdit::Revoke(selected())))
            .unwrap();
        assert!(!db.trusted(&repo).unwrap());
        assert!(db.library(Local::TogglePin(f.root.clone())).unwrap()[0].pinned);
        assert!(
            db.library(Local::Privacy(PrivacyEdit::Forget(selected())))
                .unwrap()
                .is_empty()
        );
        assert!(f.root.is_dir());
        assert_eq!(
            dir.join("Arbor.sqlite")
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
    }
    #[test]
    fn failed_upgrade_rolls_back_and_newer_database_is_preserved() {
        let f = Fixture::new("sha1");
        let dir = f.home().join("db");
        let db = Database::open(&dir).unwrap();
        let mut conn = db.lock().unwrap();
        assert!(migrate(&mut conn, "DROP TABLE bookmarks; invalid statement;").is_err());
        conn.execute("DELETE FROM bookmarks", []).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        drop(conn);
        drop(db);
        assert!(Database::open(&dir).is_err());
        let conn = Connection::open(dir.join("Arbor.sqlite")).unwrap();
        assert_eq!(
            conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            99
        );
    }
}

#[cfg(test)]
mod migration_tests {
    use super::*;
    #[test]
    fn interrupted_upgrade_preserves_copies_and_serializes_two_reopens() {
        const KEY: &str = "ARBOR_TEST_STOP_BEFORE_MIGRATION_COMMIT";
        if let Some(folder) = std::env::var_os(KEY) {
            let _child = Database::open(Path::new(&folder)).unwrap();
            panic!("Expected a simulated interruption before commit")
        }
        let f = arbor_fixtures::Fixture::new("sha1");
        let dir = f.home().join("db");
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let file = dir.join("Arbor.sqlite");
        let old = Connection::open(&file).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        old.execute_batch(MIGRATION).unwrap();
        old.execute_batch(include_str!("002.sql")).unwrap();
        old.execute_batch(include_str!("003.sql")).unwrap();
        old.pragma_update(None, "user_version", 3).unwrap();
        old.execute("INSERT INTO drafts(checkout,branch,mode,revision,message) VALUES(x'11',x'22','commit',1,'retained')",[]).unwrap();
        drop(old);
        let first = dir.join("before-7.sqlite");
        fs::write(&first, b"incomplete attempt").unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "migration_tests::interrupted_upgrade_preserves_copies_and_serializes_two_reopens",
            ])
            .env(KEY, &dir)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(83),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let conn = Connection::open(&file).unwrap();
        assert_eq!(
            conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );
        drop(conn);
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    barrier.wait();
                    let active = Database::open(&dir).unwrap();
                    let db = active.lock().unwrap();
                    assert_eq!(
                        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                            .unwrap(),
                        SCHEMA
                    );
                    assert_eq!(
                        db.query_row("SELECT message FROM drafts", [], |r| r.get::<_, String>(0))
                            .unwrap(),
                        "retained"
                    );
                });
            }
        });
        assert_eq!(fs::read(first).unwrap(), b"incomplete attempt");
        for n in 1..=2 {
            let path = dir.join(format!("before-7-{n}.sqlite"));
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
            let db = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
            assert_eq!(
                db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                3
            );
            assert_eq!(
                db.query_row("SELECT message FROM drafts", [], |r| r.get::<_, String>(0))
                    .unwrap(),
                "retained"
            );
        }
        assert!(!dir.join("before-7-3.sqlite").exists());
    }
    #[test]
    fn previous_schema_upgrade_retains_drafts_and_backup() {
        for version in [1, 2, 3, 4, 5, 6] {
            upgrade(version)
        }
    }
    fn upgrade(version: i64) {
        let fixture = arbor_fixtures::Fixture::new("sha1");
        let dir = fixture.home().join("storage");
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("Arbor.sqlite");
        let old = Connection::open(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        old.execute_batch(MIGRATION).unwrap();
        if version >= 2 {
            old.execute_batch(include_str!("002.sql")).unwrap();
        }
        if version >= 3 {
            old.execute_batch(include_str!("003.sql")).unwrap();
        }
        if version >= 4 {
            old.execute_batch(include_str!("004.sql")).unwrap();
        }
        old.execute_batch("INSERT INTO operations(id,checkout,shared,action,phase) VALUES(7,x'01',x'02','Discard changes','Completed');
          INSERT INTO recovery(id,operation,kind,path,locator,size,checksum,mode,expires) VALUES(18,7,'file',x'616263','copy-test',3,x'0123',33188,123456),(42,7,'ref',NULL,'refs/arbor/recovery/7',NULL,x'4567',NULL,123458);").unwrap();
        if version >= 2 {
            old.execute(
                "UPDATE recovery SET restore_check=zeroblob(64) WHERE id=18",
                [],
            )
            .unwrap();
        }
        if version >= 5 {
            old.execute_batch(include_str!("005.sql")).unwrap();
            old.execute(
                "UPDATE recovery SET restore_check=zeroblob(64) WHERE id=18",
                [],
            )
            .unwrap();
        }
        if version >= 6 {
            old.execute_batch(include_str!("006.sql")).unwrap();
        }
        if version >= 3 {
            old.execute("INSERT INTO operations(id,checkout,shared,action,phase,remote_name,destination,proposed_tip) VALUES(8,x'01',x'02','Push','Uncertain','origin','refs/heads/topic',?1)",["a".repeat(40)]).unwrap();
        }
        old.pragma_update(None, "user_version", version).unwrap();
        old.execute("INSERT INTO drafts(checkout,branch,mode,revision,message) VALUES(x'11',x'22','commit',1,'retained')",[]).unwrap();
        drop(old);
        let current = Database::open(&dir).unwrap();
        let db = current.lock().unwrap();
        assert_eq!(
            db.query_row("SELECT message FROM drafts", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "retained"
        );
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            SCHEMA
        );
        if version >= 3 {
            assert_eq!(db.query_row("SELECT count(*) FROM operations WHERE id=8 AND phase='Uncertain' AND endpoint_check IS NULL AND observed_at IS NULL AND observation_no=0 AND destination='refs/heads/topic'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        }
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM recovery WHERE id=18 AND restore_check IS NOT NULL",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            i64::from(version >= 5)
        );
        assert_eq!(db.query_row("SELECT count(*) FROM recovery WHERE operation=7 AND
           ((id=18 AND kind='file' AND path=x'616263' AND locator='copy-test' AND size=3 AND checksum=x'0123' AND mode=33188 AND expires=123456)
           OR (id=42 AND kind='ref' AND locator='refs/arbor/recovery/7' AND checksum=x'4567' AND expires=123458))",[],|r|r.get::<_,i64>(0)).unwrap(),2);
        db.execute_batch("DELETE FROM recovery; INSERT INTO recovery(operation,kind,locator,expires) VALUES(7,'ref','refs/arbor/recovery/7',56789);").unwrap();
        assert_eq!(db.last_insert_rowid(), 43);
        let backup = dir.join("before-7.sqlite");
        assert!(backup.is_file());
        let backup =
            Connection::open_with_flags(backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        assert_eq!(
            backup
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            version
        );
        assert_eq!(
            backup
                .query_row("SELECT message FROM drafts", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "retained"
        );
    }
}
