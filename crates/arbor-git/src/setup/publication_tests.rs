use super::*;
use arbor_fixtures::Fixture;

fn scripted(f: &Fixture, script: &str) -> Runner {
    let shim = f.git_script(format!(
        "set -eu\nunset XDG_CONFIG_HOME\n{script}\nexec /usr/bin/git \"$@\"\n"
    ));
    let mut git = Runner::new(shim, f.home().into()).unwrap();
    git.isolated = true;
    git
}

// Git resolves its absolute GIT_DIR before contacting upload-pack. A pinned
// cwd alone cannot protect a repository appearing under the requested name.
#[tokio::test]
async fn clone_never_writes_through_a_reused_destination_during_transfer() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        let dest = f.home().join("Requested");
        let git = scripted(
            &f,
            r#"
case " $* " in
    *" clone --progress "*)
        for arg do
            shift
            set -- "$@" "$arg"
            if [ "$arg" = clone ]; then
                set -- "$@" --no-local '--upload-pack=sh "$HOME/provider"'
            fi
        done ;;
esac"#,
        );
        fs::write(
            f.home().join("provider"),
            r#"set -eu
cd "$HOME"
if [ -d Requested ]; then mv Requested Moved; fi
/usr/bin/git init --template= -q -b keep -- Requested
echo unrelated >Requested/README.md
cp -R Requested before
exec /usr/bin/git upload-pack "$@"
"#,
        )
        .unwrap();
        use arbor_app::store::Store;
        let saved =
            std::sync::Arc::new(arbor_store::Database::open(&f.home().join("state")).unwrap());
        let token = Cancellation::default();
        let review = git
            .review_setup(&dest, f.root.to_str(), false, &token)
            .await
            .unwrap();
        let result = git
            .setup_inner(review, "main", &token, Some(saved.clone()))
            .await;
        assert!(
            result
                .as_ref()
                .unwrap_err()
                .to_string()
                .contains("without replacing files"),
            "{result:?}"
        );
        assert!(f.home().join("before/.git/HEAD").is_file(), "{result:?}");
        assert_eq!(
            fs::read(dest.join(".git/HEAD")).unwrap(),
            b"ref: refs/heads/keep\n"
        );
        let unchanged = std::process::Command::new("/usr/bin/diff")
            .arg("-qr")
            .arg(f.home().join("before"))
            .arg(&dest)
            .output()
            .unwrap();
        assert!(
            unchanged.status.success(),
            "{}",
            String::from_utf8_lossy(&unchanged.stdout)
        );
        let notice = saved.setup_notices().unwrap().remove(0);
        let partial = notice.preparation.as_ref().unwrap();
        assert_eq!(saved.verify_setup(&notice, partial).unwrap(), *partial);
        assert!(saved.verify_setup(&notice, &dest).is_err());
        assert!(saved.check_setup(&crate::identity(&dest).unwrap()).is_err());
        assert!(
            saved
                .check_setup(&crate::identity(partial).unwrap())
                .is_err()
        );
        saved.dismiss_setup(&notice).unwrap();
        // Transfer completed but the requested root is unavailable. Never
        // run checkout filters or hooks on the private sibling.
        assert!(!partial.join("README.md").exists());
        assert!(!partial.join(".git/index").exists());
        assert_eq!(
            f.git(&["-C", partial.to_str().unwrap(), "show", "HEAD:README.md"]),
            b"Atlas\n"
        );
        assert!(partial.join(".git/HEAD").is_file());
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn clone_names_the_files_a_case_insensitive_disk_cannot_hold() {
    let f = Fixture::new("sha1");
    let probe = f.home().join("Probe");
    fs::write(&probe, "").unwrap();
    if !f.home().join("probe").exists() {
        return;
    }
    f.write("README", "text\n");
    f.git(&["add", "-A"]);
    let id = String::from_utf8(f.git(&["rev-parse", ":README"])).unwrap();
    for (first, second, expected) in [
        ("docs/LOWER", "docs/lower", "docs/LOWER and docs/lower"),
        ("item", "Item/file", "item and Item"),
    ] {
        f.git(&["read-tree", "--empty"]);
        for path in [first, second] {
            let entry = format!("100644,{},{path}", id.trim());
            f.git(&["update-index", "--add", "--cacheinfo", &entry]);
        }
        let tree = String::from_utf8(f.git(&["write-tree"])).unwrap();
        let tip = f.git(&["commit-tree", tree.trim(), "-m", "Same names"]);
        let tip = String::from_utf8(tip).unwrap();
        f.git(&["update-ref", "refs/heads/main", tip.trim()]);
        let dest = f.home().join(format!("Clone-{first}").replace('/', "-"));
        let git = Runner::isolated(f.home()).unwrap();
        let error = git
            .setup(
                &dest,
                f.root.to_str(),
                "main",
                false,
                &Cancellation::default(),
            )
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains(expected), "{error}");
        assert!(error.contains("case-sensitive volume"), "{error}");
    }
}

