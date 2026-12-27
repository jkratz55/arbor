//! Synthetic repositories shared by adapter and window benchmarks.
use super::Fixture;
use std::{
    io::{BufWriter, Write},
    process::Stdio,
};

pub fn sample(stress: bool) -> Fixture {
    let f = Fixture::new("sha1");
    let (paths, commits, refs) = if stress {
        (100_000, 250_000, 2000)
    } else {
        (10_000, 50_000, 200)
    };
    let mut child = f
        .command()
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stream = BufWriter::new(child.stdin.take().unwrap());
    writeln!(stream, "blob\nmark :1\ndata 4\nseed").unwrap();
    for i in 0..commits {
        let mark = i + 2;
        let subject = format!("Change {i}");
        writeln!(stream,"commit refs/heads/main\nmark :{mark}\ncommitter Jamie Lee <jamie@example.invalid> {} +0000\ndata {}\n{subject}",1_600_000_000+i,subject.len()).unwrap();
        if i > 1 && i % 37 == 0 {
            writeln!(stream, "merge :{}", mark - 2).unwrap()
        }
        if i == 0 {
            for n in 1..paths {
                writeln!(stream, "M 100644 :1 files/{:04}/{n:06}.txt", n / 100).unwrap()
            }
        }
        writeln!(
            stream,
            "M 100644 inline progress\ndata {}\n{i}\n",
            i.to_string().len()
        )
        .unwrap();
    }
    for n in 1..refs {
        writeln!(
            stream,
            "reset refs/heads/fixture-{n}\nfrom :{}\n",
            commits + 1 - n
        )
        .unwrap()
    }
    writeln!(stream, "done").unwrap();
    drop(stream);
    assert!(child.wait().unwrap().success());
    f.git(&[
        "restore",
        "--source=HEAD",
        "--staged",
        "--worktree",
        "--",
        ".",
    ]);
    f.write(
        "files/0000/000001.txt",
        ("x".repeat(99) + "\n").repeat(1024),
    );
    f.write(
        "files/0000/000002.txt",
        ("y".repeat(127) + "\n").repeat(16384),
    );
    for n in 3..=100 {
        f.write(&format!("files/{:04}/{n:06}.txt", n / 100), "edited\n")
    }
    if stress {
        for n in 0..20_000 {
            f.write(&format!("untracked/{n}.txt"), "untracked\n")
        }
    }
    assert_eq!(
        f.git(&["rev-list", "--count", "HEAD"]),
        format!("{commits}\n").as_bytes()
    );
    f
}
