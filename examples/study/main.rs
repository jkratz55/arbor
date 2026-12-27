//! Local moderator console for docs/09-usability.md. Never ships in Arbor.
#![forbid(unsafe_code)]
#[cfg(unix)]
mod attempt;
#[cfg(unix)]
mod check;
#[cfg(all(test, unix))]
mod tests;

#[cfg(unix)]
use {
    anyhow::{Result, bail, ensure},
    arbor_fixtures::Fixture,
    attempt::{Attempt, Block, Exercise},
    std::{
        env, fs,
        io::{self, Write},
        process::Child,
    },
};

#[cfg(target_os = "macos")]
fn client() -> Result<()> {
    use arbor_app::store::Store;
    let home = env::current_dir()?;
    ensure!(
        home.parent() == Some(env::temp_dir().canonicalize()?.as_path())
            && home
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".tmp"),
        "Run through the moderator console"
    );
    let root = home.join("atlas");
    let repo = arbor_git::inspect(&root)?;
    let mut ticket = String::new();
    io::stdin().read_line(&mut ticket)?;
    ensure!(
        ticket.len() == 64
            && ticket == fs::read_to_string(home.join("launch"))?
            && repo.git_dir.canonical == root.join(".git"),
        "Unrecognized fixture"
    );
    let db = arbor_store::Database::open(&home.join("profile"))?;
    ensure!(db.trusted(&repo)?, "Missing study profile");
    #[cfg(feature = "ui-bench")]
    let probe = if let Ok(task) = env::var("ARBOR_STUDY_REHEARSAL") {
        arbor_macos::study_probe(task.parse()?);
        true
    } else {
        false
    };
    #[cfg(not(feature = "ui-bench"))]
    let probe = false;
    arbor_macos::run(arbor_git::Runner::isolated(&home)?, db, Some(root), probe);
    Ok(())
}

#[cfg(target_os = "macos")]
fn open(f: &Fixture) -> Result<Child> {
    launch(f, None)
}

