#![cfg(unix)]
//! Reproducible generated scripts. Expected bytes come from the generator,
//! independently of Arbor's hunk parser, selection logic and Git's apply.
use arbor_app::Cancellation;
use arbor_domain::{Change, RepoPath, Side, patch::Comparison};
use arbor_fixtures::Fixture;
use arbor_git::{Runner, inspect};
use std::{fs, io::Write, os::unix::fs::PermissionsExt, path::Path, process::Stdio};

struct Generator(u64);
impl Generator {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 16
    }
}

struct Record {
    // Zero selects common context. Each change gets its own bit.
    bit: u64,
    added: bool,
    bytes: String,
}
struct Case {
    path: String,
    rows: Vec<Record>,
    all: u64,
    executable: bool,
}
impl Case {
    fn new(n: usize, rng: &mut Generator) -> Self {
        let mut rows = vec![];
        let mut bit = 1;
        let groups = if n < 2 { 1 } else { 2 + rng.next() % 6 };
        for group in 0..groups {
            if group > 0 {
                for _ in 0..1 + rng.next() % 12 {
                    let bytes = match rng.next() % 4 {
                        0 => "\n",
                        1 => "\tshared\t\n",
                        _ => "same\n",
                    };
                    rows.push(Record {
                        bit: 0,
                        added: false,
                        bytes: bytes.to_owned(),
                    });
                }
            }
            let (removed, added) = match n {
                0 => (0, 1),
                1 => (2, 0),
                _ => {
                    let a = rng.next() % 4;
                    let b = rng.next() % 4;
                    (a, if a + b == 0 { 1 } else { b })
                }
            };
            for i in 0..removed + added {
                let prefix = match rng.next() % 5 {
                    0 => "---",
                    1 => "+++",
                    2 => "@@",
                    3 => "\\ No newline",
                    _ => "🧭\té",
                };
                rows.push(Record {
                    bit,
                    added: i >= removed,
                    bytes: format!("{prefix} {group}.{i}  \n"),
                });
                bit <<= 1;
            }
        }
        if n > 1 && n % 5 == 0 {
            rows.push(Record {
                bit: 0,
                added: false,
                bytes: "same".into(),
            });
        } else {
            for new in [false, true] {
                if rng.next() % 2 == 0
                    && let Some(last) = rows.iter_mut().rev().find(|r| r.bit == 0 || r.added == new)
                {
                    // A context line must not lose a newline on only one side.
                    if last.bit != 0 {
                        last.bytes.pop();
                    }
                }
            }
        }
        Self {
            path: format!("files/-case {n:02}\t🌱.txt"),
            rows,
            all: bit - 1,
            executable: n % 2 != 0,
        }
    }
    fn content(&self, mask: u64) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        // The generator knows the old and new rows independently of
        // Git's hunk boundaries. Whole pairs keep their original slot.
        let mut result = Vec::new();
        for block in self.rows.chunk_by(|a, b| (a.bit == 0) == (b.bit == 0)) {
            let mid = block.partition_point(|r| !r.added);
            let (old, new) = block.split_at(mid);
            if old.len() == new.len()
                && old
                    .iter()
                    .zip(new)
                    .all(|(a, b)| (mask & a.bit == 0) == (mask & b.bit == 0))
            {
                for (a, b) in old.iter().zip(new) {
                    result.push(if mask & a.bit == 0 { a } else { b });
                }
            } else {
                result.extend(
                    block
                        .iter()
                        .filter(|r| r.bit == 0 || (mask & r.bit != 0) == r.added),
                );
            }
        }
        for r in result {
            if !out.is_empty() && out.last() != Some(&b'\n') {
                return None;
            }
            out.extend_from_slice(r.bytes.as_bytes());
        }
        Some(out)
    }
    fn verify(&self, root: &Path, expected: &[u8]) {
        let p = root.join(&self.path);
        assert_eq!(fs::read(&p).unwrap(), expected, "{}", self.path);
        assert_eq!(
            p.metadata().unwrap().permissions().mode() & 0o111 != 0,
            self.executable
        );
    }
}

