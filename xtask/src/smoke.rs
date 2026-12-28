//! Optional local check of the freshly extracted development ZIP. Never
//! launch a user-supplied binary or reuse the operator's support directory.
use std::{
    fs,
    io::{Error, Result},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

/// Only used on a private disposable extraction after payload comparison.
/// Release the directory restrictions even if a tool panics.
#[derive(Default)]
struct ReadOnly(Vec<(PathBuf, fs::Permissions)>);
impl ReadOnly {
    fn protect(&mut self, path: &Path) -> Result<()> {
        let meta = path.symlink_metadata()?;
        if meta.is_symlink() || (!meta.is_dir() && !meta.is_file()) {
            return Err(Error::other("Unexpected file type in test bundle"));
        }
        if meta.is_dir() {
            for child in fs::read_dir(path)? {
                self.protect(&child?.path())?;
            }
        }
        let permissions = meta.permissions();
        let mode = permissions.mode() & 0o555;
        self.0.push((path.to_owned(), permissions));
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
}
impl Drop for ReadOnly {
    fn drop(&mut self) {
        for (path, permissions) in self.0.drain(..).rev() {
            let _ = fs::set_permissions(path, permissions);
        }
    }
}

fn launch(binary: &Path, home: &Path) -> Result<()> {
    let mut child = Command::new(binary)
        .current_dir(home)
        .env("HOME", home)
        .env("CFFIXED_USER_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    std::thread::sleep(Duration::from_secs(3));
    match child.try_wait() {
        Ok(Some(status)) => Err(Error::other(format!(
            "Arbor quit during startup ({status})"
        ))),
        state => {
            let stopped = child.kill();
            let waited = child.wait();
            state?;
            stopped?;
            waited?;
            Ok(())
        }
    }
}

fn sql(home: &Path, query: &str, write: bool) -> Result<String> {
    let db = home.join("Library/Application Support/Arbor/Arbor.sqlite");
    if !db.symlink_metadata()?.is_file() {
        return Err(Error::other("Missing isolated database"));
    }
    let mut cmd = Command::new("/usr/bin/sqlite3");
    cmd.current_dir(home).env_clear().env("HOME", home).args([
        "-batch",
        "-bail",
        "-init",
        "/dev/null",
    ]);
    if !write {
        cmd.arg("-readonly");
    }
    let out = cmd.arg(db).arg(query).output()?;
    if !out.status.success() {
        return Err(Error::other(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub(super) fn verify(extracted: &Path) -> Result<()> {
    let app = extracted.canonicalize()?;
    let binary = app.join("Contents/MacOS/Arbor");
    let sandbox = tempfile::Builder::new().prefix("arbor smoke ").tempdir()?;
    let home = sandbox.path().canonicalize()?;
    let mut guard = ReadOnly::default();
    guard.protect(&app)?;
    launch(&binary, &home)?;
    let check = "PRAGMA quick_check; PRAGMA user_version; SELECT count(*) FROM bookmarks; SELECT count(*) FROM drafts;";
    if sql(&home, check, false)? != "ok\n7\n0\n0" {
        return Err(Error::other("Unexpected fresh Arbor database"));
    }
    sql(
        &home,
        "INSERT INTO drafts(checkout,branch,mode,revision,message) VALUES(x'22',x'44','commit',1,'Disposable relaunch draft');",
        true,
    )?;
    launch(&binary, &home)?;
    if sql(&home, check, false)? != "ok\n7\n0\n1"
        || sql(
            &home,
            "SELECT message FROM drafts WHERE checkout=x'22' AND branch=x'44' AND mode='commit' AND revision=1;",
            false,
        )? != "Disposable relaunch draft"
    {
        return Err(Error::other("Relaunch did not preserve the isolated draft"));
    }
    super::run(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&app),
    );
    println!(
        "Extracted read-only app passed isolated startup, schema 7, SQLite quick checks, draft retention, relaunch and signature verification."
    );
    Ok(())
}

#[test]
fn protects_disposable_bundle_contents_and_restores_modes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let file = root.join("binary");
    fs::write(&file, "test").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
    let original = mode(root);
    {
        let mut guard = ReadOnly::default();
        guard.protect(root).unwrap();
        assert_eq!(mode(root), original & 0o555);
        assert_eq!(mode(&file), 0o555);
    }
    assert_eq!(mode(root), original);
    assert_eq!(mode(&file), 0o755);
}