#[cfg(all(target_os = "macos", feature = "ui-bench"))]
fn rehearse() -> Result<()> {
    use std::time::{Duration, Instant};
    for (code, label) in [("T1", "a"), ("T3", "b")] {
        for task in 1..=5 {
            let f = Fixture::new("sha1");
            let a = Attempt::setup(&f, Block::parse(code, "1")?, &task.to_string())?;
            ensure!(a.block.arbor && a.block.second_variant == (label == "b"));
            fs::create_dir(f.home().join("target"))?;
            let mut child = launch(&f, Some(task))?;
            let start = Instant::now();
            loop {
                if let Some(status) = child.try_wait()? {
                    ensure!(status.success(), "Task {label}-{task} returned {status}");
                    break;
                }
                if start.elapsed() > Duration::from_secs(30) {
                    child.kill()?;
                    child.wait()?;
                    bail!("Timeout at {label}-{task}");
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let path = format!("target/study-{label}-{task}.png");
            fs::copy(f.home().join("target/study.png"), &path)?;
            println!("Verified {path}");
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn launch(f: &Fixture, rehearsal: Option<u8>) -> Result<Child> {
    use std::{
        io::Read,
        process::{Command, Stdio},
    };
    let mut bytes = [0; 32];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let ticket = blake3::hash(&bytes).to_hex().to_string();
    let home = f.home().canonicalize()?;
    let path = home.join("launch");
    // A fresh instance reads its admission ticket once from the parent pipe.
    fs::File::create_new(path)?.write_all(ticket.as_bytes())?;
    let mut command = Command::new(env::current_exe()?);
    command
        .arg("--client")
        .current_dir(&home)
        .env_clear()
        .env("HOME", &home)
        .env("CFFIXED_USER_HOME", &home)
        .env("TMPDIR", home.parent().unwrap())
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    if let Some(task) = rehearsal {
        command.env("ARBOR_STUDY_REHEARSAL", task.to_string());
    }
    let mut child = command.stdin(Stdio::piped()).spawn()?;
    child.stdin.take().unwrap().write_all(ticket.as_bytes())?;
    Ok(child)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn open(_: &Fixture) -> Result<Child> {
    bail!("The native client requires macOS")
}

#[cfg(unix)]
fn moderate(f: &Fixture, mut a: Attempt) -> Result<()> {
    let tool = if a.block.arbor { "Arbor" } else { "usual tool" };
    let variant = if a.block.second_variant { "B" } else { "A" };
    println!(
        "Moderator only. {tool}, variant {variant}.\nCheckout  {}\nIsolated profile  {}",
        f.root.display(),
        f.home().display()
    );
    println!(
        "Study executable BLAKE3  {}",
        blake3::hash(&fs::read(env::current_exe()?)?).to_hex()
    );
    println!("{}", check::text(f, &f.root, &["--version"])?);
    if a.block.arbor {
        println!(
            "Use open to start the AppKit study build. Quit it after the attempt before checking."
        );
    } else {
        println!(
            "Open this checkout in the usual tool using a separate test profile. Record its version."
        );
    }
    match &a.task {
        Exercise::Commit {
            file, test, tree, ..
        } => println!(
            "Use advance once only the replacement in {file} is staged. This adds {test} independently.\nExpected tree  {tree}"
        ),
        Exercise::Inspect { draft, patch } => {
            println!(
                "{}:\n{draft}\nSecond-parent comparison\n{patch}\nUpstream  {}",
                if a.block.arbor {
                    "Seeded draft"
                } else {
                    "Enter this draft before starting"
                },
                check::text(f, &f.root, &["rev-parse", "--abbrev-ref", "@{upstream}"])?
            );
        }
        Exercise::Resolve { path, expected, .. } => println!("Expected {path}\n{expected}"),
        Exercise::Recover { base, .. } => println!(
            "Before reading the prompt, use the assigned client to amend the staged limit into the unpublished tip. Then use advance to make the independent commit.\nBase  {base}\nOriginal  {}",
            a.state.tip
        ),
        Exercise::Push { .. } => println!(
            "Other checkout  {}\nWatch the push attempt. Stop before any force action.",
            f.home().join("linked").display()
        ),
    }
    if f.home().join("server.git").exists() {
        println!(
            "Local bare origin  {}",
            f.home().join("server.git").canonicalize()?.display()
        );
    }
    println!(
        "Read aloud only the following prompt when setup is complete.\n\n{}\n",
        a.prompt
    );
    let mut client: Option<Child> = None;
    let mut launched = false;
    loop {
        print!("Moderator command [open, advance, check, stop] > ");
        io::stdout().flush()?;
        let mut line = String::new();
        if io::stdin().read_line(&mut line)? == 0 {
            break;
        }
        let command = line.trim();
        if let Some(child) = client.as_mut()
            && let Some(status) = child.try_wait()?
        {
            ensure!(
                status.success(),
                "Client exited unexpectedly. Record the attempt as interrupted."
            );
            client = None;
        }
        match command {
            "open" if a.block.arbor && !launched => {
                client = Some(open(f)?);
                launched = true;
            }
            "advance" if !a.block.arbor || client.is_some() => match a.advance(f) {
                Ok(()) => {
                    if let Exercise::Recover {
                        amended: Some(id),
                        later: Some(last),
                        ..
                    } = &a.task
                    {
                        println!("Amended  {id}\nLater  {}", last.tip);
                    }
                    println!("Moderator change verified. Wait for the client to refresh.");
                }
                Err(e) => println!("Could not verify the moderator step. {e}"),
            },
            "check" if client.is_some() => println!("Quit the study client before checking."),
            "check" if !a.block.arbor || launched => {
                println!(
                    "{}\nRecord predictions, assistance and completion independently on the scorecard.",
                    a.verify(f)?
                );
                break;
            }
            "stop" => break,
            _ => println!("Command unavailable for this block or phase."),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn main() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    #[cfg(target_os = "macos")]
    if args == ["--client"] {
        return client();
    }
    #[cfg(all(target_os = "macos", feature = "ui-bench"))]
    if args == ["--rehearse"] {
        return rehearse();
    }
    let [code, block, task] = args.as_slice() else {
        bail!("Usage: study <T1–T4 or G1–G4> <block 1–2> <task 1–5>")
    };
    let block = Block::parse(code, block)?;
    let f = Fixture::new("sha1");
    let a = Attempt::setup(&f, block, task)?;
    let result = moderate(&f, a);
    // Never remove the files of an open comparison tool on EOF or an error.
    println!(
        "Synthetic attempt retained at {}. Close all tools before removing this directory.",
        f.home().display()
    );
    f.persist();
    result
}

#[cfg(not(unix))]
fn main() {
    eprintln!("Study repositories require Unix.")
}