#[tokio::test]
async fn reftable_setup_verifies_the_symbolic_branch_for_create_and_clone() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::mixed(format);
        let git = scripted(
            &f,
            r#"
for arg do
    shift
    set -- "$@" "$arg"
    case "$arg" in
        init|clone) set -- "$@" --ref-format=reftable ;;
    esac
done"#,
        );
        f.git(&["config", "--global", "init.defaultObjectFormat", format]);
        let token = Cancellation::default();
        let name = "feature/試験";
        f.git(&["branch", name]);
        for (dir, url) in [("New", None), ("Clone", f.root.to_str())] {
            let dest = f.home().join(dir);
            let created = git.setup(&dest, url, name, false, &token).await;
            let path = dest.to_str().unwrap();
            assert!(dest.join(".git/reftable").is_dir());
            assert_eq!(
                f.git(&["-C", path, "symbolic-ref", "HEAD"]),
                format!("refs/heads/{name}\n").as_bytes()
            );
            let repo = created.unwrap();
            assert_eq!(repo.root.canonical, dest.canonicalize().unwrap());
            if url.is_none() {
                assert_eq!(
                    git.status(&repo, &token).await.unwrap().0.head,
                    Some(arbor_domain::Head::Unborn(name.as_bytes().to_vec()))
                );
            } else {
                assert_eq!(
                    f.git(&["-C", path, "rev-parse", "HEAD"]),
                    f.git(&["rev-parse", "HEAD"])
                );
            }
        }
    }
}

#[tokio::test]
async fn competing_init_cannot_be_reinitialized_even_on_the_same_branch() {
    for existing in [false, true] {
        let f = Fixture::new("sha1");
        let dest = f.home().join("project");
        if existing {
            fs::create_dir(&dest).unwrap();
            fs::write(dest.join("notes"), "keep").unwrap();
        }
        let git = scripted(
            &f,
            r#"
case " $* " in
    *" init -b "*)
        /usr/bin/git init -q --template= -b topic -- "$HOME/project"
        cp "$HOME/project/.git/config" "$HOME/before"
        mkdir "$HOME/template"
        echo unexpected >"$HOME/template/late"
        /usr/bin/git config --global init.templateDir "$HOME/template"
        ;;
esac"#,
        );
        let result = git
            .setup(&dest, None, "topic", existing, &Cancellation::default())
            .await;
        assert!(
            !dest.join(".git/late").exists(),
            "reinitialized competing checkout"
        );
        assert_eq!(
            fs::read(dest.join(".git/config")).unwrap(),
            fs::read(f.home().join("before")).unwrap()
        );
        assert_eq!(
            fs::read(dest.join(".git/HEAD")).unwrap(),
            b"ref: refs/heads/topic\n"
        );
        if existing {
            assert_eq!(fs::read(dest.join("notes")).unwrap(), b"keep");
        }
        assert!(result.is_err());
    }
}

