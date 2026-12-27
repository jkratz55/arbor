#![forbid(unsafe_code)]
use arbor_fixtures::Fixture;
use std::{collections::BTreeSet, fs, path::Path, process::Command};
mod icon;
#[cfg(unix)]
mod smoke;

fn run(cmd: &mut Command) -> String {
    let result = cmd.output().expect("Could not start build tool");
    assert!(
        result.status.success(),
        "{cmd:?}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8_lossy(&result.stdout).into_owned()
}
fn inventory() -> String {
    let tree = run(Command::new("cargo").args([
        "tree", "-p", "arbor", "--locked", "--edges", "normal", "--prefix", "none", "--format",
        "{p} {l}",
    ]));
    let packages = tree
        .lines()
        .filter(|l| !l.starts_with("arbor"))
        .map(|l| l.trim_end_matches(" (*)"))
        .collect::<BTreeSet<_>>();
    let cargo = std::env::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(&std::env::var_os("HOME").unwrap()).join(".cargo"));
    let dirs = fs::read_dir(cargo.join("registry/src"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect::<Vec<_>>();
    let mut out = String::from("Arbor • Third-party dependencies\n\n");
    for pkg in &packages {
        out.push_str(pkg);
        out.push('\n')
    }
    for pkg in packages {
        let mut words = pkg.split_whitespace();
        let name = words.next().unwrap();
        let version = words.next().unwrap().trim_start_matches('v');
        let directory = dirs
            .iter()
            .map(|d| d.join(format!("{name}-{version}")))
            .find(|d| d.exists())
            .expect("missing crate source");
        let mut files = fs::read_dir(&directory)
            .unwrap()
            .flatten()
            .map(|f| f.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name().is_some_and(|n| {
                        let name = n.to_string_lossy().to_uppercase();
                        ["LICENSE", "NOTICE", "COPYING", "UNLICENSE"]
                            .iter()
                            .any(|k| name.starts_with(k))
                    })
            })
            .collect::<Vec<_>>();
        files.sort();
        if files.is_empty() {
            // These crates refer to the shared project license supplied below.
            // Check the normalized registry manifest before using that notice.
            let manifest = fs::read_to_string(directory.join("Cargo.toml")).unwrap();
            let project =
                matches!(name, "block2" | "dispatch2" | "objc2") || name.starts_with("objc2-");
            assert!(
                project
                    && manifest
                        .lines()
                        .any(|line| line == "repository = \"https://github.com/madsmtm/objc2\"")
                    && manifest.lines().any(|line| matches!(
                        line,
                        "license = \"MIT\"" | "license = \"Zlib OR Apache-2.0 OR MIT\""
                    )),
                "Missing license text for {pkg}"
            );
        }
        out.push_str(&format!(
            "\n\n{pkg}\nhttps://crates.io/crates/{name}/{version}\n"
        ));
        for file in files {
            out.push('\n');
            out.push_str(&fs::read_to_string(file).unwrap());
        }
    }
    out.push_str(include_str!("../../packaging/objc2-notices.txt"));
    out
}
fn bundle_at(app: &Path) -> std::io::Result<()> {
    if !cfg!(target_os = "macos") {
        return Err(std::io::Error::other("Use macOS for building Arbor.app"));
    }
    // Rust stores panic locations even with debuginfo stripped. Avoid shipping
    // a developer's account name, checkout or toolchain directories.
    let target = Path::new("target");
    let root = std::env::current_dir()?;
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| std::io::Error::other("HOME directory unavailable"))?;
    let mut flags = vec![];
    let mut paths = vec![];
    for (path, alias) in [
        (Some(home), "/build/home"),
        (
            std::env::var_os("CARGO_HOME").map(Into::into),
            "/build/cargo",
        ),
        (
            std::env::var_os("RUSTUP_HOME").map(Into::into),
            "/build/rustup",
        ),
        (Some(root), "/build/arbor"),
    ] {
        if let Some(path) = path.filter(|p| p.is_absolute() && p.parent().is_some()) {
            let name = path
                .to_str()
                .filter(|s| !s.contains('\u{1f}'))
                .ok_or_else(|| std::io::Error::other("Unsupported build path"))?;
            flags.push(format!("--remap-path-prefix={name}={alias}"));
            paths.push(path);
        }
    }
    run(Command::new("cargo")
        .env("CARGO_ENCODED_RUSTFLAGS", flags.join("\u{1f}"))
        .args([
            "build",
            "--locked",
            "--release",
            "-p",
            "arbor",
            "--target-dir",
            "target/packaged",
        ]));
    let binary = target.join("packaged/release/arbor");
    let bytes = fs::read(&binary)?;
    for path in &paths {
        let prefix = path.as_os_str().as_encoded_bytes();
        if bytes.windows(prefix.len()).any(|s| s == prefix) {
            return Err(std::io::Error::other(
                "Unexpected local build path in the packaged executable",
            ));
        }
    }
    let contents = app.join("Contents");
    let mac = contents.join("MacOS");
    let res = contents.join("Resources");
    fs::create_dir_all(&mac)?;
    fs::create_dir_all(&res)?;
    fs::copy(binary, target.join("Arbor.new"))?;
    fs::rename(target.join("Arbor.new"), mac.join("Arbor"))?;
    fs::write(
        contents.join("Info.plist"),
        include_str!("../../packaging/Info.plist").replace("@VERSION@", env!("CARGO_PKG_VERSION")),
    )?;
    fs::write(res.join("Third Party Notices.txt"), inventory())?;
    let iconset = target.join("Arbor.iconset");
    fs::create_dir_all(&iconset)?;
    let art = target.join("Arbor.tga");
    fs::write(&art, icon::icon())?;
    for size in [16, 32, 128, 256, 512] {
        for scale in [1, 2] {
            let suffix = if scale == 2 { "@2x" } else { "" };
            let name = format!("icon_{size}x{size}{suffix}.png");
            run(Command::new("sips")
                .args(["-s", "format", "png", "-Z", &(size * scale).to_string()])
                .arg(&art)
                .arg("--out")
                .arg(iconset.join(name)));
        }
    }
    run(Command::new("iconutil")
        .args(["-c", "icns"])
        .arg(&iconset)
        .arg("-o")
        .arg(res.join("Arbor.icns")));
    run(Command::new("plutil")
        .arg("-lint")
        .arg(contents.join("Info.plist")));
    Ok(())
}
fn bundle() -> std::io::Result<()> {
    bundle_at(Path::new("target/Arbor.app"))?;
    run(Command::new("codesign").args([
        "--force",
        "--sign",
        "-",
        "--options",
        "runtime",
        "--timestamp=none",
        "target/Arbor.app",
    ]));
    run(Command::new("codesign").args(["--verify", "--strict", "--verbose=2", "target/Arbor.app"]));
    println!("Local ad hoc build verified at target/Arbor.app");
    Ok(())
}
fn archive(app: &Path, output: &Path) {
    run(Command::new("/usr/bin/ditto")
        .args(["-c", "-k", "--keepParent"])
        .arg(app)
        .arg(output));
}
/// Verify the contents before archiving. Codesign will happily seal a stale
/// resource or symlink if an older local bundle was built in the same place.
fn payload(app: &Path) -> std::io::Result<Vec<std::path::PathBuf>> {
    use std::io::Error;
    let mut paths = Vec::new();
    let mut dirs = vec![app.to_owned()];
    let expected = [
        "Contents/Info.plist",
        "Contents/MacOS/Arbor",
        "Contents/Resources/Arbor.icns",
        "Contents/Resources/Third Party Notices.txt",
        "Contents/_CodeSignature/CodeResources",
    ]
    .map(std::path::PathBuf::from);
    if !app.symlink_metadata()?.is_dir() {
        return Err(Error::other("Expected a local bundle directory"));
    }
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(app).map_err(Error::other)?;
            let ty = entry.file_type()?;
            if ty.is_dir() && expected.iter().any(|p| p.starts_with(relative)) {
                dirs.push(path);
            } else if ty.is_file() && expected.iter().any(|p| p == relative) {
                paths.push(relative.to_owned());
            } else {
                return Err(Error::other(
                    "Unexpected entry in Arbor.app. Inspect the bundle and rebuild in a clean target directory.",
                ));
            }
        }
    }
    paths.sort();
    if paths != expected {
        return Err(Error::other("Incomplete application bundle"));
    }
    Ok(paths)
}

