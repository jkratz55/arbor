//! Resolve only working files inside the currently trusted checkout. No Git
//! process or application is launched during this check.
use super::*;
use arbor_domain::Change;
use std::ffi::OsStr;

pub(super) fn working_file(repo: &Checkout, change: &Change) -> Result<PathBuf> {
    verify(repo)?;
    ensure!(
        !repo.bare && !change.submodule,
        "Choose a regular working file."
    );
    let mut path = repo.root.canonical.clone();
    let mut parts = change.path.bytes().split(|&b| b == b'/').peekable();
    while let Some(part) = parts.next() {
        path.push(OsStr::from_bytes(part));
        let meta = path
            .symlink_metadata()
            .context("The working file is missing or inaccessible.")?;
        if parts.peek().is_some() {
            ensure!(
                meta.is_dir(),
                "Cannot open a path through a link or non-directory."
            );
        } else {
            ensure!(
                meta.is_file() && meta.nlink() == 1,
                "Choose a regular file without links."
            );
        }
    }
    ensure!(
        path.canonicalize()? == path
            && !path.starts_with(&repo.common.canonical)
            && !path.starts_with(&repo.git_dir.canonical)
            && path.to_str().is_some(),
        "This path cannot be passed safely to an application."
    );
    ensure!(
        &inspect(path.parent().context("Missing parent folder")?)? == repo,
        "Open this nested checkout separately and verify its identity."
    );
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbor_domain::{RepoPath, Side};
    use arbor_fixtures::Fixture;
    #[test]
    fn working_file_refuses_links_missing_and_nested_repositories() {
        let f = Fixture::new("sha1");
        let repo = inspect(&f.root).unwrap();
        let check = |name: &str| {
            working_file(
                &repo,
                &Change {
                    path: RepoPath::new(name.as_bytes()).unwrap(),
                    original: None,
                    side: Side::Unstaged,
                    code: b'M',
                    submodule: false,
                    modes: arbor_domain::Modes::REGULAR,
                },
            )
        };
        let name = "a/space and 🦀.txt";
        f.write(name, "edited");
        assert_eq!(check(name).unwrap(), repo.root.canonical.join(name));
        assert!(check("missing").is_err());
        assert!(check("a").is_err());
        std::os::unix::fs::symlink(f.home(), f.root.join("out")).unwrap();
        std::os::unix::fs::symlink(f.root.join(name), f.root.join("link")).unwrap();
        assert!(check("out/atlas/a/space and 🦀.txt").is_err());
        assert!(check("link").is_err());
        f.git(&["init", "nested"]);
        f.write("nested/file", "data");
        assert!(check("nested/file").is_err());
        fs::hard_link(f.root.join(name), f.home().join("alias")).unwrap();
        assert!(check(name).is_err());
    }
}