#[tokio::test]
async fn init_refuses_a_prepopulated_branch_or_index() {
    for change in ["commit", "index", "branch"] {
        let f = Fixture::new("sha1");
        let dest = f.home().join("project");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("notes"), "original").unwrap();
        fs::write(f.home().join("change"), change).unwrap();
        let git = scripted(
            &f,
            r#"
case " $* " in
    *" init -b "*)
        /usr/bin/git "$@"
        for dir do :; done
        cd "$dir"
        case "$(cat "$HOME/change")" in
            commit) /usr/bin/git -c user.name=Test -c user.email=test@example.invalid commit -q --allow-empty -m external ;;
            index) echo file >new; /usr/bin/git add new ;;
            branch) /usr/bin/git symbolic-ref HEAD refs/heads/elsewhere ;;
        esac
        echo changed >"$HOME/result"
        exit 0 ;;
esac"#,
        );
        let result = git
            .setup(&dest, None, "topic", true, &Cancellation::default())
            .await;
        assert_eq!(fs::read(f.home().join("result")).unwrap(), b"changed\n");
        assert!(result.is_err(), "{change} was accepted");
        assert!(!dest.join(".git").exists());
        assert_eq!(fs::read(dest.join("notes")).unwrap(), b"original");
    }
}

#[tokio::test]
async fn moving_the_target_during_init_never_initializes_its_replacement() {
    let f = Fixture::new("sha1");
    let dest = f.home().join("project");
    fs::create_dir(&dest).unwrap();
    let git = scripted(
        &f,
        r#"
case " $* " in
    *" init -b "*)
        mv "$HOME/project" "$HOME/original"
        mkdir "$HOME/project"
        echo keep >"$HOME/project/notes" ;;
esac"#,
    );
    assert!(
        git.setup(&dest, None, "topic", true, &Cancellation::default())
            .await
            .is_err()
    );
    assert_eq!(fs::read(dest.join("notes")).unwrap(), b"keep\n");
    assert!(!dest.join(".git").exists());
    assert!(!f.home().join("original/.git").exists());
    assert_eq!(fs::read_dir(dest).unwrap().count(), 1);
}

#[tokio::test]
async fn setup_child_stays_in_the_reviewed_directory_across_a_prelaunch_move() {
    for clone in [true, false] {
        let f = Fixture::mixed("sha1");
        let git = Runner::isolated(f.home()).unwrap();
        let dest = f.home().join("reviewed");
        fs::create_dir(&dest).unwrap();
        let original = f.home().join("moved project");
        let handle = create::directory(&crate::identity(&dest).unwrap()).unwrap();
        fs::rename(&dest, &original).unwrap();
        fs::create_dir(&dest).unwrap();
        let args = if clone {
            vec![
                "clone",
                "--no-recurse-submodules",
                "--",
                f.root.to_str().unwrap(),
                ".",
            ]
        } else {
            vec!["init", "-b", "topic", "--", "."]
        };
        git.setup_command(&handle, &args, &Cancellation::default())
            .await
            .unwrap()
            .success()
            .unwrap();
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
        assert!(original.join(".git/HEAD").is_file());
        if clone {
            assert_eq!(fs::read(original.join("README.md")).unwrap(), b"Atlas\n");
        }
    }
}

#[tokio::test]
async fn late_file_in_empty_project_and_interrupted_init_keep_unpublished_files() {
    for change in ["late", "interrupted"] {
        let f = Fixture::new("sha256");
        let dest = f.home().join("project");
        fs::create_dir(&dest).unwrap();
        fs::write(f.home().join("change"), change).unwrap();
        let git = scripted(
            &f,
            r#"
case " $* " in
    *" init -b "*)
        /usr/bin/git "$@"
        if [ "$(cat "$HOME/change")" = late ]; then
            echo keep >"$HOME/project/notes"
            exit 0
        fi
        echo preserved >personal
        exit 1 ;;
esac"#,
        );
        let error = git
            .setup(&dest, None, "topic", true, &Cancellation::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(!dest.join(".git").exists());
        let path = dest
            .read_dir()
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.is_dir())
            .unwrap();
        assert!(
            error.contains(path.file_name().unwrap().to_str().unwrap()),
            "{error}"
        );
        if change == "late" {
            assert_eq!(fs::read(dest.join("notes")).unwrap(), b"keep\n");
        } else {
            assert_eq!(fs::read(path.join("personal")).unwrap(), b"preserved\n");
        }
        assert!(path.join(".git/HEAD").is_file());
    }
}