fn check_git(f: &Fixture, batch: &[u8], expected: &[(String, Vec<u8>)], cases: &[Case], id: usize) {
    let index = f.home().join(format!("private-{id}"));
    fs::copy(f.root.join(".git/index"), &index).unwrap();
    for check in [true, false] {
        let mut cmd = f.command();
        cmd.env("GIT_INDEX_FILE", &index)
            .args(["apply", "--cached", "--whitespace=nowarn"]);
        if check {
            cmd.arg("--check");
        }
        let mut child = cmd
            .arg("-")
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(batch).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let output = f.home().join(format!("output-{id}"));
    let result = f
        .command()
        .env("GIT_INDEX_FILE", index)
        .args([
            "checkout-index",
            "--all",
            &format!("--prefix={}/", output.display()),
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        fs::read(output.join("unrelated")).unwrap(),
        b"staged only\n"
    );
    for (case, (path, data)) in cases.iter().zip(expected) {
        assert_eq!(&case.path, path);
        case.verify(&output, data);
    }
}

#[tokio::test]
async fn generated_multihunk_edits_match_exact_git_index_bytes_and_modes() {
    for format in ["sha1", "sha256"] {
        let mut rng = Generator(0x42ab_709c_cfe1_5527);
        let cases = (0..32).map(|i| Case::new(i, &mut rng)).collect::<Vec<_>>();
        let f = Fixture::new(format);
        f.git(&["config", "core.filemode", "true"]);
        let git = Runner::isolated(f.home()).unwrap();
        let repo = inspect(&f.root).unwrap();
        for case in &cases {
            f.write(&case.path, case.content(0).unwrap());
            if case.executable {
                fs::set_permissions(f.root.join(&case.path), fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
        }
        f.git(&["add", "-A"]);
        f.git(&["commit", "-m", "Generated originals"]);
        for case in &cases {
            f.write(&case.path, case.content(case.all).unwrap());
        }
        f.write("unrelated", "staged only\n");
        f.git(&["add", "unrelated"]);
        f.write("unrelated", "remaining edits\n");
        for (direction, side) in [Side::Unstaged, Side::Staged].into_iter().enumerate() {
            if direction == 1 {
                f.git(&["add", "files"]);
            }
            let index = f.git(&["ls-files", "--stage", "-z"]);
            let mut batches: [(Vec<u8>, Vec<_>); 4] = Default::default();
            let mut invalid = 0;
            for case in &cases {
                let source = if direction == 1 { case.all } else { 0 };
                let before = case.content(source).unwrap();
                let change = Change {
                    path: RepoPath::new(case.path.as_bytes()).unwrap(),
                    original: None,
                    side,
                    code: b'M',
                    submodule: false,
                    modes: if case.executable {
                        arbor_domain::Modes::Pair {
                            before: 0o100755,
                            after: 0o100755,
                        }
                    } else {
                        arbor_domain::Modes::REGULAR
                    },
                };
                let p = git
                    .patch(&repo, Comparison::Change(change), &Cancellation::default())
                    .await
                    .unwrap();
                let lines = p.changed_lines();
                assert_eq!(lines.len(), case.all.count_ones() as usize, "{}", p.text());
                let mut applied = 0;
                for sample in 0..64 {
                    let mask = if sample == 0 {
                        case.all
                    } else {
                        (rng.next() & case.all).max(1)
                    };
                    let chosen = lines
                        .iter()
                        .enumerate()
                        .rev()
                        .filter_map(|(n, i)| (mask & (1 << n) != 0).then_some(*i))
                        .collect::<Vec<_>>();
                    let edit = p.selected(&before, &chosen);
                    let Some(expected) = case.content(source ^ mask) else {
                        assert!(edit.is_none(), "impossible EOF splice accepted");
                        invalid += 1;
                        continue;
                    };
                    let edit = edit
                        .unwrap_or_else(|| panic!("{} {side:?} {mask} {}", case.path, p.text()));
                    assert_eq!(edit.desired, expected, "{} {side:?} {mask}", case.path);
                    if let Some((buffer, files)) = batches.get_mut(applied) {
                        buffer.extend(edit.forward);
                        files.push((case.path.clone(), expected));
                        applied += 1;
                    }
                }
                assert_eq!(applied, batches.len());
            }
            eprintln!(
                "{format} {side:?} · {} selection attempts, {invalid} refused EOF splices, {} checked and applied by Git",
                cases.len() * 64,
                cases.len() * batches.len()
            );
            assert!(invalid > 0);
            for (i, (buffer, expected)) in batches.iter().enumerate() {
                assert_eq!(expected.len(), cases.len());
                check_git(&f, buffer, expected, &cases, direction * 4 + i);
            }
            assert_eq!(index, f.git(&["ls-files", "--stage", "-z"]));
            assert_eq!(
                fs::read(f.root.join("unrelated")).unwrap(),
                b"remaining edits\n"
            );
            for case in &cases {
                case.verify(&f.root, &case.content(case.all).unwrap());
            }
        }
    }
}
