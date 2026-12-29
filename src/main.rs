fn main() {
    #[cfg(unix)]
    if let Some(mode) = std::env::args_os().nth(1)
        && matches!(mode.to_str(), Some("--arbor-sequence" | "--arbor-message"))
    {
        let args = std::env::args_os().collect::<Vec<_>>();
        if args.len() != 3
            || arbor_git::editor::invoke(mode.to_str().unwrap(), std::path::Path::new(&args[2]))
                .is_err()
        {
            eprintln!("Arbor declined an unexpected Git editor request.");
            std::process::exit(1)
        }
        return;
    }
    desktop()
}
#[cfg(all(target_os = "macos", debug_assertions))]
fn view_probe() {
    use std::{fmt::Write, os::unix::fs::PermissionsExt, sync::Arc};
    let f = arbor_fixtures::Fixture::new("sha1");
    let body = |mark: &str| {
        (0..300).fold(String::new(), |mut text, i| {
            let end = if i % 2 == 0 { mark } else { "" };
            writeln!(text, "line {i}{end}").unwrap();
            text
        })
    };
    f.write("long.txt", body(""));
    f.write("other.txt", "0\n");
    f.git(&["add", "-A"]);
    f.git(&["commit", "-m", "Base"]);
    let mut commits = String::new();
    for i in 0..320 {
        write!(commits, "commit refs/heads/main\ncommitter Casey Park <casey@example.invalid> {} +0000\ndata <<END\nstep {i}\nEND\n", 1_700_000_000 + i).unwrap();
        if i == 0 {
            commits.push_str("from refs/heads/main^0\n");
        }
        commits.push('\n');
    }
    let input = f.home().join("commits");
    std::fs::write(&input, commits).unwrap();
    let status = f
        .command()
        .args(["fast-import", "--quiet", "--force"])
        .stdin(std::fs::File::open(&input).unwrap())
        .status();
    assert!(status.unwrap().success());
    let refs = f.home().join("refs");
    let tip = String::from_utf8(f.git(&["rev-parse", "HEAD"])).unwrap();
    let rows = (0..80).fold(String::new(), |mut text, i| {
        writeln!(text, "create refs/heads/topic-{i:02} {}", tip.trim()).unwrap();
        text
    });
    let tree = format!("{}^{{tree}}", tip.trim());
    let side = f.git(&["commit-tree", &tree, "-m", "side only"]);
    let side = String::from_utf8(side).unwrap();
    let rows = format!("{rows}create refs/heads/side {}\n", side.trim());
    std::fs::write(&refs, rows).unwrap();
    let status = f
        .command()
        .args(["update-ref", "--stdin"])
        .stdin(std::fs::File::open(&refs).unwrap())
        .status();
    assert!(status.unwrap().success());
    f.write("other.txt", "stashed\n");
    f.git(&["stash"]);
    f.write("long.txt", body(" changed"));
    f.write("other.txt", "edited\n");
    let repo = Arc::new(arbor_git::inspect(&f.root).unwrap());
    let git = arbor_git::Runner::isolated(f.home()).unwrap();
    let store = arbor_store::Database::open(&f.home().join("data")).unwrap();
    arbor_macos::view_probe::run(git, store, repo, |name, on| {
        if name == "locked" {
            let mode = if on { 0o644 } else { 0o000 };
            let path = f.root.join("another");
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        } else if name == "many" {
            for i in 0..3000 {
                f.write(&format!("many/{i:04}"), "generated\n");
            }
        } else if name == "stage" {
            f.git(&["add", "many"]);
        } else if name == "unstage" {
            f.git(&["reset", "--quiet"]);
        } else if name == "drop side" {
            f.git(&["branch", "-D", "side"]);
        } else if name == "commit" {
            let args = ["commit", "--allow-empty", "--only", "-m", "newer"];
            f.git(&args);
        } else {
            f.write(name, "written by a build\n");
        }
    });
}
#[cfg(target_os = "macos")]
fn desktop() {
    #[cfg(debug_assertions)]
    arbor_macos::receiver_if_fixture();
    let arg = std::env::args_os().nth(1);
    let mode = arg.as_deref().and_then(std::ffi::OsStr::to_str);
    #[cfg(debug_assertions)]
    if mode == Some("--view-probe") {
        return view_probe();
    }
    if cfg!(debug_assertions)
        && matches!(
            mode,
            Some(
                "--ui-probe"
                    | "--message-probe"
                    | "--draft-probe"
                    | "--open-probe"
                    | "--resolve-probe"
                    | "--plan-probe"
                    | "--hook-probe"
                    | "--signature-probe"
                    | "--review-probe"
                    | "--refresh-probe"
                    | "--handoff-probe"
                    | "--slow-probe"
                    | "--history-probe"
                    | "--line-probe"
                    | "--row-probe"
                    | "--section-probe"
                    | "--hunk-probe"
                    | "--publish-probe"
                    | "--ref-probe"
                    | "--pick-probe"
                    | "--commit-probe"
                    | "--discard-probe"
                    | "--whole-probe"
                    | "--mode-probe"
                    | "--settings-probe"
                    | "--module-probe"
                    | "--stash-probe"
            )
        )
    {
        const LINE_DISK: &str = "fn main() {\n    prepare();\n    connect(); // 🔌\n    debug();\n    request();\n    finish();\n}\n";
        let hunk_text = |a: bool, b: bool, c: bool| {
            let mut lines = (1..=24)
                .map(|n| format!("    step_{n}();\n"))
                .collect::<Vec<_>>();
            lines[0] = "fn request() {\n".into();
            lines[1] = if a {
                "    connect(\"🛜\");\n".into()
            } else {
                "    connect(\"🔌\");\n".into()
            };
            lines[11] = if b {
                "    retry_with_backoff();\n".into()
            } else {
                "    retry();\n".into()
            };
            lines[21] = if c {
                "    log_response();\n".into()
            } else {
                "    log();\n".into()
            };
            lines[23] = "}\n".into();
            lines.concat()
        };
        let observation = matches!(mode, Some("--refresh-probe" | "--handoff-probe"));
        let handoff = mode == Some("--handoff-probe");
        let fixture = if mode == Some("--message-probe") {
            let f = arbor_fixtures::Fixture::new("sha256");
            f.write("README.md", "Retry service\n");
            f.git(&["add", "."]);
            f.git(&["commit", "-m", "Initial import"]);
            for branch in ["topic", "docs"] {
                f.git(&["switch", "-c", branch, "main"]);
                f.write(branch, "Incoming work\n");
                f.git(&["add", branch]);
                f.git(&["commit", "-m", branch]);
            }
            f.git(&["switch", "-c", "fix/retry-cap", "main"]);
            // The branch has no upstream. Nothing was fetched from here yet.
            let url = "https://host.invalid/project.git";
            f.git(&["remote", "add", "origin", url]);
            f.write("README.md", "Retry service with a cap\n");
            f.git(&[
                "commit",
                "-am",
                "Add a cap",
                "--author=Casey Park <casey@example.invalid>",
            ]);
            f
        } else if observation {
            let f = arbor_fixtures::Fixture::mixed("sha1");
            #[cfg(debug_assertions)]
            if handoff {
                arbor_macos::install_receiver(f.home());
            }
            f.git(&["config", "--unset", "user.name"]);
            std::fs::write(
                f.home().join(".gitconfig"),
                "[user]\n\tname = Initial Name\n",
            )
            .unwrap();
            f
        } else if mode == Some("--publish-probe") {
            let f = arbor_fixtures::Fixture::mixed("sha256");
            let public = f.home().join("public.git");
            let url = public.to_str().unwrap();
            f.git(&[
                "init",
                "--bare",
                "--object-format=sha256",
                "-b",
                "main",
                url,
            ]);
            f.git(&["remote", "add", "origin", url]);
            f.git(&["push", "origin", "main"]);
            f.git(&["commit", "-m", "Cap the initial retry delay"]);
            f.git(&["update-ref", "refs/remotes/private/internal", "HEAD"]);
            f
        } else if mode == Some("--ref-probe") {
            let f = arbor_fixtures::Fixture::mixed("sha256");
            f.git(&["branch", "--track", "feature/retry", "main"]);
            f.git(&["branch", "ops/docs"]);
            f.git(&["worktree", "add", "../atlas-docs", "ops/docs"]);
            f.git(&["tag","-a","v1.2.0","-m","Ship configurable retry delays\n\nExpose the initial delay in Settings.\nKeep existing configurations compatible."]);
            f
        } else if mode == Some("--history-probe") {
            arbor_fixtures::Fixture::shallow("sha256")
        } else if mode == Some("--settings-probe") {
            let f = arbor_fixtures::Fixture::mixed("sha256");
            f.git(&["config", "--global", "user.name", "Default Name"]);
            f.git(&["config", "--global", "gpg.format", "ssh"]);
            f
        } else if mode == Some("--pick-probe") {
            let f = arbor_fixtures::Fixture::mixed("sha256");
            f.git(&[
                "commit",
                "--author=Casey Park <casey@example.invalid>",
                "-m",
                "Cap retry delays",
            ]);
            f.write(
                "src/http/retry.rs",
                "delay = bounded_retry(base, cap)\nlog = true\n",
            );
            f.git(&["add", "-A"]);
            f.git(&[
                "commit",
                "--author=Casey Park <casey@example.invalid>",
                "-m",
                "Document retries",
            ]);
            f.git(&["switch", "main"]);
            f.git(&["switch", "-c", "release/alternate"]);
            f.write("src/http/retry.rs", "delay = cap\nlog = false\n");
            f.write("docs/retry.md", "Retries use a fixed limit.\n");
            f.git(&["add", "-A"]);
            f.git(&["commit", "-m", "Use a fixed retry delay"]);
            f.git(&["switch", "main"]);
            f.git(&["switch", "-c", "release/notes"]);
            f.write("release.txt", "Retry settings\n");
            f.git(&["add", "release.txt"]);
            f.git(&["commit", "-m", "Add release notes"]);
            f.git(&["switch", "main"]);
            f.git(&["commit", "--allow-empty", "-m", "Prepare release"]);
            f.write(
                ".git/info/exclude",
                "/release.txt
",
            );
            f
        } else if mode == Some("--commit-probe") {
            arbor_fixtures::Fixture::mixed("sha256")
        } else if mode == Some("--discard-probe") {
            use std::os::unix::fs::PermissionsExt;
            let f = arbor_fixtures::Fixture::mixed("sha256");
            f.git(&["config", "core.filemode", "true"]);
            // Deliberately show a different blob to a normal Git reader.
            f.git(&["replace", ":src/http/retry.rs", "HEAD:src/http/retry.rs"]);
            f.git(&["pack-refs", "--all"]);
            assert_eq!(
                f.git(&["show", ":src/http/retry.rs"]),
                b"delay = base * factor\nlog = false\n"
            );
            f.write("tools/run.sh", "#!/bin/sh\ncargo run\n");
            std::fs::set_permissions(
                f.root.join("tools/run.sh"),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
            f.git(&["add", "tools/run.sh"]);
            std::fs::remove_file(f.root.join("tools/run.sh")).unwrap();
            std::fs::remove_dir(f.root.join("tools")).unwrap();
            f
        } else if mode == Some("--whole-probe") {
            use std::os::unix::fs::PermissionsExt;
            let f = arbor_fixtures::Fixture::new("sha256");
            f.git(&["config", "core.filemode", "true"]);
            f.write("obsolete.md", "Old instructions\n");
            f.write("run.sh", "#!/bin/sh\ncargo run\n");
            f.git(&["add", "-A"]);
            f.git(&["commit", "-m", "base"]);
            f.git(&["switch", "-c", "incoming"]);
            f.git(&["rm", "obsolete.md", "run.sh"]);
            f.git(&["commit", "-m", "remove scripts"]);
            f.git(&["switch", "main"]);
            f.write("obsolete.md", "New instructions\n");
            f.write("run.sh", "");
            std::fs::set_permissions(
                f.root.join("run.sh"),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
            f.git(&["commit", "-am", "empty executable"]);
            assert_eq!(
                f.command()
                    .args(["merge", "incoming"])
                    .output()
                    .unwrap()
                    .status
                    .code(),
                Some(1)
            );
            for name in ["obsolete.md", "run.sh"] {
                std::fs::remove_file(f.root.join(name)).unwrap();
            }
            f
        } else if mode == Some("--mode-probe") {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let f = arbor_fixtures::Fixture::new("sha256");
            let executable = |path: &str, m| {
                std::fs::set_permissions(f.root.join(path), std::fs::Permissions::from_mode(m))
                    .unwrap()
            };
            f.git(&["config", "core.filemode", "true"]);
            f.write("scripts/build.sh", "#!/bin/sh\ncargo build\n");
            executable("scripts/build.sh", 0o644);
            f.write("scripts/test.sh", "#!/bin/sh\ncargo test\n");
            executable("scripts/test.sh", 0o755);
            f.write("assets/icon.bin", b"\0icon");
            f.write("reports/notes.md", "keep the staged version\n");
            f.write("zebra.txt", "one zebra\n");
            f.write("README.md", "Arbor\n");
            f.write(".gitattributes", "README.md text eol=lf\n");
            f.write("notes.txt", "one\n");
            symlink("scripts/test.sh", f.root.join("current")).unwrap();
            f.git(&["add", "."]);
            f.git(&["commit", "-m", "Build scripts"]);
            f.git(&["config", "status.renames", "copies"]);
            f.write("scripts/local.sh", "#!/bin/sh\ncargo build\n");
            f.write("scripts/build.sh", "#!/bin/sh\ncargo build --release\n");
            executable("scripts/build.sh", 0o755);
            f.write("assets/icon.bin", b"\0new icon");
            f.git(&["add", "."]);
            f.write(
                "scripts/build.sh",
                "#!/bin/sh\ncargo build --release --locked\n",
            );
            executable("scripts/build.sh", 0o644);
            f.write("scripts/test.sh", "#!/bin/sh\ncargo test --locked\n");
            f.write("assets/icon.bin", b"\0local version");
            f.write("README.md", "Building Arbor\n");
            f.write("notes.txt", "two\r\n");
            std::fs::remove_file(f.root.join("reports/notes.md")).unwrap();
            std::fs::remove_dir(f.root.join("reports")).unwrap();
            f.write("reports", "A replacement file\n");
            f.git(&["config", "core.ignorecase", "false"]);
            f.write("zebra.txt", "zebra crossing\n");
            let original = f.root.join("zebra.txt");
            let alternate = f.root.join("zebra.TXT");
            if alternate.exists() {
                std::fs::rename(original, alternate).unwrap();
            } else {
                std::fs::hard_link(original, alternate).unwrap();
            }
            f.write("scripts/setup.sh", "");
            executable("scripts/setup.sh", 0o755);
            std::fs::remove_file(f.root.join("current")).unwrap();
            symlink("scripts/build.sh", f.root.join("current")).unwrap();
            f
        } else if mode == Some("--hunk-probe") {
            let f = arbor_fixtures::Fixture::new("sha256");
            let scroll = |new: bool| {
                (1..=3000)
                    .map(|n| {
                        if new && n % 10 == 5 {
                            format!("log_step_{n}();\n")
                        } else {
                            format!("step_{n}();\n")
                        }
                    })
                    .collect::<String>()
            };
            f.write("src/scroll.rs", scroll(false));
            f.git(&["add", "src/scroll.rs"]);
            f.write("src/client.rs", hunk_text(false, false, false));
            f.git(&["add", "src/client.rs"]);
            f.git(&["commit", "-m", "Initial request"]);
            f.write("src/client.rs", hunk_text(false, false, true));
            f.git(&["add", "src/client.rs"]);
            f.write("src/client.rs", hunk_text(true, true, true));
            f.write("src/scroll.rs", scroll(true));
            f
        } else if mode == Some("--section-probe") {
            let f = arbor_fixtures::Fixture::new("sha256");
            for n in 1..=30 {
                f.write(
                    &format!("src/http/request_{n:02}.rs"),
                    format!("pub const TIMEOUT: u32 = {n};\n"),
                );
            }
            f.git(&["add", "-A"]);
            f.git(&["commit", "-m", "Request timeouts"]);
            for n in 1..=26 {
                f.write(
                    &format!("src/http/request_{n:02}.rs"),
                    format!("pub const TIMEOUT: u32 = {};\n", n + 15),
                );
            }
            f.git(&["add", "-A"]);
            for n in 1..=24 {
                f.write(
                    &format!("src/http/request_{n:02}.rs"),
                    format!("pub const TIMEOUT: u32 = {};\n", n + 45),
                );
            }
            f
        } else if mode == Some("--row-probe") {
            arbor_fixtures::Fixture::mixed("sha256")
        } else if mode == Some("--line-probe") {
            let f = arbor_fixtures::Fixture::new("sha256");
            f.write(
                "src/lib.rs",
                "fn main() {\n    connect(); // 🔌\n    request();\n}\n",
            );
            f.git(&["add", "src/lib.rs"]);
            f.git(&["commit", "-m", "Initial request"]);
            f.write("src/lib.rs", LINE_DISK);
            f
        } else if mode == Some("--module-probe") {
            use arbor_app::store::{Local, Store};
            let f = arbor_fixtures::Fixture::new("sha1");
            f.write("README.md", "Component\n");
            f.git(&["add", "README.md"]);
            f.git(&["commit", "-m", "First version"]);
            let source = f.home().join("source");
            f.git(&["clone", f.root.to_str().unwrap(), source.to_str().unwrap()]);
            for path in ["vendor/assets", "vendor/logging", "vendor/network"] {
                f.git(&["submodule", "add", source.to_str().unwrap(), path]);
            }
            f.git(&["commit", "-am", "Use vendored libraries"]);
            f.git(&["submodule", "deinit", "-f", "--", "vendor/network"]);
            f.write("vendor/assets/README.md", "Second version\n");
            f.git(&[
                "-C",
                "vendor/assets",
                "-c",
                "user.name=Jamie",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-am",
                "Update catalog",
            ]);
            f.git(&["add", "vendor/assets"]);
            f.write("vendor/assets/README.md", "Local edits\n");
            f.write("vendor/assets/icon.svg", "<svg/>\n");
            let child = arbor_git::inspect(&f.root.join("vendor/assets")).unwrap();
            arbor_store::Database::open(&f.home().join("data"))
                .unwrap()
                .library(Local::Remember(std::sync::Arc::new(child), true))
                .unwrap();
            f
        } else if mode == Some("--stash-probe") {
            let f = arbor_fixtures::Fixture::mixed("sha256");
            f.git(&["stash", "push", "-u", "-m", "Retry policy with fixtures"]);
            f.write("README.md", "Atlas guide\n");
            f.write("config/local.toml", "log = false\n");
            f.git(&["add", "config/local.toml"]);
            f.git(&["commit", "-am", "Revise guide"]);
            f.write("README.md", "Reviewed request\n");
            f.git(&["add", "README.md"]);
            f.write("README.md", "Working copy in progress\n");
            f.write(".git/info/attributes", "notes/request.txt text eol=lf\n");
            f.write("notes/request.txt", "Review edge cases\n");
            f
        } else if mode == Some("--review-probe") {
            use std::os::unix::fs::PermissionsExt;
            let f = arbor_fixtures::Fixture::mixed("sha256");
            let hook = ".git/hooks/pre-commit";
            f.write(hook,"#!/bin/sh\nif test ! -e .git/rejected; then touch .git/rejected; exit 1; fi\nexit 0\n");
            std::fs::set_permissions(f.root.join(hook), std::fs::Permissions::from_mode(0o700))
                .unwrap();
            f
        } else if mode == Some("--signature-probe") {
            use std::os::unix::fs::PermissionsExt;
            let f = arbor_fixtures::Fixture::mixed("sha256");
            f.git(&["branch", "-m", "demo/hook"]);
            f.configure_ssh_signer();
            let hook = ".git/hooks/post-commit";
            f.write(
                hook,
                r#"#!/bin/sh
set -eu
old=$(git rev-parse HEAD)
echo invoked >>.git/probe-hook-count
echo "$old" >.git/probe-signed
next=$(git log -1 --format=format:%B | git -c commit.gpgSign=false commit-tree 'HEAD^{tree}' -p 'HEAD^')
git update-ref HEAD "$next" "$old"
"#,
            );
            std::fs::set_permissions(f.root.join(hook), std::fs::Permissions::from_mode(0o700))
                .unwrap();
            f
        } else if mode == Some("--hook-probe") {
            use std::os::unix::fs::PermissionsExt;
            let f = arbor_fixtures::Fixture::mixed("sha1");
            f.git(&["branch", "-m", "demo/hook"]);
            let stop = std::env::var("ARBOR_HOOK_EXIT").ok();
            if let Some(variant) = &stop {
                assert!(matches!(variant.as_str(), "same" | "changed"));
                f.write(".git/probe-unconfirmed", variant);
            }
            let path = ".git/hooks/pre-commit";
            f.write(
                path,
                if stop.as_deref() == Some("same") {
                    "#!/bin/sh\necho invoked >> .git/probe-hook-count\n"
                } else {
                    "#!/bin/sh\necho invoked >> .git/probe-hook-count\ngit add README.md\n"
                },
            );
            std::fs::set_permissions(f.root.join(path), std::fs::Permissions::from_mode(0o700))
                .unwrap();
            f
        } else if mode == Some("--resolve-probe") {
            arbor_fixtures::Fixture::rebase_conflict(true)
        } else if mode == Some("--plan-probe") {
            let f = arbor_fixtures::Fixture::linear();
            f.add_graph();
            f.git(&["switch", "main"]);
            let delays = (1..=260)
                .map(|i| format!("    ({i}, {}),\n", 100 + i * 25))
                .collect::<String>();
            f.write(
                "client.rs",
                format!("const RETRIES: [(u64,u64); 260] = [\n{delays}];\n"),
            );
            for i in 1..=407 {
                f.write(&format!("archive/{i:04}.txt"), "history fixture\n");
            }
            f.git(&["add", "--", "archive"]);
            f.git(&["commit", "-am", "Define retry intervals for the client"]);
            f.git(&["switch", "demo/plan"]);
            f.write("retry.rs", "deferred retry\n");
            f.write("notes.md", "untracked draft\n");
            f.git(&["stash", "push", "-u", "-m", "Try progressive retry delays"]);
            f.git(&[
                "worktree",
                "add",
                "-b",
                "docs/cleanup",
                "../atlas-docs",
                "main",
            ]);
            f.git(&[
                "worktree",
                "add",
                "-b",
                "perf/cache",
                "../atlas-perf",
                "main",
            ]);
            f.git(&[
                "worktree",
                "lock",
                "--reason",
                "Review on external drive",
                "../atlas-perf",
            ]);
            f
        } else {
            let f = arbor_fixtures::Fixture::mixed("sha1");
            f.git(&["worktree", "add", "--detach", "../atlas-review", "HEAD"]);
            f
        };
        let before_refs = (mode == Some("--ref-probe")).then(|| {
            (
                fixture.git(&["rev-parse", "refs/tags/v1.2.0"]),
                fixture.git(&["rev-parse", "HEAD", "main", "ops/docs"]),
                fixture.git(&["ls-files", "--stage", "-z"]),
            )
        });
        let saved_stash = (mode == Some("--stash-probe")).then(|| {
            (
                fixture.git(&["rev-parse", "refs/stash"]),
                fixture.git(&["write-tree"]),
            )
        });
        let recorded = (mode == Some("--review-probe")).then(|| fixture.git(&["write-tree"]));
        let direct = mode == Some("--commit-probe");
        let direct_before = direct.then(|| {
            (
                fixture.git(&["write-tree"]),
                fixture.git(&["rev-parse", "HEAD"]),
            )
        });
        let fixture = std::sync::Arc::new(fixture);
        let history = mode == Some("--history-probe");
        let discard = mode == Some("--discard-probe");
        let index_before = discard.then(|| fixture.git(&["ls-files", "--stage", "-z"]));
        let publish = mode == Some("--publish-probe");
        let sections = mode == Some("--section-probe");
        let stash = mode == Some("--stash-probe");
        let external = (observation
            || history
            || discard
            || direct
            || publish
            || sections
            || stash)
            .then(|| {
                let fixture = fixture.clone();
                std::thread::spawn(move || {
                    if stash {
                        let start = std::time::Instant::now();
                        while !fixture.home().join("hide-change").exists() {
                            assert!(start.elapsed().as_secs() < 35);
                            std::thread::sleep(std::time::Duration::from_millis(15));
                        }
                        fixture.git(&["update-index", "--assume-unchanged", "config/local.toml"]);
                        fixture.write("config/local.toml", "unlisted edit\n");
                        std::fs::write(fixture.home().join("change-hidden"), []).unwrap();
                    } else if sections {
                        let start = std::time::Instant::now();
                        while !fixture.home().join("edit-index").exists() {
                            assert!(start.elapsed().as_secs() < 35);
                            std::thread::sleep(std::time::Duration::from_millis(15));
                        }
                        let path = "src/http/request_10.rs";
                        let before = std::fs::read(fixture.root.join(path)).unwrap();
                        fixture.write(path, "pub const TIMEOUT: u32 = 910;\n");
                        fixture.git(&["add", "--", path]);
                        fixture.write(path, before);
                        fixture.write("src/http/request_10_extra.rs", "// New untracked path\n");
                        std::fs::write(fixture.home().join("edited-index"), []).unwrap();
                    } else if publish {
                        let start = std::time::Instant::now();
                        while !fixture.root.join(".git/advance-public").exists() {
                            assert!(start.elapsed().as_secs() < 35);
                            std::thread::sleep(std::time::Duration::from_millis(15));
                        }
                        assert_eq!(
                            fixture.git(&["rev-parse", "HEAD"]),
                            fixture.git(&["rev-parse", "@{upstream}"])
                        );
                        let next = fixture.git(&[
                            "commit-tree",
                            "main^{tree}",
                            "-p",
                            "HEAD",
                            "-m",
                            "Restore default retry policy",
                        ]);
                        let spec = format!(
                            "{}:refs/heads/fix/retry-cap",
                            std::str::from_utf8(&next).unwrap().trim()
                        );
                        // A peer updates the endpoint without refreshing our tracking ref.
                        let url = fixture.home().join("public.git");
                        fixture.git(&["push", url.to_str().unwrap(), &spec]);
                        assert_eq!(
                            fixture.git(&["rev-parse", "@{upstream}"]),
                            fixture.git(&["rev-parse", "HEAD"])
                        );
                        fixture.write(".git/advanced-public", next);
                    } else if direct {
                        let start = std::time::Instant::now();
                        let wait = |name: &str| {
                            while !fixture.root.join(".git").join(name).exists() {
                                assert!(start.elapsed().as_secs() < 35);
                                std::thread::sleep(std::time::Duration::from_millis(15));
                            }
                        };
                        wait("advance");
                        fixture.git(&["commit", "--allow-empty", "-m", "Peer work"]);
                        fixture.write(".git/advanced", "");
                        wait("move-main");
                        fixture.git(&["branch", "-f", "main", "HEAD"]);
                        fixture.write(".git/moved-main", "");
                        wait("rename-main");
                        fixture.git(&["branch", "-m", "main", "archive"]);
                        fixture.write(".git/renamed-main", "");
                    } else if discard {
                        let start = std::time::Instant::now();
                        while !std::fs::read(fixture.root.join("README.md"))
                            .is_ok_and(|b| b == b"Atlas\n")
                        {
                            assert!(start.elapsed().as_secs() < 35);
                            std::thread::sleep(std::time::Duration::from_millis(15));
                        }
                        // Wait for the write receipt so this exercises a *later* edit.
                        use arbor_app::operations::Journal;
                        let db = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
                        let repo = arbor_git::inspect(&fixture.root).unwrap();
                        while !db.archives(&repo).unwrap().iter().any(|a| {
                            a.path.as_ref().is_some_and(|p| p.bytes() == b"README.md")
                                && a.expected.is_some()
                        }) {
                            assert!(start.elapsed().as_secs() < 35);
                            std::thread::sleep(std::time::Duration::from_millis(15));
                        }
                        fixture.write("README.md", "Later edit\n");
                        while !fixture.root.join(".git/check-recovery").exists() {
                            assert!(start.elapsed().as_secs() < 35);
                            std::thread::sleep(std::time::Duration::from_millis(15));
                        }
                        let items = db.archives(&repo).unwrap();
                        assert_eq!(items.len(), 2);
                        let dir = fixture.home().join("data");
                        let first = dir.join(&items[0].locator);
                        let mut bytes = std::fs::read(&first).unwrap();
                        bytes[0] ^= 1;
                        std::fs::write(first, bytes).unwrap();
                        std::fs::rename(
                            dir.join(&items[1].locator),
                            dir.join(format!("{}.removing", items[1].locator)),
                        )
                        .unwrap();
                        fixture.git(&["update-ref", "refs/arbor/recovery/73-0", "HEAD"]);
                        assert!(!db.allow_copies(Some(false)).unwrap());
                        fixture.write(".git/recovery-ready", "");
                    } else {
                        external_edits(&fixture, handoff, history)
                    }
                })
            });
        let git = if mode == Some("--open-probe") {
            let launcher = fixture.git_script(
                r#"set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1 GIT_ALLOW_PROTOCOL=
case " $* " in
    *" clone "*" https://host.invalid/team/checkout.git "*)
        echo attempt >> "$HOME/checkout-attempts"
        GIT_ALLOW_PROTOCOL=file /usr/bin/git clone -q --no-checkout -- "$HOME/Archive.git" .
        /usr/bin/git remote set-url origin https://host.invalid/team/checkout.git
        exit 0 ;;
    *" checkout-index --all --index "*)
        echo partial >notes
        echo ready >"$HOME/checkout-paused"
        sleep 18
        exit 1 ;;
    *" clone "*)
        echo retained >notes
        echo attempt >> "$HOME/clone-attempts"
        printf 'private-marker\nReceiving objects:  48%% (48/100), 7.42 MiB | 1.00 MiB/s\r' >&2
        sleep 18
        exit 1 ;;
esac
exec /usr/bin/git "$@"
"#,
            );
            arbor_git::Runner::new(launcher, fixture.home().to_owned()).unwrap()
        } else if mode == Some("--resolve-probe")
            && std::env::var_os("ARBOR_RESOLUTION_EXIT").is_some()
        {
            let fail = std::env::var("ARBOR_RESOLUTION_EXIT").unwrap();
            assert!(matches!(fail.as_str(), "before" | "after"));
            std::fs::write(fixture.home().join("fail"), fail).unwrap();
            let launcher = fixture.git_script(
                r#"set -e
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1 GIT_ALLOW_PROTOCOL=file
case " $* " in
    *" add --force --sparse "*)
        if [ "$(cat "$HOME/fail")" = before ]; then
            echo before >> "$HOME/attempts"
            exit 73
        fi ;;
    *" update-index "*)
        echo after >> "$HOME/attempts"
        /usr/bin/git "$@"
        exit 73 ;;
esac
exec /usr/bin/git "$@"
"#,
            );
            arbor_git::Runner::new(launcher, fixture.home().to_owned()).unwrap()
        } else if mode == Some("--hook-probe") {
            // Keep the private tree calculation in flight until AppKit has
            // rendered the progress hint. Never delay the real Git binary.
            let launcher = fixture.git_script(
                r#"set -eu
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1 GIT_ALLOW_PROTOCOL=file
case " $* " in
    *" write-tree "*)
        for n in $(seq 1 100); do
            if [ -f .git/preparation-shown ]; then break; fi
            sleep 0.05
        done
        test -f .git/preparation-shown ;;
    *" commit -F - "*)
        if [ -f .git/probe-unconfirmed ]; then
            /usr/bin/git "$@"
            # An unrelated writer stages another change before the caller
            # gets a nonzero exit. The old draft must not authorize it.
            /usr/bin/git add -- src/http/retry.rs
            exit 71
        fi ;;