#[tokio::test]
async fn create_preserves_templates_and_leaves_no_temporary_files() {
    for existing in [true, false] {
        let f = Fixture::new("sha1");
        let template = f.home().join("template");
        fs::create_dir(&template).unwrap();
        fs::write(template.join("description"), "Project template\n").unwrap();
        f.git(&[
            "config",
            "--global",
            "init.templateDir",
            template.to_str().unwrap(),
        ]);
        let git = Runner::isolated(f.home()).unwrap();
        let dest = f.home().join("Repository with spaces");
        if existing {
            fs::create_dir(&dest).unwrap();
            fs::write(dest.join("notes"), "unchanged").unwrap();
        }
        git.setup(&dest, None, "topic", existing, &Cancellation::default())
            .await
            .unwrap();
        assert_eq!(
            fs::read(dest.join(".git/description")).unwrap(),
            b"Project template\n"
        );
        assert_eq!(dest.read_dir().unwrap().count(), 1 + usize::from(existing));
        assert!(
            f.git(&["-C", dest.to_str().unwrap(), "ls-files"])
                .is_empty()
        );
        if existing {
            assert_eq!(fs::read(dest.join("notes")).unwrap(), b"unchanged");
        }
    }
}

// Exercise real Git's conditional includes. A clone of a private sibling
// must not materialize the tree or run checkout hooks under that name.
#[tokio::test]
async fn clone_observes_path_specific_filters_and_hooks_at_the_approved_root() {
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        f.write("payload", "original\n");
        f.write(".gitattributes", "payload filter=test\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "source"]);
        let oid = String::from_utf8(f.git(&["rev-parse", "HEAD"])).unwrap();
        let parent = f.home().canonicalize().unwrap();
        let dest = parent.join("Chosen folder");
        let config = parent.join("rules");
        let hooks = parent.join("hooks");
        fs::create_dir(&hooks).unwrap();
        for hook in ["post-checkout", "post-index-change"] {
            use std::os::unix::fs::PermissionsExt;
            let path = hooks.join(hook);
            fs::write(
                &path,
                r#"#!/bin/sh
set -eu
[ -f .git/index ]
[ "$(cat payload)" = converted ]
printf '%s|%s|%s\n' "$PWD" "$*" "$(basename "$0")" >>"$HOME/ran"
"#,
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        f.git(&[
            "config",
            "--file",
            config.to_str().unwrap(),
            "filter.test.smudge",
            "sed s/original/converted/",
        ]);
        f.git(&[
            "config",
            "--file",
            config.to_str().unwrap(),
            "filter.test.required",
            "true",
        ]);
        f.git(&[
            "config",
            "--file",
            config.to_str().unwrap(),
            "core.hooksPath",
            hooks.to_str().unwrap(),
        ]);
        f.git(&[
            "config",
            "--global",
            &format!("includeIf.gitdir:{}/.git.path", dest.display()),
            config.to_str().unwrap(),
        ]);
        let git = Runner::isolated(f.home()).unwrap();
        let repo = git
            .setup(
                &dest,
                f.root.to_str(),
                "main",
                false,
                &Cancellation::default(),
            )
            .await
            .unwrap();
        assert_eq!(repo.root.canonical, dest);
        assert_eq!(fs::read(dest.join("payload")).unwrap(), b"converted\n");
        let oid = oid.trim();
        let path = dest.display();
        assert_eq!(
            fs::read_to_string(parent.join("ran")).unwrap(),
            format!(
                "{path}|1 0|post-index-change\n{path}|{} {oid} 1|post-checkout\n",
                "0".repeat(oid.len())
            )
        );
        assert_eq!(
            f.git(&["-C", dest.to_str().unwrap(), "show", ":payload"]),
            b"original\n"
        );
    }
}

#[tokio::test]
async fn clone_preserves_late_files_and_competing_index_during_checkout() {
    for collision in ["file", "index", "moved"] {
        let f = Fixture::new("sha1");
        f.write("a", "first\n");
        f.write("z", "last\n");
        f.write(".gitignore", "z\n");
        f.write(".gitattributes", "a filter=barrier\n");
        f.git(&["add", "-f", "."]);
        f.git(&["commit", "-m", "source"]);
        fs::write(f.home().join("collision"), collision).unwrap();
        fs::write(
            f.home().join("smudge"),
            r#"set -eu
case "$(cat "$HOME/collision")" in
    file) echo external >z ;;
    index) echo external >.git/index ;;
    moved)
        mv "$HOME/chosen" "$HOME/original"
        /usr/bin/git init --template= -b saved -q "$HOME/chosen"
        echo external >"$HOME/chosen/.git/index"
        echo locked >"$HOME/chosen/.git/index.lock"
        echo external >"$HOME/chosen/z" ;;
esac
echo ran >>"$HOME/seen"
cat
"#,
        )
        .unwrap();
        f.git(&[
            "config",
            "--global",
            "filter.barrier.smudge",
            "sh \"$HOME/smudge\"",
        ]);
        f.git(&["config", "--global", "filter.barrier.required", "true"]);
        let dest = f.home().join("chosen");
        let git = Runner::isolated(f.home()).unwrap();
        let result = git
            .setup(
                &dest,
                f.root.to_str(),
                "main",
                false,
                &Cancellation::default(),
            )
            .await;
        assert!(result.is_err(), "accepted {collision} collision");
        assert_eq!(fs::read(f.home().join("seen")).unwrap(), b"ran\n");
        if collision != "index" {
            assert_eq!(fs::read(dest.join("z")).unwrap(), b"external\n");
        }
        if collision != "file" {
            assert_eq!(fs::read(dest.join(".git/index")).unwrap(), b"external\n");
        }
        if collision == "moved" {
            assert_eq!(fs::read(dest.join(".git/index.lock")).unwrap(), b"locked\n");
            assert_eq!(
                fs::read(dest.join(".git/HEAD")).unwrap(),
                b"ref: refs/heads/saved\n"
            );
            assert!(!dest.join("a").exists());
        }
    }
}

