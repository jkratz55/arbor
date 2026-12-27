# Git compatibility checks

27 December 2026 UTC · Rust 1.101.0 · arm64

| System | Git executable in test environment | Workspace tests | Separate authenticated suite |
|---|---|---:|---|
| macOS 27.3 | Apple Git 2.54.0 at /usr/bin/git | 354 passed | Passed |
| Linux container | Distribution Git 2.47.3 | 354 passed | Passed |
| Linux container | Upstream Git 2.45.0 from source | 354 passed | Passed |

The [same named workspace tests](test-results.txt) passed in each case. The [loopback protocol test](transport-results.txt) ran as a separate locked Rust workspace. The scale and [large-index](large-index.md) fixtures are opt-in and excluded from these counts. This verifies the upstream minimum in a controlled environment. Apple's Git builds and OS versions have independent compatibility gates. Keep the system Git installation updated.

## Repository setup

The [setup tests](../../crates/arbor-git/src/setup/publication_tests.rs) request reftable explicitly when testing creation and clone. They compare the literal symbolic HEAD target with Git and exercise both SHA-1 and SHA-256 sources. All three Git builds passed. The separate AppKit check uses `init.defaultRefFormat` on Apple Git 2.54.0. Earlier Git builds can support explicit reftable selection without recognizing that preference.

## Git LFS

The [opt-in integration test](../../crates/arbor-git/tests/local.rs) passed with [Git LFS 3.8.1](https://github.com/git-lfs/git-lfs/releases/tag/v3.8.1) in each environment above. This run is separate from the 354 workspace tests. The binaries came from the arm64 release archives. Their SHA-256 hashes matched the GitHub release API metadata before extraction.

| Archive | SHA-256 |
|---|---|
| git-lfs-darwin-arm64-v3.8.1.zip | 0ba10e897e0496412cd86eacaed4ed554c97ddc29bc5c709d28faa5eaaa2222c |
| git-lfs-linux-arm64-v3.8.1.tar.gz | 67895dd77b63329796bc5efdd47b57f218e1f7b98717ebaf936a8238dbcaec0f |

The initial rule-file guard also rejected the first real LFS add. On this Mac, Git LFS added `lfs.repositoryformatversion = 0` to the local configuration while preparing the pointer. Staging now compares effective conversion settings and watches attribute and ignore files independently. This allows LFS initialization while still rejecting a changed driver or command.

The test stages a 3,200,000-byte binary with a space in its name, checks the Git LFS pointer and cached object byte for byte, unstages without changing disk, restages, commits and switches branches with the cached object moved aside. Only a nonexistent local LFS source is configured for that last switch. The pointer stays on disk. No hosted LFS service was used. [Reproduction commands](../../README.md#verify-changes).

## Partial clone regression

On 2.45.0, reading a commit diff in a real blobless clone produced the missing file's contents even with `--no-lazy-fetch`. The initial regression test failed because it received a patch where it expected an unavailable-object error. The only possible remote was the disposable test repository on local disk.

[The runner](../../crates/arbor-git/src/runner.rs) now starts with an empty `GIT_ALLOW_PROTOCOL` in addition to the Git flag. Clone, remote observation and approved network operations can use the reviewed transport. Local queries, URL resolution, staging and other ordinary writes leave the allowlist empty. The isolated fixture can only authorize file transfers. This guard is for Git transports. Trusted hooks, filters and external programs are separate processes with their own behavior.

[The test](../../crates/arbor-git/tests/local.rs) compares the missing-object inventory, checks a marker at the repository's upload service and then performs an explicit fixture fetch as a positive control. No marker appeared during inspection. The explicit fetch created the marker. The adapter tests also inspect the environment inherited by a temporary Git stand-in for local and approved commands.

## Minimum-version environment

The [Git 2.45.0 archive](https://www.kernel.org/pub/software/scm/git/git-2.45.0.tar.xz) matched the [published SHA-256 list](https://www.kernel.org/pub/software/scm/git/sha256sums.asc) before extraction. The hash was checked again inside the container. No system Git executable was replaced on the host.

```text
0aac200bd06476e7df1ff026eb123c6827bc10fe69d2823b4bf2ebebe5953429  git-2.45.0.tar.xz
docker.io/library/rust@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f
```

A disposable container ran as nobody with no external network, no added capabilities, a read-only filesystem and source mount, and a writable executable tmpfs at /tmp. The container had a read-only mount at /usr/bin/git that forwarded arguments to /tmp/git245/bin/git. Build the fixture with the following settings in the extracted Git directory within this environment.

```sh
make -s -j8 prefix=/tmp/git245 NO_GETTEXT=1 NO_TCLTK=1 NO_PYTHON=1 NO_PERL=1 NO_INSTALL_HARDLINKS=1 install
/usr/bin/git --version
/usr/bin/git --exec-path
```

The checks reported `git version 2.45.0` and `/tmp/git245/libexec/git-core`. The main Cargo workspace and the [protocol fixture](../../tests/transport/README.md) then ran from the source copy with locked, vendored dependencies. The host toolchain, accounts and Git settings stayed separate.

## Concurrent fixture execution

On Linux 2.47.3 a parallel run exposed a temporary script launch error, `Text file busy`. The adapter fixtures now invoke a [fixed launcher](../../crates/arbor-fixtures/fixture-git.sh) that reads per-test script data. No retry was added to production commands. All 31 adapter tests passed in 15 consecutive Linux runs of `cargo test --locked -p arbor-git --lib -- --test-threads=12`. The transport and workspace results in the table are from the subsequent full runs.
