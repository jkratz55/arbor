# Arbor

A native macOS Git client written in Rust. The macOS shell uses AppKit through objc2. Repository operations run through Git, with SQLite for local state and a portable Rust domain and application layer.

**0.1.0 development build.** Test on disposable checkouts first. Read the [working features and limitations](docs/08-development-release.md) and [verification record](docs/07-progress.md) before relying on it for important work.

**Update before Merge, Cherry-pick, Revert or Apply Stash.** Earlier builds could [overwrite ignored files](output/verification/checkout-paths.md) even on a clean checkout. Pause builds and back up private files first. If Arbor [reports an occupied path](output/verification/merge-blocked.png), inspect it, move local output somewhere safe and refresh before reviewing the operation again.

Replace earlier builds before committing. A stopped Git command can leave a new commit. If [HEAD changed](output/verification/commit-unconfirmed.png), check the observed ID and the files in History before reusing the message. [Review any newly staged changes](output/verification/commit-repeat-blocked.png) separately. If the [Git index is missing](output/verification/index-missing.png), preserve the checkout and follow the [recovery steps](docs/08-development-release.md#interrupted-setup). Previous builds could commit apparent deletions after index loss or [accept the wrong set of staged files](docs/07-progress.md#commit-approval-and-staged-paths) after a concurrent edit. If Arbor asks you to [verify a result](output/verification/commit-index-missing.png), check the indicated Activity entry and History before retrying.

Replace earlier builds before resolving conflicts. They could [report the wrong staging result](output/verification/resolution.md). If **Save and Stage** stops, export the draft, then check **Activity → Inspect Changes**. Git may already have staged the result. [Review the recovery steps](docs/08-development-release.md#interrupted-conflict-resolution) before retrying.

![Arbor reviewing a file with staged and unstaged edits](output/verification/changes.png)

Use **Help → Copy Diagnostics…** to [preview a local report](output/verification/diagnostics.png) before copying. Arbor excludes repository paths, user identities, URLs and raw errors.

## Open the app

Use an Apple silicon Mac, rustup, Xcode with the macOS SDK and Git 2.45 or newer at `/usr/bin/git`. The build targets macOS 14 and later. The app has been exercised on macOS 27.3. The non-UI workspace and authenticated tests also pass on [arm64 Linux with Git 2.45.0 and 2.47.3](output/verification/git-compatibility.md). The repository pins Rust 1.101.0.

```sh
cargo xtask bundle
open target/Arbor.app
```

The app bundle is locally signed for development. Use `cargo xtask archive` to rebuild it, verify its contents and produce a checked ZIP in `target/`. The command extracts and verifies the archive locally and prints its SHA-256 digest. Run `cargo xtask archive --smoke` on a Mac with a graphical session to launch the freshly extracted copy twice in a private temporary home. It checks the empty library, schema, database integrity, draft retention and signature with write access removed from the test bundle. The test stops only the two processes it starts. Quit all older copies and [back up the full support directory](docs/08-development-release.md#packaging-and-rollback) before upgrading. This build migrates to schema 7. Older builds cannot open that database. For an isolated sample, the following creates a disposable checkout containing two staged files and three unstaged paths, with one file in both groups. The fixture stays in a temporary directory so you can inspect it after quitting.

```sh
demo="$(cargo xtask demo)"
cargo run --locked -- "$demo"
```

You can omit the path for the library. The first time you open a checkout, review the physical folder and Git metadata paths. A trusted repository may run Git hooks, filters, signing tools and credential helpers.

## When Push stops

If the [remote moved](output/verification/push-moved.png) before Arbor sent an update, choose **Review Fetch** to check the fetch address. Confirm **Fetch** to refresh tracking branches. If the [tracking tip is ahead](output/verification/push-behind.png) or the histories diverged, **Compare** opens a [local diff](output/verification/push-compare.png) from your commit to the tracking tip. Neither action repeats the push.

## Checking a push after a connection failure

Open **View → Activity**, choose the push or tag publication and use **Verify Remote**. Check the original destination before allowing contact. Arbor records the advertised object and time alongside the original outcome. A new update to the same address and ref must wait for this check after an uncertain or interrupted publication. [Recovery and privacy](docs/08-development-release.md#recovery-and-privacy) covers changed addresses, older entries and local comparisons.

## Try a workflow

Select **retry.rs** in the sample. **View staged diff** and **View remaining edits** switch between its two versions. Stage a hunk and enter a summary. **Commit to branch** commits all staged changes, including files hidden by a filter. Use **Review** first to inspect the entire index. After a successful commit, [Show in History](output/verification/committed-history.png) opens that exact commit. In History, Command-click a second commit to compare them. For a [merge](output/verification/merge-parent.png), use the parent menu to choose the comparison base or ⇧⌘I to cycle through parents. Use File History or Blame to inspect a path and jump to a commit or its parent. Back returns to the selected row. [See the native screens](output/verification/README.md#native-content-captures).

[Amend and Merge editors](docs/08-development-release.md#amend-and-merge-drafts) keep separate messages per checkout, branch and selected commits. Close saves edits when draft storage is enabled. **Review…** opens a separate approval step.

In a diff, **⌘C** copies the selected code. **⇧⌘C** copies complete lines, including the line under the cursor. Both omit line numbers, Git prefixes and folded changes. Switch from [Unified](output/verification/unified-anchor.png) to [Split](output/verification/split-anchor.png) to compare the same line side by side. If the diff shrinks below 640 points, Split resumes automatically when space returns.

If Arbor quits while staging or unstaging, open [Activity](output/verification/index-interrupted.png) with **⌘4**. Refresh and select the interrupted operation. Choose **Inspect Changes** and compare both versions of each affected file. Use **Review Staged** before committing. An unchanged branch tip cannot tell you whether the index update finished. Arbor leaves that decision to you and never replays the operation.

If [Set Git identity](output/verification/open-unborn.png) appears, choose it and configure a name and email in Git Settings. Choose **Inspect**, then **Edit Repository…** to keep these values local. Arbor requires configured identity fields even when Git could guess them from the Mac account.

Enter a [commit summary](output/verification/composer-ready.png) and optionally add a [description](output/verification/composer-wrap.png). In compact windows, use **View → Edit Commit Description**. Check the author and signing setting above Commit. The button submits the whole index, including staged paths hidden by a filter. If your commit identity or signing configuration changes while reviewing, [check Git Settings and review again](output/verification/signing-expired.png).

In [a file with several hunks](output/verification/hunk-actions.png), use the chevron or **⌘L** to collapse or expand one section. **⌥↓** and **⌥↑** move between headers. Stage Hunk or Unstage Hunk opens the resulting index file for review. Expand a folded hunk before applying it. A line selection across a folded section omits its hidden changes.

With the caret in the main diff, use **View → Describe Diff Line** (⌥⌘I) to [identify the line](output/verification/line-description.png). The status bar shows the file, side, change type and line numbers. When marking changes, you can check which lines are marked and how many the next action will use.

In Unified view, [select separate pieces of text](output/verification/range-selection.png) to stage the changed lines they touch. Check the count and [proposed index](output/verification/range-preview.png) before applying. A line counts once, even if several selections touch it. Use the Lines command for changes across hunks. If you already have gutter marks, press Escape to return to text selection.

To [stage separate lines](output/verification/marked-lines.png), click inside an ordinary text change in Unified view. Press Space on each changed line you want to mark, or Command-click its line number. Move with the arrow keys. To replace one line, [mark both the removed line and its replacement](output/verification/study-a-1.png). Choose **Stage N Lines** or **Unstage N Lines** and check the proposed index contents. Press Esc to return to ordinary text selection. In the file list, Space acts on the selection. The [Stage and Unstage row buttons](output/verification/row-actions.png) preview only the clicked file, even when multiple files are selected.

Use **⌘[** and **⌘]** to go Back and Forward between Changes, Review and History. Return to the [filtered file and index side](output/verification/back-changes.png) or the [place you were reading in Review](output/verification/forward-review.png). If the index or HEAD has changed, inspect the current staged files before committing.

In longer lists, the [current group](output/verification/sections-unstaged.png) stays visible while you scroll. Filter by a path fragment to [preview staging only the matches](output/verification/sections-filtered.png). Clearing the filter restores the full list. From a clean checkout, open Stashes, select an entry and choose **Review Apply…** to [inspect the forecast](output/verification/stash-apply.png). Check the predicted conflicts and the index option before approving. Arbor keeps the stash after applying it.

If Git marks a file `assume-unchanged`, [Changes](output/verification/stash-hidden-clean.png) can report zero paths even when edits exist. [Stashes](output/verification/stash-hidden.png) identifies a flagged path. Back up your local edits, check the lowercase tags in `git ls-files -v`, clear the appropriate flags in Git and refresh. [Save Stash](output/verification/stash-preview.png) marks files that need a private plaintext recovery copy before Git converts them. See the [stash guide](docs/08-development-release.md#stash-safety).

### Interrupted Create or Clone

Clone downloads history into a private `.arbor-clone-…` folder alongside the requested location. Arbor [checks out files](output/verification/setup-checkout.png) at the requested path so Git can apply settings for that folder. Keep both paths and the parent folder in place until Git stops. If another folder takes the requested name, Arbor leaves both folders for review.

During [Clone](output/verification/setup-progress.png), use **Stop Operation** or ⌘. to interrupt Git. After an interruption, choose **File → Review Setup…** or select the [reminder in Repositories](output/verification/setup-library.png). Choose **Show in Finder** to inspect the requested folder. If you renamed or moved it on the same volume, use **Check Folder…** to [compare locations](output/verification/setup-moved.png). Once Git has stopped and you have checked the files, **Dismiss Reminder** clears the saved notice and leaves all files in place. See [setup recovery](docs/08-development-release.md#interrupted-setup).

## Verify changes

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo clippy --workspace --release --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo test --locked -p arbor-git --test local integration_additions
cargo test --locked -p arbor-git --test local -- late_unstage_index late_staging_index late_resolution_index interrupted_resolution_reports
cargo build --locked
# Use disposable paths for native fixture captures
export TMPDIR=/private/tmp
target/debug/arbor --ui-probe
env TMPDIR=/private/tmp target/debug/arbor --open-probe
# Repeat on Git with init.defaultRefFormat support
env TMPDIR=/private/tmp ARBOR_OPEN_REFTABLE=1 target/debug/arbor --open-probe
env TMPDIR=/private/tmp target/debug/arbor --draft-probe
env TMPDIR=/private/tmp target/debug/arbor --message-probe
target/debug/arbor --resolve-probe
env ARBOR_RESOLUTION_EXIT=before target/debug/arbor --resolve-probe
env ARBOR_RESOLUTION_EXIT=after target/debug/arbor --resolve-probe
target/debug/arbor --plan-probe
target/debug/arbor --hook-probe
env ARBOR_HOOK_EXIT=same target/debug/arbor --hook-probe
env ARBOR_HOOK_EXIT=changed target/debug/arbor --hook-probe
target/debug/arbor --signature-probe
target/debug/arbor --review-probe
target/debug/arbor --refresh-probe
target/debug/arbor --handoff-probe
target/debug/arbor --slow-probe
target/debug/arbor --stash-probe
target/debug/arbor --module-probe
target/debug/arbor --line-probe
target/debug/arbor --history-probe
target/debug/arbor --section-probe
target/debug/arbor --row-probe
target/debug/arbor --hunk-probe
target/debug/arbor --mode-probe
target/debug/arbor --settings-probe
target/debug/arbor --whole-probe
target/debug/arbor --discard-probe
target/debug/arbor --commit-probe
target/debug/arbor --publish-probe
target/debug/arbor --ref-probe
target/debug/arbor --pick-probe
```

To check how Arbor handles a crash during a write, run the [writer lifetime tests](crates/arbor-git/tests/write_lifetime.rs). They use temporary repositories and exit a test process while its Git child is still active.

~~~sh
cargo test --locked -p arbor-git --test write_lifetime
~~~

The [two-process macOS example](examples/instances_macos.rs) launches two AppKit applications in an isolated support directory with linked worktrees. It pauses the first commit in a temporary hook and verifies that the second process can read and refresh but cannot start another write. The peer opens [the running commit](output/verification/activity-running.png), waits for a repository change, refreshes Activity and checks [the resulting commit](output/verification/activity-finished.png). It runs once per Git object format in a logged-in macOS session and accepts no path arguments.

~~~sh
cargo run --locked --features ui-bench --example instances_macos
~~~

The opt-in [Git LFS test](output/verification/git-compatibility.md#git-lfs) uses a trusted executable from an absolute path. It creates its own Git configuration inside a disposable checkout. No global LFS install or server is needed.

~~~sh
ARBOR_TEST_LFS="$(command -v git-lfs)" cargo test --locked -p arbor-git --test local installed_lfs -- --ignored
~~~

The [authenticated transport suite](tests/transport/README.md) runs separately. Its own Rust workspace keeps test server dependencies out of the app. It requires TCP loopback, Git’s HTTP backend, CMake, a C toolchain and OpenSSH. All server, agent and credential state is temporary.

```sh
cargo test --locked --manifest-path tests/transport/Cargo.toml -- --nocapture
```

Integration tests use OpenSSH tools with a disposable signing key. Run native probes in a logged-in macOS session. Each opens AppKit windows using temporary configuration and a private database. [Screen captures](output/verification/README.md#native-content-captures) are saved under `target/`. Keep `TMPDIR=/private/tmp` for these fixtures to avoid capturing account-specific temporary paths. Inspect names, email addresses and paths before sharing. The [verification guide](docs/06-verification.md) details the expected results.

| Debug flag | What it exercises |
|---|---|
| `--message-probe` | Edit, autosave, recover, cancel, reopen, approve and delete Amend and Merge messages. Check two different incoming tips and the ordinary draft |
| `--draft-probe` | Clear replaced editors, retain the Unicode draft through a failed save, retry, block close during commit, switch branches externally, restore then close and check both drafts |
| `--open-probe` | Check initialization with ordinary and reftable storage, cancel and review setup, check [branch validation](output/verification/branch-invalid.png), text composition and [clone branch selection](output/verification/clone-branch.png), inspect a new project, stop a simulated clone, check setup reminders and saved and temporary trust, open a nested path, alias, linked checkout and bare repository |
| `--ui-probe` | Fourteen appearance configurations, tabs, split views, command search, hunk staging, commit, Activity, comparison, Dock reopen and twenty linked checkout cycles |
| `--view-probe` | Focus, selections, scrolling, Find, History position, a failed diff, a stale panel and a lookup that ends during a refresh. The window is never shown |
| `--resolve-probe` | Protected conflict context, Unicode edits, menu and palette actions, paused rebase, external edit, draft export, [interruption before and after staging](output/verification/resolution.md), [ignored file protection](output/verification/rebase-blocked.png) and separate Continue |
| `--plan-probe` | Commit paste and undo, fold and drop in rebase, reopening results, worktree trust and [private file protection](output/verification/worktree-private.png), stash previews, file attribution and deep navigation |
| `--hook-probe` | [Commit preparation](output/verification/index-preparation.png), Stop availability, double submission, unexpected hook change, [difference after a nonzero exit](output/verification/commit-unconfirmed-diff.png), draft retention and [Inspect HEAD](output/verification/activity-uncertain.png) |
| `--signature-probe` | Signed SHA-256 commit replaced by a hook, [missing signature](output/verification/signature-missing.png), retained draft and Activity inspection |
| `--review-probe` | Filtered paths, full index review, rejected commit, retry, new draft and exact SHA-256 tree |
| `--refresh-probe` | External disk, index, identity and signing changes, lock contention and invalidated review on refresh and Back |
| `--handoff-probe` | Launch a local test editor via NSWorkspace and observe its save without staging |
| `--slow-probe` | Cancel first scan, incomplete status, read-only mode, retry and resize |
| `--stash-probe` | Drop and restore through Activity, conversion backups, hidden edits, changed selection, forecast conflict and restore with index |
| `--module-probe` | Staged gitlink, dirty checkout, untrusted and inactive submodules |
| `--line-probe` | Keyboard marks, disjoint text selections, stale preview refusal, five confirmed writes and resulting index |
| `--history-probe` | Shallow boundary and deepening, search, lost selection, parent menu, numeric jump, keyboard wrap and wide graph alignment |
| `--section-probe` | Pinned headings, keyboard movement, filtered actions, Back and Forward, Unicode draft focus and expired Review |
| `--row-probe` | Stage and Unstage on unselected rows, preview invalidation, interrupted batch inspection, exact SHA-256 index |
| `--hunk-probe` | Private pasteboard, disjoint, continuous, folded and split selections, stale actions, focus changes during a read and scroll position across 300 hunks |
| `--mode-probe` | Mode, copy, binary, symlink, line endings, attributes, directory replacements and ambiguous names |
| `--settings-probe` | Four sections, value sources, text size and recent locations across windows |
| `--whole-probe` | Cancel resolution, stage deletion, restore empty executable and inspect paused merge |
| `--discard-probe` | [Stored index with local replacements](output/verification/stored-index.png), mixed-file recovery, refusal after a further edit, recreation of a missing executable, [interrupted cleanup](output/verification/recovery-interrupted.png), [branch recovery](output/verification/recovery-branch.png) without checkout and [Save Copy after a backup failure](output/verification/backup-stopped.png) |
| `--commit-probe` | Show exact commit after external branch update, moving and missing references |
| `--publish-probe` | Push preview, publication, moved remote, reviewed Fetch, local comparison, cancellation and persistent remote verification |
| `--ref-probe` | Busy branch guards, merged branch and annotated tag deletion, recovery objects |
| `--pick-probe` | Cherry-pick, Revert, Continue after conflict resolution and a [blocked Merge](output/verification/merge-blocked.png) followed by fresh approval |

The [large-index test](output/verification/large-index.md) creates a disposable 160,001-entry index. It cancels preparation, checks the untouched repository and retries Commit, Stage and Unstage. Allow working space for several copies of the index.

```sh
cargo test --release --locked -p arbor-git --test large_index -- --ignored --nocapture
env ARBOR_INDEX_FORMAT=sha256 cargo test --release --locked -p arbor-git --test large_index -- --ignored --nocapture
```

The opt-in performance test below generates large repositories on disk. It compares every repeat History page with the first and reports their timings separately. Set `ARBOR_PROFILE_HISTORY=1` for five additional direct Git comparisons of topological traversal, full metadata and reads with known commit order. See the [measurements](output/verification/README.md#history-page-reuse).

```sh
cargo test --release --locked --test performance -- --ignored --nocapture
env ARBOR_STRESS=1 cargo test --release --locked --test performance -- --ignored --nocapture
```

For release-mode AppKit measurements on macOS, run the separate example below. It creates a disposable checkout. Fixture creation can take a while. Add `--quick` for two rounds, `--first` for a single initial status or `--stress --cycles` for 20 rounds on the largest fixture. Add `--exercise` to the stress cycles for the separate cancellation and selection check or `--capture` to capture the preview. The benchmark logs both elapsed and main-thread CPU time for window callbacks. Pass `--active` to compare a user-initiated macOS activity with the default run. Use `--soak` for 100 cycles with heap, weak-reference and AppKit event counts. Add `--drain` to retire the final checkout and sample memory after 1, 5 and 15 seconds in the library. Add `--drafts` to enter a different disposable commit description on each round. The ordinary bundle excludes the benchmark feature.

```sh
cargo build --release --locked --features ui-bench --example measure_macos
target/release/examples/measure_macos
target/release/examples/measure_macos --stress --cycles --drain
target/release/examples/measure_macos --soak --drain
target/release/examples/measure_macos --soak --drafts --observe-stores --drain
```

The last command checks that retired text views and their stores contain no text at cycle boundaries and during the final idle interval. See [editor lifetime](output/verification/memory.md#retired-editor-contents) for the controls used to distinguish a quiet run from an additional AppKit event.

## Code map

| Location | Responsibility |
|---|---|
| [src](src/main.rs) | App assembly and private rebase editor invocation |
| [arbor-domain](crates/arbor-domain/src) | Portable Git values, patch selection, history, conflict and replay models |
| [arbor-app](crates/arbor-app/src) | Commands, ports, request ordering, cancellation, background runtime and watches |
| [arbor-git](crates/arbor-git/src) | Unix Git adapter, discovery, read models, mutation guards and reconciliation |
| [arbor-store](crates/arbor-store/src) | SQLite migrations, bookmarks, trust, drafts, journal, locks and recovery copies |
| [arbor-volume](crates/arbor-volume/src) | The macOS volume identifier behind saved trust, drafts and recovery copies |
| [arbor-macos](crates/arbor-macos/src) | Rust AppKit windows, menus, controls, text, drawing and native test harness |
| [arbor-fixtures](crates/arbor-fixtures/src) and [tests](tests) | Disposable repositories, rebase editor tests and scale measurements |
| [xtask](xtask/src) and [packaging](packaging) | Local bundle, icon, third-party notices and separate distribution workflow |

[Research and design](docs/README.md) · [Implementation plan](docs/05-agent-plan.md) · [Acceptance catalog](docs/06-verification.md) · [Build evidence](output/verification/README.md)