#[tokio::test]
async fn clone_handles_unborn_heads_gitlinks_and_literal_tree_entries() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format);
        let git = Runner::isolated(f.home()).unwrap();
        let cancel = Cancellation::default();
        let empty = f.home().join("Empty");
        let unborn = git
            .setup(&empty, f.root.to_str(), "", false, &cancel)
            .await
            .unwrap();
        assert!(!empty.join(".git/index").exists());
        assert!(matches!(
            git.status(&unborn, &cancel).await.unwrap().0.head,
            Some(arbor_domain::Head::Unborn(_))
        ));
        f.git(&["commit", "--allow-empty", "-m", "module"]);
        let id = String::from_utf8(f.git(&["rev-parse", "HEAD"])).unwrap();
        f.git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},module", id.trim()),
        ]);
        f.write(
            ".gitmodules",
            "[submodule \"module\"]\n path = module\n url = https://host.invalid/module\n",
        );
        f.write("bin/tool", b"#!/bin/sh\nexit 0\n");
        fs::set_permissions(f.root.join("bin/tool"), fs::Permissions::from_mode(0o755)).unwrap();
        f.write(":(glob)*\ntab\t", b"\0\xff\n");
        symlink("bin/tool", f.root.join("link")).unwrap();
        f.git(&[
            "add",
            ".gitmodules",
            "link",
            "bin/tool",
            ":(literal):(glob)*\ntab\t",
        ]);
        f.git(&["commit", "-m", "tree"]);
        let dest = f.home().join("Checkout");
        git.setup(&dest, f.root.to_str(), "", false, &cancel)
            .await
            .unwrap();
        assert_eq!(fs::read(dest.join(":(glob)*\ntab\t")).unwrap(), b"\0\xff\n");
        assert_eq!(
            fs::read_link(dest.join("link")).unwrap(),
            Path::new("bin/tool")
        );
        assert_ne!(
            fs::metadata(dest.join("bin/tool"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
        assert!(!dest.join("module/.git").exists() && !dest.join(".git/modules").exists());
        assert_eq!(
            f.git(&["-C", dest.to_str().unwrap(), "ls-files", "-sz"]),
            f.git(&["ls-files", "-sz"])
        );
        assert!(
            f.git(&["-C", dest.to_str().unwrap(), "status", "--porcelain"])
                .is_empty()
        );
        assert!(!dest.join(".git").read_dir().unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".arbor-index-")
        }));
    }
}