/// This command is local only. It never invokes a notary or a Keychain profile.
fn development_archive(check_launch: bool) -> std::io::Result<()> {
    use std::io::Error;
    bundle()?;
    let app = Path::new("target/Arbor.app");
    let files = payload(app)?;
    let binary = app.join("Contents/MacOS/Arbor");
    let links = run(Command::new("/usr/bin/otool").arg("-L").arg(&binary));
    if !links.contains("AppKit.framework/")
        || ["WebKit", "Chromium", "Electron"]
            .iter()
            .any(|v| links.contains(v))
    {
        return Err(Error::other(
            "Unexpected UI framework in packaged executable",
        ));
    }
    let arch = run(Command::new("/usr/bin/lipo").arg("-archs").arg(&binary));
    if arch.trim() != "arm64" {
        return Err(Error::other("Expected a native Apple silicon application"));
    }
    let tmp = tempfile::Builder::new()
        .prefix("arbor-verify-")
        .tempdir_in("target")?;
    let zip = tmp.path().join("development.zip");
    archive(app, &zip);
    let root = tmp.path().join("extracted");
    run(Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(&zip)
        .arg(&root));
    let copy = root.join("Arbor.app");
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--verbose=2"])
        .arg(&copy));
    payload(&copy)?;
    let home = std::env::var_os("HOME").ok_or_else(|| Error::other("Missing HOME"))?;
    let prefixes: &[&[u8]] = &[
        home.as_encoded_bytes(),
        b"/Users/",
        b"/private/var/folders/",
    ];
    for file in files {
        let bytes = fs::read(app.join(&file))?;
        if bytes.is_empty()
            || bytes != fs::read(copy.join(&file))?
            || prefixes
                .iter()
                .filter(|s| s.len() > 1)
                .any(|prefix| bytes.windows(prefix.len()).any(|s| s == *prefix))
        {
            return Err(Error::other(format!(
                "Content or build path verification failed for {}",
                file.display()
            )));
        }
    }
    if check_launch {
        #[cfg(unix)]
        smoke::verify(&copy)?;
        #[cfg(not(unix))]
        return Err(Error::other("Startup verification requires macOS"));
    }
    let output = Path::new("target").join(format!(
        "Arbor-{}-macos-arm64-dev.zip",
        env!("CARGO_PKG_VERSION")
    ));
    fs::rename(&zip, &output)?;
    let hash = run(Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(&output));
    println!("Verified local development ZIP and extracted bundle.\n{hash}");
    Ok(())
}