esac
exec /usr/bin/git "$@"
"#,
            );
            arbor_git::Runner::new(launcher, fixture.home().to_owned()).unwrap()
        } else if mode == Some("--slow-probe") {
            use std::os::unix::fs::PermissionsExt;
            let path = fixture.home().join("slow-git");
            std::fs::write(
                &path,
                r#"#!/bin/sh
unset XDG_CONFIG_HOME
export GIT_CONFIG_NOSYSTEM=1
for arg in "$@"; do
    if [ "$arg" = status ]; then
        : > "$HOME/started"
        if [ -f "$HOME/truncate" ] && [ ! -f "$HOME/truncated" ]; then
            : > "$HOME/truncated"
            printf '# branch.oid (initial)\000# branch.head main\000? README.md\000? src/http/retry.rs\000? incom'
            exit 0
        fi
        sleep 5
        break
    fi
done
exec /usr/bin/git "$@"
"#,
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            arbor_git::Runner::new(path, fixture.home().to_owned()).unwrap()
        } else {
            arbor_git::Runner::isolated(fixture.home()).unwrap()
        };
        let db = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
        #[cfg(debug_assertions)]
        if mode == Some("--row-probe") {
            // Leave a real batch receipt without a result, as if the writer
            // exited after recording its intention and before starting Git.
            use arbor_app::{
                Answer, Cancellation, GitRead, Query,
                operations::{Action, Journal, Plan},
            };
            use std::sync::Arc;
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let repo = Arc::new(arbor_git::inspect(&fixture.root).unwrap());
                    let token = Cancellation::default();
                    let state = Arc::new(git.snapshot(repo, &token).await.unwrap());
                    let changes = state
                        .status
                        .changes
                        .iter()
                        .filter(|c| c.side == arbor_domain::Side::Unstaged)
                        .cloned()
                        .collect();
                    let Answer::Batch(s, patches) =
                        git.read(Query::Batch(state, changes), token).await.unwrap()
                    else {
                        panic!()
                    };
                    drop(db.begin(&Plan::new(s, Action::Batch(patches))).unwrap());
                });
        }
        if mode == Some("--plan-probe") {
            use arbor_app::store::{Local, Store};
            fixture.git(&[
                "worktree",
                "add",
                "-b",
                "review/notes",
                "../atlas-review",
                "main",
            ]);
            let peer = arbor_git::inspect(&fixture.home().join("atlas-review")).unwrap();
            std::fs::write(peer.git_dir.canonical.join("draft"), "private notes").unwrap();
            db.library(Local::Remember(std::sync::Arc::new(peer), true))
                .unwrap();
        }
        if mode == Some("--settings-probe") {
            use arbor_app::store::{Local, Store};
            for name in ["saved", "favorite"] {
                fixture.git(&["worktree", "add", "--detach", &format!("../{name}"), "HEAD"]);
                let repo =
                    std::sync::Arc::new(arbor_git::inspect(&fixture.home().join(name)).unwrap());
                db.library(Local::Remember(repo.clone(), true)).unwrap();
                if name == "favorite" {
                    db.library(Local::TogglePin(repo.root.canonical.clone()))
                        .unwrap();
                } else {
                    db.draft(&repo, b"topic", Some((12, "retained".into())))
                        .unwrap();
                }
            }
        }
        if mode == Some("--message-probe") {
            use arbor_app::{
                message::{Request, Target},
                store::Store,
            };
            let id = |rev: &str| {
                arbor_domain::Oid::parse(fixture.git(&["rev-parse", rev]).trim_ascii()).unwrap()
            };
            let old = id("HEAD");
            let tree = id("HEAD^{tree}");
            let parent = id("HEAD^");
            let topic = id("topic");
            let docs = id("docs");
            // Reject the first edit of each mode, then permit the correction.
            assert!(std::process::Command::new("/usr/bin/sqlite3").args(["-init","/dev/null"]).arg(fixture.home().join("data/Arbor.sqlite"))
                .arg("CREATE TRIGGER fail_message BEFORE INSERT ON drafts WHEN NEW.message='Reject this edit' BEGIN SELECT RAISE(ABORT,'fixture failure'); END;")
                .status().unwrap().success());
            arbor_macos::run(git, db, Some(fixture.root.clone()), true);
            let repo = arbor_git::inspect(&fixture.root).unwrap();
            let saved = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            let load = |tip, incoming| {
                saved
                    .message(
                        &repo,
                        Request::Load(Target {
                            branch: b"fix/retry-cap".to_vec(),
                            tip,
                            incoming,
                        }),
                    )
                    .unwrap()
            };
            let amended = id("HEAD^");
            assert_ne!(amended, old);
            assert_eq!(id("HEAD^^"), parent);
            assert_eq!(id("HEAD^^{tree}"), tree);
            assert_eq!(id("HEAD^2"), topic.clone());
            assert_eq!(
                fixture.git(&["log", "-1", "--format=%an", "HEAD^"]),
                b"Casey Park\n"
            );
            assert_eq!(
                fixture.git(&["log", "-1", "--format=%B", "HEAD^"]),
                "Cap retry delays\n\nLimit the wait to 5 s. 📎\n\n".as_bytes()
            );
            assert_eq!(
                fixture.git(&["log", "-1", "--format=%B"]),
                "Merge retry logging\n\nInclude the timeout trace.\n\n".as_bytes()
            );
            assert_eq!(
                saved.draft(&repo, b"fix/retry-cap", None).unwrap().1,
                "Ordinary draft\n\n"
            );
            assert!(load(old, None).message.is_empty());
            assert!(load(amended.clone(), Some(topic)).message.is_empty());
            assert_eq!(load(amended, Some(docs)).message, "Merge documentation");
            assert!(fixture.git(&["status", "--porcelain"]).is_empty());
            eprintln!(
                "Verified restored and retired messages, amended author, tree, parents, original ordinary draft and separate merge target."
            );
            return;
        }
        if mode == Some("--draft-probe") {
            use arbor_app::store::Store;
            let home = fixture.home().to_owned();
            let sql = move |statement: &str| {
                assert!(
                    std::process::Command::new("/usr/bin/sqlite3")
                        .args(["-init", "/dev/null", "-cmd", ".timeout 5000"])
                        .arg(home.join("data/Arbor.sqlite"))
                        .arg(statement)
                        .status()
                        .unwrap()
                        .success()
                );
            };
            sql(
                "CREATE TRIGGER fail_save BEFORE INSERT ON drafts BEGIN SELECT RAISE(ABORT,'fixture failure'); END;",
            );
            let home = fixture.home().to_owned();
            let path = fixture.root.clone();
            let repair = std::thread::spawn(move || {
                let start = std::time::Instant::now();
                let wait = |marker: &str| {
                    while !home.join(marker).exists() {
                        assert!(start.elapsed().as_secs() < 35);
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                };
                wait("repair");
                sql("DROP TRIGGER fail_save;");
                std::fs::write(home.join("repaired"), []).unwrap();
                wait("switch");
                fixture.git(&["switch", "-c", "docs/save"]);
                std::fs::write(home.join("second"), []).unwrap();
                wait("back");
                fixture.git(&["switch", "fix/retry-cap"]);
                fixture.git(&["commit", "--allow-empty", "-m", "External advance"]);
                fixture.git(&["add", "README.md"]);
                std::fs::write(home.join("first"), []).unwrap();
                fixture
            });
            arbor_macos::run(git, db, Some(path), true);
            let fixture = repair.join().unwrap();
            let repo = arbor_git::inspect(&fixture.root).unwrap();
            let saved = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            assert_eq!(
                saved.draft(&repo, b"docs/save", None).unwrap().1,
                "Second branch\n\nSeparate description"
            );
            assert_eq!(
                saved.draft(&repo, b"fix/retry-cap", None).unwrap().1,
                "Final 🔖\n\nDraft on close"
            );
            assert_eq!(
                fixture.git(&["diff", "--cached", "--name-only"]),
                b"README.md\n"
            );
            let base = String::from_utf8(fixture.git(&["rev-parse", "HEAD^"])).unwrap();
            let earlier = saved
                .commit_draft(
                    &repo,
                    arbor_app::drafts::Request::Load(b"fix/retry-cap".to_vec()),
                )
                .unwrap();
            assert_eq!(earlier.base.as_deref(), Some(base.trim()));
            assert_eq!(fixture.git(&["rev-list", "--count", "HEAD"]), b"3\n");
            assert_eq!(
                fixture.git(&["log", "-1", "--format=%s"]),
                b"External advance\n"
            );
            assert_eq!(
                fixture.git(&["log", "-1", "--format=%B", "HEAD^"]),
                "Cap retry delay\n\nKeep the limit configurable 🔖\n\n".as_bytes()
            );
            return;
        }
        if mode == Some("--open-probe") {
            use arbor_app::store::Store;
            let home = fixture.home().canonicalize().unwrap();
            fixture.git(&[
                "clone",
                "--bare",
                fixture.root.to_str().unwrap(),
                home.join("Archive.git").to_str().unwrap(),
            ]);
            let project = home.join("Atlas Notes");
            std::fs::create_dir_all(project.join("src")).unwrap();
            let path = project.join("src/notes.txt");
            std::fs::write(&path, b"Keep my notes\n").unwrap();
            std::os::unix::fs::symlink(project.join("src"), home.join("Notes shortcut")).unwrap();
            std::fs::create_dir(home.join("Empty Folder")).unwrap();
            fixture.git(&["config", "--global", "init.defaultBranch", "trunk"]);
            let reftable = std::env::var_os("ARBOR_OPEN_REFTABLE").is_some();
            if reftable {
                fixture.git(&["config", "--global", "init.defaultRefFormat", "reftable"]);
            }
            let partial = home.join("Pending checkout");
            std::fs::create_dir(&partial).unwrap();
            std::fs::write(partial.join("notes"), b"Unfinished\n").unwrap();
            let (notice, lease) = db.begin_setup(partial.clone(), true).unwrap();
            db.bind_setup(&notice, &arbor_git::identity(&partial).unwrap())
                .unwrap();
            drop(lease);
            let moved = home.join("Moved checkout");
            std::fs::rename(&partial, &moved).unwrap();
            std::fs::create_dir(&partial).unwrap();
            std::fs::write(partial.join("notes"), b"Replacement").unwrap();
            drop(db.begin_setup(home.join("Earlier project"), false).unwrap());
            let active = home.join("Active checkout");
            let (live, guard) = db.begin_setup(active.clone(), true).unwrap();
            let stage = home.join(".arbor-clone-Wq3Uo4Hj2K01U16S");
            std::fs::create_dir(&stage).unwrap();
            let live = db
                .bind_setup(&live, &arbor_git::identity(&stage).unwrap())
                .unwrap();
            arbor_macos::run(git, db, Some(project.clone()), true);
            assert_eq!(std::fs::read(moved.join("notes")).unwrap(), b"Unfinished\n");
            let reopened = arbor_store::Database::open(&home.join("data")).unwrap();
            let notices = reopened.setup_notices().unwrap();
            assert_eq!(notices.len(), 3);
            let checkout = home.join("Unfinished checkout");
            assert_eq!(notices[2].destination, checkout);
            assert!(!notices[2].active && notices[2].cloning);
            assert_eq!(
                reopened.verify_setup(&notices[2], &checkout).unwrap(),
                checkout
            );
            assert_eq!(std::fs::read(checkout.join("notes")).unwrap(), b"partial\n");
            assert!(!checkout.join(".git/index").exists());
            assert_eq!(
                std::fs::read(home.join("checkout-attempts")).unwrap(),
                b"attempt\n"
            );
            assert_eq!(
                fixture.git(&["-C", checkout.to_str().unwrap(), "rev-parse", "HEAD"]),
                fixture.git(&[
                    "-C",
                    home.join("Archive.git").to_str().unwrap(),
                    "rev-parse",
                    "HEAD"
                ])
            );
            reopened.dismiss_setup(&notices[2]).unwrap();
            eprintln!(
                "Verified checkout cancellation after transfer, retained HEAD, partial files and reminder."
            );
            assert_eq!(
                std::fs::read(partial.join("notes")).unwrap(),
                b"Replacement"
            );
            assert!(notices[1].directory.is_some());
            assert_eq!(notices[1].destination, home.join("Retry later"));
            assert!(!notices[1].active && notices[1].cloning);
            assert_eq!(
                std::fs::read(home.join("Retry later/notes")).unwrap(),
                b"retained\n"
            );
            assert_eq!(
                std::fs::read(home.join("clone-attempts")).unwrap(),
                b"attempt\n"
            );
            reopened.dismiss_setup(&notices[1]).unwrap();
            assert_eq!(notices[0].attempt, live.attempt);
            assert!(notices[0].active);
            drop(guard);
            reopened.dismiss_setup(&live).unwrap();
            assert!(reopened.setup_notices().unwrap().is_empty());
            eprintln!(
                "Verified setup reminder review, active lock, dismissal and preserved partial checkout."
            );
            if reftable {
                assert!(project.join(".git/reftable").is_dir());
                eprintln!("Verified reftable storage in the initialized project.");
            }
            assert_eq!(project.read_dir().unwrap().count(), 2);
            assert_eq!(std::fs::read(path).unwrap(), b"Keep my notes\n");
            assert!(!home.join("Empty Folder/.git").exists());
            let name = project.to_str().unwrap();
            assert_eq!(
                fixture.git(&["-C", name, "symbolic-ref", "HEAD"]),
                b"refs/heads/feature/start\n"
            );
            assert!(fixture.git(&["-C", name, "ls-files", "--stage"]).is_empty());
            let saved = arbor_store::Database::open(&home.join("data")).unwrap();
            assert!(
                saved
                    .trusted(&arbor_git::inspect(&project).unwrap())
                    .unwrap()
            );
            assert!(
                !saved
                    .trusted(&arbor_git::inspect(&home.join("atlas-review")).unwrap())
                    .unwrap()
            );
            eprintln!(
                "Verified saved trust, temporary linked checkout trust, selected initial branch, original bytes and empty index after reopening storage."
            );
            return;
        }
        arbor_macos::run(git, db, Some(fixture.root.clone()), true);
        if mode == Some("--signature-probe") {
            let original = std::fs::read_to_string(fixture.root.join(".git/probe-signed")).unwrap();
            let original = original.trim();
            fixture.git(&["verify-commit", original]);
            assert!(
                !fixture
                    .command()
                    .args(["verify-commit", "HEAD"])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            let details =
                |id| fixture.git(&["show", "-s", "--format=%T %P %an %ae %cn %ce %B", id]);
            assert_eq!(details(original), details("HEAD"));
            eprintln!(
                "Confirmed a real SSH signature and unsigned replacement with matching tree, parents, identities and message."
            );
        }
        if mode == Some("--resolve-probe")
            && let Ok(when) = std::env::var("ARBOR_RESOLUTION_EXIT")
        {
            use arbor_app::operations::Journal;
            let repo = arbor_git::inspect(&fixture.root).unwrap();
            let saved = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            let log = saved.activity(&repo).unwrap();
            assert_eq!(log.len(), 1);
            assert_eq!(log[0].phase, "Uncertain");
            assert_eq!(
                saved.read_copy(&repo, log[0].copies[0].0).unwrap(),
                b"External edit\n"
            );
            let read = |name: &str| std::fs::read(fixture.home().join(name)).unwrap();
            assert_eq!(read("attempts"), format!("{when}\n").as_bytes());
            assert_eq!(
                std::fs::read(fixture.root.join("src/http/retry.rs")).unwrap(),
                read("draft.txt")
            );
            assert!(fixture.root.join(".git/rebase-merge").is_dir());
            assert_eq!(fixture.git(&["ls-files", "-u"]).is_empty(), when == "after");
            if when == "after" {
                assert_eq!(
                    fixture.git(&["show", ":src/http/retry.rs"]),
                    read("draft.txt")
                );
            }
            eprintln!(
                "Compared disk, index, interrupted rebase and protected external edit after reopening Activity."
            );
        }
        if mode == Some("--hook-probe") {
            use arbor_app::store::Store;
            let repo = arbor_git::inspect(&fixture.root).unwrap();
            let saved = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            assert!(
                saved
                    .draft(&repo, b"demo/hook", None)
                    .unwrap()
                    .1
                    .starts_with("Verify retry limits")
            );
            assert_eq!(fixture.git(&["rev-list", "--count", "HEAD"]), b"2\n");
            if fixture.root.join(".git/probe-unconfirmed").exists() {
                assert_eq!(
                    fixture.git(&["diff", "--cached", "--name-only"]),
                    b"src/http/retry.rs\n"
                );
            }
        }
        if let Some(external) = external {
            external.join().unwrap();
        }
        if publish {
            let url = fixture.home().join("public.git");
            let dest = fixture.git(&[
                "--git-dir",
                url.to_str().unwrap(),
                "rev-parse",
                "fix/retry-cap",
            ]);
            assert_eq!(
                dest,
                std::fs::read(fixture.root.join(".git/advanced-public")).unwrap()
            );
            assert_eq!(
                fixture.git(&["rev-parse", "@{upstream}^"]),
                fixture.git(&["rev-parse", "HEAD"])
            );
            assert_eq!(
                fixture.git(&["rev-parse", "--symbolic-full-name", "@{upstream}"]),
                b"refs/remotes/origin/fix/retry-cap\n"
            );
            assert_eq!(
                fixture.git(&["rev-parse", "main"]),
                fixture.git(&["--git-dir", url.to_str().unwrap(), "rev-parse", "main"])
            );
            use arbor_app::operations::Journal;
            let db = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            let repo = arbor_git::inspect(&fixture.root).unwrap();
            let log = db.activity(&repo).unwrap();
            assert_eq!(
                log.iter()
                    .map(|e| (e.title.as_str(), e.phase.as_str()))
                    .collect::<Vec<_>>(),
                vec![
                    ("Fetch", "Applied"),
                    ("Push", "Failed"),
                    ("Publish", "Applied")
                ]
            );
            let sent = log[2].sent.as_ref().unwrap();
            let observation = sent.observation.as_ref().unwrap();
            assert_eq!(observation.version, 1);
            assert_eq!(
                observation.tip.as_ref().unwrap().full().as_bytes(),
                dest.trim_ascii()
            );
            assert_eq!(log[2].phase, "Applied");
            eprintln!(
                "Verified Publish, stopped Push, reviewed Fetch, local comparison, Cancel during replacement and exact remote check."
            );
        }
        if let Some((tag, tips, index)) = before_refs {
            assert!(
                fixture
                    .git(&[
                        "for-each-ref",
                        "refs/heads/feature/retry",
                        "refs/tags/v1.2.0"
                    ])
                    .is_empty()
            );
            assert_eq!(
                fixture.git(&["rev-parse", "HEAD", "main", "ops/docs"]),
                tips
            );
            assert_eq!(fixture.git(&["ls-files", "--stage", "-z"]), index);
            let recovered = fixture.git(&[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/arbor/recovery/",
            ]);
            let objects: Vec<_> = recovered.trim_ascii().split(|b| *b == b'\n').collect();
            assert_eq!(objects.len(), 2);
            assert!(
                objects.contains(&tag.trim_ascii())
                    && objects.contains(&fixture.git(&["rev-parse", "main"]).trim_ascii())
            );
        }
        if mode == Some("--pick-probe") {
            use arbor_app::operations::Journal;
            assert_eq!(fixture.git(&["symbolic-ref", "HEAD"]), b"refs/heads/main\n");
            assert_eq!(fixture.git(&["rev-list", "--count", "HEAD"]), b"7\n");
            assert_eq!(
                fixture.git(&["rev-parse", "HEAD^2"]),
                fixture.git(&["rev-parse", "release/notes"])
            );
            assert_eq!(
                fixture.git(&["show", "HEAD:release.txt"]),
                b"Retry settings\n"
            );
            assert_eq!(
                fixture.git(&["diff", "--name-only", "HEAD^", "HEAD"]),
                b"release.txt\n"
            );
            assert_eq!(
                fixture.git(&["rev-parse", "HEAD~3^{tree}"]),
                fixture.git(&["rev-parse", "fix/retry-cap~1^{tree}"])
            );
            assert_eq!(
                fixture.git(&["rev-parse", "HEAD~2^{tree}"]),
                fixture.git(&["rev-parse", "HEAD~4^{tree}"])
            );
            assert_eq!(
                fixture.git(&["log", "--format=%an", "-3", "HEAD^"]),
                b"Casey Park\nJamie Lee\nCasey Park\n"
            );
            for path in ["src/http/retry.rs", "README.md", "fixtures/trace.json"] {
                assert_eq!(
                    fixture.git(&["show", &format!("HEAD:{path}")]),
                    fixture.git(&["show", &format!("fix/retry-cap:{path}")])
                );
            }
            assert_eq!(
                fixture.git(&["show", "HEAD:tests/retry_test.rs"]),
                b"test first_delay\n"
            );
            assert!(fixture.git(&["status", "--porcelain"]).is_empty());
            let db = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            let repo = arbor_git::inspect(&fixture.root).unwrap();
            let log = db.activity(&repo).unwrap();
            assert_eq!(
                std::fs::read(fixture.home().join("saved-notes")).unwrap(),
                b"Private notes
"
            );
            assert_eq!(log.len(), 7);
            assert_eq!(log[1].title, "Merge");
            assert_eq!(log[1].phase, "Failed");
            assert!(log[1].protections.is_empty());
            assert_eq!(log[1].before, log[0].before);
            for (i, (entry, verb)) in log
                .iter()
                .enumerate()
                .filter_map(|(index, entry)| (index != 1).then_some(entry))
                .zip([
                    "Merge",
                    "Continue",
                    "Resolve conflict",
                    "Cherry-pick",
                    "Revert",
                    "Cherry-pick",
                ])
                .enumerate()
            {
                assert_eq!(entry.title, verb);
                assert_eq!(
                    entry.phase,
                    if matches!(i, 2 | 3) {
                        "Paused"
                    } else {
                        "Applied"
                    }
                );
                if i != 2 {
                    assert_eq!(entry.protections.len(), 1);
                }
            }
            eprintln!(
                "Verified native source selection, distinct authors, inverse tree, conflict result, unchanged branch, unchanged revert, ignored file refusal, fresh two-parent merge, clean status and seven journal entries."
            );
        }
        if let Some((tree, parent)) = direct_before {
            assert_eq!(fixture.git(&["rev-parse", "HEAD^^"]), parent);
            assert_eq!(fixture.git(&["rev-parse", "HEAD^^{tree}"]), tree);
            assert_eq!(
                fixture.git(&["log", "-2", "--format=%s"]),
                b"Peer work\nCap retry delays\n"
            );
            assert_eq!(fixture.git(&["write-tree"]), tree);
            assert!(
                std::fs::read(fixture.root.join("src/http/retry.rs"))
                    .unwrap()
                    .ends_with(b"log = true\n")
            );
            eprintln!(
                "Verified one local commit, exact index tree, parent and remaining edits after an external commit."
            );
        }
        if mode == Some("--settings-probe") {
            assert_eq!(
                fixture.git(&["config", "--local", "user.name"]),
                b"Jamie Lee\n"
            );
            assert_eq!(
                fixture.git(&["config", "--global", "user.name"]),
                b"Default Name\n"
            );
            use arbor_app::store::{Local, Store};
            let db = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            let saved = arbor_git::inspect(&fixture.home().join("saved")).unwrap();
            let rows = db.library(Local::Bookmarks).unwrap();
            assert_eq!(rows.len(), 2);
            assert!(
                rows.iter()
                    .any(|r| r.path.ends_with("favorite") && r.trusted && r.pinned)
            );
            assert!(rows.iter().any(|r| r.path.ends_with("atlas") && r.trusted));
            assert!(!db.trusted(&saved).unwrap());
            assert_eq!(
                db.draft(&saved, b"topic", None).unwrap(),
                (12, "retained".into())
            );
            println!(
                "Verified both scopes, protected open and pinned checkouts, cleared location, retained files and draft."
            );
        }
        if let Some(expected) = index_before {
            use arbor_app::operations::Journal;
            use std::os::unix::fs::PermissionsExt;
            let db = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            let repo = arbor_git::inspect(&fixture.root).unwrap();
            let entries = db.activity(&repo).unwrap();
            assert_eq!(entries.len(), 7);
            assert!(
                entries[..2]
                    .iter()
                    .all(|r| r.phase == "Failed" && r.copies.is_empty())
            );
            assert_eq!(entries[2].title, "Preserve recovery commit");
            assert!(entries[2..].iter().all(|r| r.phase == "Applied"));
            assert!(!db.allow_copies(None).unwrap());
            let exported = fixture.home().join("saved-edit");
            assert_eq!(std::fs::read(&exported).unwrap(), b"Later edit\n");
            assert_eq!(
                exported.metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fixture.git(&["symbolic-ref", "HEAD"]),
                b"refs/heads/fix/retry-cap\n"
            );
            let expected_id = fixture.git(&["rev-parse", "main"]);
            for name in [
                "HEAD",
                "refs/arbor/recovery/73-0",
                "refs/heads/recovery/previous-tip",
            ] {
                assert_eq!(fixture.git(&["rev-parse", name]), expected_id);
            }
            let items = db.archives(&repo).unwrap();
            assert_eq!(items.len(), 2);
            assert!(db.read_copy(&repo, items[0].id).is_err());
            assert_eq!(
                db.read_copy(&repo, items[1].id).unwrap(),
                std::fs::read(fixture.root.join("src/http/retry.rs")).unwrap()
            );
            assert_eq!(fixture.git(&["ls-files", "--stage", "-z"]), expected);
            assert_eq!(
                std::fs::read(fixture.root.join("src/http/retry.rs")).unwrap(),
                b"delay = min(base * factor, cap)\nlog = true\n"
            );
            assert_eq!(
                std::fs::read(fixture.root.join("README.md")).unwrap(),
                b"Later edit\n"
            );
            let restored = fixture.root.join("tools/run.sh");
            assert_eq!(
                restored.metadata().unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(std::fs::read(restored).unwrap(), b"#!/bin/sh\ncargo run\n");
            println!(
                "Verified cancellation, mixed discard, in-place restore, later edit protection, recreated executable, intact index, unavailable damaged copy, export-only interrupted cleanup, canceled recovery and preservation on a new branch without switching. Canceled and then saved a separate copy after blocked discard."
            );
        }
        if mode == Some("--whole-probe") {
            use arbor_app::operations::Journal;
            use std::os::unix::fs::PermissionsExt;
            let db = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            let repo = arbor_git::inspect(&fixture.root).unwrap();
            let log = db.activity(&repo).unwrap();
            assert_eq!(log.len(), 2);
            assert!(log.iter().all(|r| r.copies.is_empty()));
            assert!(fixture.git(&["ls-files", "-u"]).is_empty());
            assert!(fixture.git(&["ls-files", "--", "obsolete.md"]).is_empty());
            assert!(!fixture.root.join("obsolete.md").exists());
            assert!(
                fixture
                    .git(&["ls-files", "--stage", "run.sh"])
                    .starts_with(b"100755 ")
            );
            assert!(fixture.git(&["show", ":run.sh"]).is_empty());
            let path = fixture.root.join("run.sh");
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o700);
            assert!(std::fs::read(path).unwrap().is_empty());
            assert_eq!(
                fixture.git(&["rev-parse", "MERGE_HEAD"]),
                fixture.git(&["rev-parse", "incoming"])
            );
            println!(
                "Verified cancelled review, deletion, restored empty executable, two journal entries without synthetic backups and paused merge."
            );
        }
        if mode == Some("--mode-probe") {
            use std::os::unix::fs::PermissionsExt;
            assert!(
                fixture
                    .git(&["ls-files", "-s", "scripts/build.sh"])
                    .starts_with(b"100755 ")
            );
            assert_eq!(
                fixture.git(&["show", ":scripts/build.sh"]),
                b"#!/bin/sh\ncargo build --release\n"
            );
            let script = fixture.root.join("scripts/build.sh");
            assert_eq!(
                script.metadata().unwrap().permissions().mode() & 0o777,
                0o644
            );
            assert_eq!(
                std::fs::read(script).unwrap(),
                b"#!/bin/sh\ncargo build --release --locked\n"
            );
            assert_eq!(fixture.git(&["show", ":assets/icon.bin"]), b"\0new icon");
            assert_eq!(fixture.git(&["show", ":zebra.txt"]), b"one zebra\n");
            assert_eq!(
                std::fs::read(fixture.root.join("zebra.TXT")).unwrap(),
                b"zebra crossing\n"
            );
            assert_eq!(fixture.git(&["show", ":current"]), b"scripts/test.sh");
            assert_eq!(
                fixture.git(&["show", ":reports/notes.md"]),
                b"keep the staged version\n"
            );
            println!(
                "Verified unchanged directory entry, staged modes, link and binary, and working script."
            );
        }
        if mode == Some("--hunk-probe") {
            assert_eq!(
                fixture.git(&["show", ":src/scroll.rs"]),
                fixture.git(&["show", "HEAD:src/scroll.rs"])
            );
            assert_eq!(
                fixture.git(&["show", ":src/client.rs"]),
                hunk_text(false, true, false).as_bytes()
            );
            assert_eq!(
                fixture.git(&["show", "HEAD:src/client.rs"]),
                hunk_text(false, false, false).as_bytes()
            );
            assert_eq!(
                std::fs::read(fixture.root.join("src/client.rs")).unwrap(),
                hunk_text(true, true, true).as_bytes()
            );
            println!(
                "SHA-256 hunk actions preserved the first change, exact index, HEAD and disk."
            );
        }
        if mode == Some("--section-probe") {
            assert_eq!(
                fixture.git(&["show", ":src/http/request_10.rs"]),
                b"pub const TIMEOUT: u32 = 910;\n"
            );
            assert_eq!(fixture.git(&["rev-list", "--count", "HEAD"]), b"1\n");
            assert_eq!(
                fixture.git(&["ls-files", "--others", "--exclude-standard"]),
                b"src/http/request_10_extra.rs\n"
            );
            assert_eq!(
                fixture
                    .git(&["diff", "--cached", "--name-only", "-z"])
                    .split_inclusive(|&b| b == 0)
                    .count(),
                26
            );
            assert_eq!(
                fixture
                    .git(&["diff", "--name-only", "-z"])
                    .split_inclusive(|&b| b == 0)
                    .count(),
                24
            );
            assert_eq!(
                fixture.git(&["show", ":src/http/request_09.rs"]),
                b"pub const TIMEOUT: u32 = 24;\n"
            );
            assert_eq!(
                std::fs::read(fixture.root.join("src/http/request_09.rs")).unwrap(),
                b"pub const TIMEOUT: u32 = 54;\n"
            );
        }
        if mode == Some("--row-probe") {
            assert_eq!(
                fixture.git(&["diff", "--cached", "--name-only"]),
                b"src/http/retry.rs\n"
            );
            assert_eq!(
                fixture.git(&["show", ":src/http/retry.rs"]),
                b"delay = min(base * factor, cap)\nlog = true\n"
            );
            assert_eq!(
                fixture.git(&["show", ":tests/retry_test.rs"]),
                b"test first_delay\n"
            );
            assert_eq!(
                std::fs::read(fixture.root.join("tests/retry_test.rs")).unwrap(),
                b"test first_delay\ntest capped_delay\n"
            );
            assert_eq!(
                std::fs::read(fixture.root.join("README.md")).unwrap(),
                b"Atlas draft\n"
            );
            assert_eq!(fixture.git(&["rev-list", "--count", "HEAD"]), b"1\n");
            println!("SHA-256 row actions changed only the requested index entries.");
        }
        if mode == Some("--line-probe") {
            assert_eq!(
                fixture.git(&["show", ":src/lib.rs"]),
                LINE_DISK.replace("    debug();\n", "").as_bytes()
            );
            assert_eq!(
                std::fs::read(fixture.root.join("src/lib.rs")).unwrap(),
                LINE_DISK.as_bytes()
            );
            use arbor_app::operations::Journal;
            let db = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            let repo = arbor_git::inspect(&fixture.root).unwrap();
            let entries = db.activity(&repo).unwrap();
            assert_eq!(entries.len(), 5);
            for (i, entry) in entries.iter().enumerate() {
                assert_eq!(entry.phase, "Applied");
                assert_eq!(
                    entry.title,
                    if i % 2 == 0 {
                        "Stage changes"
                    } else {
                        "Unstage changes"
                    }
                );
            }
            println!(
                "Marked and disjoint lines matched the previews, five receipts, index and unchanged working file."
            );
        }
        if let Some((stash, tree)) = saved_stash {
            use arbor_app::operations::Journal;
            let repo = arbor_git::inspect(&fixture.root).unwrap();
            let db = arbor_store::Database::open(&fixture.home().join("data")).unwrap();
            let copy = db
                .archives(&repo)
                .unwrap()
                .into_iter()
                .find(|a| {
                    a.path
                        .as_ref()
                        .is_some_and(|p| p.bytes() == b"notes/request.txt")
                })
                .unwrap();
            assert_eq!(
                db.read_copy(&repo, copy.id).unwrap(),
                b"Review edge cases\n"
            );
            assert_eq!(
                std::fs::read(fixture.root.join("config/local.toml")).unwrap(),
                b"unlisted edit\n"
            );
            assert_eq!(
                fixture.git(&["ls-files", "-v", "config/local.toml"]),
                b"h config/local.toml\n"
            );
            assert_eq!(stash, fixture.git(&["rev-parse", "stash@{1}"]));
            assert_eq!(tree, fixture.git(&["write-tree"]));
            assert_eq!(
                fixture.git(&["show", "stash@{1}^3:fixtures/trace.json"]),
                b"{}\n"
            );
            assert_eq!(
                fixture.git(&["show", "refs/stash:README.md"]),
                b"Working copy in progress\n"
            );
            assert_eq!(
                fixture.git(&["show", "refs/stash^3:notes/request.txt"]),
                b"Review edge cases\n"
            );
            assert!(!fixture.root.join("fixtures/trace.json").exists());
            assert_eq!(fixture.git(&["show", "HEAD:README.md"]), b"Atlas guide\n");
            assert_eq!(fixture.git(&["show", ":README.md"]), b"Reviewed request\n");
            assert_eq!(
                std::fs::read(fixture.root.join("README.md")).unwrap(),
                b"Working copy in progress\n"
            );
            assert_eq!(
                std::fs::read(fixture.root.join("notes/request.txt")).unwrap(),
                b"Review edge cases\n"
            );
            eprintln!(
                "Retained stashes, HEAD, exact restored index, working edits and untracked parent verified independently."
            );
        }
        if let Some(tree) = recorded {
            assert_eq!(fixture.git(&["rev-parse", "HEAD^{tree}"]), tree);
            assert_eq!(fixture.git(&["rev-list", "--count", "HEAD"]), b"2\n");
            assert_eq!(
                fixture.git(&["log", "-1", "--format=%s"]),
                b"Cap retry delays\n"
            );
            assert_eq!(
                fixture.git(&["show", "HEAD:src/http/retry.rs"]),
                b"delay = min(base * factor, cap)\nlog = false\n"
            );
            assert_eq!(fixture.git(&["show", "HEAD:README.md"]), b"Atlas\n");
            assert_eq!(
                std::fs::read(fixture.root.join("src/http/retry.rs")).unwrap(),
                b"delay = min(base * factor, cap)\nlog = true\n"
            );
            assert_eq!(
                std::fs::read(fixture.root.join("README.md")).unwrap(),
                b"Atlas draft\n"
            );
            assert_eq!(
                std::fs::read(fixture.root.join("fixtures/trace.json")).unwrap(),
                b"{}\n"
            );
            assert!(fixture.git(&["ls-files", "fixtures/trace.json"]).is_empty());
            assert!(fixture.git(&["remote"]).is_empty());
            eprintln!(
                "Verified recorded SHA-256 tree and subject, log = false committed, remaining disk edits and untracked file intact."
            );
        }
    } else {
        let result = arbor_git::Runner::system()
            .and_then(|git| Ok((git, arbor_store::Database::standard()?)));
        match result {
            Ok((git, db)) => arbor_macos::run(git, db, arg.map(Into::into), false),
            Err(error) => arbor_macos::startup_error(&error.to_string()),
        }
    }
}
#[cfg(not(target_os = "macos"))]
fn desktop() {
    eprintln!("Arbor's native desktop shell currently requires macOS.");
}