#[tokio::test]
async fn clone_rejects_a_redirected_worktree_before_writing_files() {
    let f = Fixture::mixed("sha1");
    let dest = f.home().canonicalize().unwrap().join("Chosen");
    let elsewhere = f.home().join("Other");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("README.md"), "external").unwrap();
    let rules = f.home().join("rules");
    f.git(&[
        "config",
        "--file",
        rules.to_str().unwrap(),
        "core.worktree",
        elsewhere.to_str().unwrap(),
    ]);
    f.git(&[
        "config",
        "--global",
        &format!("includeIf.gitdir:{}/.git.path", dest.display()),
        rules.to_str().unwrap(),
    ]);
    let result = Runner::isolated(f.home())
        .unwrap()
        .setup(&dest, f.root.to_str(), "", false, &Cancellation::default())
        .await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("different working folder")
    );
    assert_eq!(fs::read(elsewhere.join("README.md")).unwrap(), b"external");
    assert_eq!(elsewhere.read_dir().unwrap().count(), 1);
    assert!(!dest.join("README.md").exists() && !dest.join(".git/index").exists());
}

#[tokio::test]
async fn clone_does_not_offer_an_unexpected_index_or_commit_after_hooks() {
    use std::os::unix::fs::PermissionsExt;
    for change in ["commit", "index"] {
        let f = Fixture::mixed("sha256");
        let hooks = f.home().join("hooks");
        fs::create_dir(&hooks).unwrap();
        let script = hooks.join("post-checkout");
        fs::write(f.home().join("change"), change).unwrap();
        fs::write(&script,r#"#!/bin/sh
set -eu
echo visit >>"$HOME/calls"
case "$(cat "$HOME/change")" in
    commit) git -c user.name=Fixture -c user.email=fixture@example.invalid commit -q --allow-empty -m external ;;
    index) echo external >other; git add other ;;
esac
"#).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        f.git(&[
            "config",
            "--global",
            "core.hooksPath",
            hooks.to_str().unwrap(),
        ]);
        let dest = f.home().join("Clone");
        let result = Runner::isolated(f.home())
            .unwrap()
            .setup(
                &dest,
                f.root.to_str(),
                "main",
                false,
                &Cancellation::default(),
            )
            .await;
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains(if change == "commit" {
                "commit changed"
            } else {
                "index matches"
            }),
            "{err}"
        );
        assert_eq!(fs::read(f.home().join("calls")).unwrap(), b"visit\n");
        if change == "index" {
            assert_eq!(
                f.git(&["-C", dest.to_str().unwrap(), "show", ":other"]),
                b"external\n"
            );
        } else {
            assert_eq!(
                f.git(&["-C", dest.to_str().unwrap(), "log", "-1", "--format=%s"]),
                b"external\n"
            );
        }
    }
}