#[test]
fn development_payload_rejects_stale_files_and_links() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for file in [
        "Contents/Info.plist",
        "Contents/MacOS/Arbor",
        "Contents/Resources/Arbor.icns",
        "Contents/Resources/Third Party Notices.txt",
        "Contents/_CodeSignature/CodeResources",
    ] {
        let path = root.join(file);
        assert!(payload(root).is_err());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "fixture").unwrap();
    }
    assert_eq!(payload(root).unwrap().len(), 5);
    let old = root.join("Contents/Resources/old");
    fs::write(&old, "stale").unwrap();
    assert!(payload(root).is_err());
    fs::remove_file(&old).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root, old).unwrap();
        assert!(payload(root).is_err());
    }
}
fn notarize() -> std::io::Result<()> {
    let identity =
        std::env::var("ARBOR_DEVELOPER_ID").expect("Set ARBOR_DEVELOPER_ID to a signing identity");
    let profile = std::env::var("ARBOR_NOTARY_PROFILE")
        .expect("Set ARBOR_NOTARY_PROFILE to a Keychain profile name");
    assert!(
        identity.starts_with("Developer ID Application: ") && !profile.trim().is_empty(),
        "Use a Developer ID Application identity and named Keychain profile"
    );
    let dir = Path::new("target").join(format!("distribution-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let app = dir.join("Arbor.app");
    bundle_at(&app)?;
    run(Command::new("/usr/bin/codesign")
        .args([
            "--force",
            "--options",
            "runtime",
            "--timestamp",
            "--sign",
            &identity,
        ])
        .arg(&app));
    let verify = || {
        run(Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--verbose=2"])
            .arg(&app))
    };
    verify();
    let input = dir.join("submission.zip");
    archive(&app, &input);
    let report = dir.join("notarization.plist");
    let submission = Command::new("/usr/bin/xcrun")
        .args(["notarytool", "submit"])
        .arg(input)
        .args([
            "--keychain-profile",
            &profile,
            "--wait",
            "--output-format",
            "plist",
        ])
        .output()?;
    fs::write(&report, &submission.stdout)?;
    assert!(
        submission.status.success(),
        "Notarization failed. Check the Keychain profile and {}",
        report.display()
    );
    let status = run(Command::new("/usr/bin/plutil")
        .args(["-extract", "status", "raw", "-o", "-"])
        .arg(&report));
    assert_eq!(
        status.trim(),
        "Accepted",
        "Notarization was not accepted. Inspect {}",
        report.display()
    );
    for action in ["staple", "validate"] {
        run(Command::new("/usr/bin/xcrun")
            .args(["stapler", action])
            .arg(&app));
    }
    verify();
    run(Command::new("/usr/sbin/spctl")
        .args(["--assess", "--type", "execute", "--verbose=2"])
        .arg(&app));
    let output = dir.join(format!(
        "Arbor-{}-macos-{}.zip",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH
    ));
    archive(&app, &output);
    println!("Verified signed archive at {}", output.display());
    Ok(())
}
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("demo") => println!("{}", Fixture::mixed("sha1").persist().display()),
        Some("bundle") => bundle().expect("Package Arbor"),
        Some("archive") => {
            let check_launch = match std::env::args().nth(2).as_deref() {
                None => false,
                Some("--smoke") if std::env::args().len() == 3 => true,
                _ => {
                    eprintln!("Usage: cargo xtask archive [--smoke]");
                    std::process::exit(2)
                }
            };
            development_archive(check_launch).expect("Verify local development ZIP")
        }
        Some("notarize") if std::env::args().nth(2).as_deref() == Some("--submit-to-apple") => {
            notarize().expect("Notarize Arbor")
        }
        _ => {
            eprintln!(
                "Usage: cargo xtask [demo | bundle | archive [--smoke] | notarize --submit-to-apple]"
            );
            std::process::exit(2)
        }
    }
}