#[cfg(target_os = "macos")]
fn external_edits(f: &arbor_fixtures::Fixture, handoff: bool, history: bool) {
    use std::{
        fs,
        time::{Duration, Instant},
    };
    let wait = |event: &str| {
        let start = Instant::now();
        while !f.home().join(event).exists() {
            assert!(
                start.elapsed().as_secs() < 18,
                "Timed out waiting for {event}"
            );
            std::thread::sleep(Duration::from_millis(10))
        }
    };
    if history {
        let head = f.git(&["rev-parse", "HEAD"]);
        let branch = f.git(&["symbolic-ref", "HEAD"]);
        let index = f.git(&["ls-files", "--stage", "-z"]);
        wait("deepen");
        f.git(&["fetch", "--deepen=1", "origin", "main"]);
        wait("graph");
        f.add_graph();
        fs::write(f.home().join("added"), []).unwrap();
        wait("ref");
        f.git(&["tag", "retained", "notes"]);
        wait("remove-notes");
        // Put a wide graph in its own scope without changing the ordinary
        // page-boundary fixture or touching this checkout's index.
        let parents = (0..44)
            .map(|i| format!("history-248^1~{i}"))
            .collect::<Vec<_>>();
        let mut args = vec![
            "commit-tree",
            "history-248^{tree}",
            "-m",
            "Compare 44 parents",
        ];
        for id in &parents {
            args.extend(["-p", id.as_str()]);
        }
        let wide = f.git(&args);
        f.git(&[
            "update-ref",
            "refs/heads/history-wide",
            std::str::from_utf8(&wide).unwrap().trim(),
        ]);
        f.git(&["update-ref", "-d", "refs/tags/retained"]);
        f.git(&["update-ref", "-d", "refs/heads/notes"]);
        fs::write(f.home().join("removed"), []).unwrap();
        wait("verify");
        assert_eq!(head, f.git(&["rev-parse", "HEAD"]));
        assert_eq!(branch, f.git(&["symbolic-ref", "HEAD"]));
        assert_eq!(index, f.git(&["ls-files", "--stage", "-z"]));
        assert!(f.git(&["status", "--porcelain"]).is_empty());
        return;
    }
    wait("edit");
    if handoff {
        wait("received");
        assert_eq!(
            fs::read(f.root.join("README.md")).unwrap(),
            b"External README\n"
        );
        assert_eq!(f.git(&["show", ":README.md"]), b"Atlas\n");
        eprintln!(
            "NSWorkspace opened one working file in another process. Verified external edit without staging."
        );
    } else {
        f.write("README.md", "External README\n");
    }
    wait("lock");
    let lock = f.root.join(".git/index.lock");
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
        .unwrap();
    wait("release");
    fs::remove_file(lock).unwrap();
    wait("stage");
    f.git(&["add", "README.md"]);
    wait("config");
    let signing = |label: &str| {
        let next = f.home().join("updated-config");
        fs::write(&next,format!("[user]\n\tname = Updated Name\n\tsigningKey = {label}\n[commit]\n\tgpgSign = true\n")).unwrap();
        fs::rename(next, f.home().join(".gitconfig")).unwrap();
    };
    signing("first-key");
    wait("rotate");
    signing("second-key");
    wait("rotate-again");
    signing("third-key");
    fs::write(f.home().join("rotated"), []).unwrap();
    let index = f.root.join(".git/index");
    let saved = f.home().join("preserved-index");
    wait("lose-index");
    let original = fs::read(&index).unwrap();
    fs::rename(&index, &saved).unwrap();
    wait("restore-index");
    assert!(!index.exists() && !index.with_extension("lock").exists());
    fs::rename(saved, &index).unwrap();
    wait("intent");
    assert_eq!(fs::read(&index).unwrap(), original);
    let path = "fixtures/empty.txt";
    f.write(path, "");
    f.git(&["add", "-N", "--", path]);
    let entries = f.git(&["ls-files", "-v", "--stage", "-z"]);
    let saved = f.home().join("intent-index");
    fs::copy(&index, &saved).unwrap();
    wait("include-empty");
    f.git(&["add", "--", path]);
    assert_eq!(entries, f.git(&["ls-files", "-v", "--stage", "-z"]));
    wait("exclude-empty");
    fs::rename(saved, &index).unwrap();
    wait("verify");
    assert_eq!(entries, f.git(&["ls-files", "-v", "--stage", "-z"]));
    assert!(
        f.git(&["diff", "--cached", "--name-only", "--", path])
            .is_empty()
    );
    assert_eq!(f.git(&["rev-list", "--count", "HEAD"]), b"1\n");
    assert_eq!(f.git(&["show", ":README.md"]), b"External README\n");
    let expected = f.git(&["write-tree"]);
    use std::os::unix::fs::PermissionsExt;
    let hook = ".git/hooks/post-commit";
    f.write(
        hook,
        "#!/bin/sh\nmv .git/index \"$HOME/post-commit-index\"\n",
    );
    fs::set_permissions(f.root.join(hook), fs::Permissions::from_mode(0o700)).unwrap();
    let config = f.home().join("signing-off");
    fs::write(&config, "[user]\n\tname = Updated Name\n").unwrap();
    fs::rename(config, f.home().join(".gitconfig")).unwrap();
    wait("check-after-commit");
    assert!(!index.exists() && f.home().join("post-commit-index").is_file());
    assert_eq!(f.git(&["rev-list", "--count", "HEAD"]), b"2\n");
    assert_eq!(f.git(&["rev-parse", "HEAD^{tree}"]), expected);
}
