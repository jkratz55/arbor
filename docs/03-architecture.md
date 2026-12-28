# 03 · Rust and native architecture

[Guide](README.md) · [Interaction contracts](02-product-and-ux.md) · [Git contracts](04-git-contracts.md)

## Architecture decisions

### ADR 1 · Latest stable Rust

Use the latest stable Rust release available **when implementation begins**. The [Rust release team announced 1.101.0 on December 24, 2026](https://blog.rust-lang.org/2026/12/24/Rust-1.101.0/). The local compiler at research time was 1.100.1. Planning did not change it. Keep edition 2024. Compiler version, minimum supported compiler and edition are different controls. [Edition guide](https://doc.rust-lang.org/edition-guide/rust-2024/index.html) · [Cargo rust-version](https://doc.rust-lang.org/cargo/reference/rust-version.html)

At A00 resolve stable against the [release index](https://blog.rust-lang.org/releases/), install the matching toolchain in the build environment, verify `rustc +stable -Vv` and `cargo +stable -V`, and record the exact release in `rust-toolchain.toml` with minimal profile, rustfmt and clippy. Set workspace `rust-version` to the tested minimum, initially that release. Commit Cargo.lock. Pin for reproducible builds and test moving stable in CI. On each stable release update the pin, check dependencies and repeat the full suite before the next build ships. Nightly features require a new decision. Keep all application logic, native glue, helpers and test generators in Rust.

### ADR 2 · macOS as the first platform

Proposed minimum macOS 14 on Apple silicon. Test the oldest supported and latest stable OS. Add Intel only with an available build and test machine. The user selected macOS first with a portable Rust core. The existing package is called `arbor`. No other OS has been ruled out. Avoid promising another UI on a fixed schedule.

| Approach | Native fidelity | Portability and risk | Decision |
|---|---|---|---|
| [objc2](https://docs.rs/objc2/latest/objc2/) with [AppKit bindings](https://docs.rs/objc2-app-kit/latest/objc2_app_kit/) | Actual AppKit windows, tables, text, accessibility and menus | Each additional OS needs a shell. Rust ownership across Objective-C delegates needs careful testing | **Recommended**. Prove it in G0 |
| [GPUI](https://gpui.rs/docs/) | Compiled Rust, custom-rendered UI | Shared UI on multiple desktop systems. Validate text services, assistive access, releases and native conventions | First alternative if simultaneous platforms become important |
| [iced](https://github.com/iced-rs/iced) | Rust widgets and rendering, composable update model | More custom work to reproduce desktop tables, docking and text behavior | Evaluate only against the same G0 tasks if necessary |
| [Slint](https://slint.dev/desktop) | Compiled UI with Rust integration | Additional UI language and backend decisions | Lower fit for a Rust-only implementation |

No embedded browser, HTML renderer for app surfaces, JavaScript runtime, Electron or Tauri. OS browser handoff for an explicitly opened help or provider URL is separate. Keep native objects out of core crates. A future Windows or Linux implementation consumes the same commands and immutable view models. Cross-compile and run portable tests on Linux from the first CI matrix. Don't prebuild several renderers.

### ADR 3 · Use installed Git as the source of truth

Prefer a single Git executable for object access and mutations. Its configured credentials, identities, signing, attributes, worktrees, hooks and filters must be part of the product experience. Costs include process startup, byte-oriented parsers, version differences and trust. Use bounded streaming and batch queries. Avoid competing writers or reimplementing an index. If profiling demonstrates a read bottleneck, compare a Rust library on fixtures against Git behind a read-only interface before adopting it.

Use system Git or an explicitly selected absolute executable. Proposed functional floor is Git 2.45 with capability probes, including `--no-lazy-fetch` where needed. Validate this floor in A02 against patched distributions. Raise it or restrict unsupported operations if probes fail. An old version number alone cannot establish security support. The local smoke checks used Apple Git 2.54.0. Document executable location, selected version and feature checks in Diagnostics. No automated installation, PATH shell startup or silent switching after launch.

## Source layout and dependency direction

Convert the existing single binary into the workspace host during implementation. Keep the root package as the only normal entry point and use `resolver = "3"`. The following paths are proposed. Break a module into its own crate only at an ownership or dependency boundary.

| Path | Responsibility and allowed dependencies |
|---|---|
| `src/main.rs` | Compose runtime, adapters and platform shell. Dispatch private helper modes before launching the UI. No Git policy |
| `crates/arbor-domain` | Value types, routes, reducers, graph lanes, patch selections, preconditions, recovery eligibility. Pure Rust, no I/O |
| `crates/arbor-app` | Use cases, command descriptors, task scheduler, operation lifecycle, effects and port traits. Depends on domain |
| `crates/arbor-git` | Executable resolver, process runner, typed argv builders, parsers, probes, query/mutation implementation. Depends on app ports and domain |
| `crates/arbor-store` | SQLite, migrations, private backups, settings and window state. Implements app ports |
| `crates/arbor-volume` | One audited system call that reads a volume UUID. No policy and no dependencies on other crates |
| `crates/arbor-macos` | AppKit delegates, controllers, tables, attributed text, drawing, accessibility, native dialogs, Keychain if required, filesystem event bridge. Depends on app and domain |
| `crates/arbor-fixtures` | Test-only disposable repositories, clocks, fake Git child, transports, helpers and benchmark data |
| `xtask` | Rust build, package, reproducible fixtures and verification commands, excluded from the shipped bundle |

Root constructs concrete ports. UI only sends intents and consumes snapshots. No adapter depends on another adapter's internals. Begin with standard library types, `objc2`, `objc2-foundation` and `objc2-app-kit` on macOS, Tokio for process and channel support, `rusqlite` for local storage, `tempfile` for tests. Choose current compatible releases in A00 with minimum required features and licenses recorded. Avoid a runtime per window. Keep dependency list and unsafe blocks reviewable. Use `#![forbid(unsafe_code)]` outside audited platform or process boundary modules. For every exception document invariants and test lifetimes.

## Data contracts

The following Rust-like notation fixes semantics. It need not compile verbatim.

```rust
struct RepoId(FileIdentity);             // physical common Git dir, local random ID in store
struct WorktreeId(RepoId, FileIdentity); // physical per-worktree Git dir
struct Oid { format: ObjectFormat, bytes: Box<[u8]> }
struct RepoPath(Vec<u8>);                // validated, relative, native bytes on macOS
enum Head { Unborn(FullRef), Attached(FullRef, Oid), Detached(Oid) }
enum Side { Unstaged, Staged, Unmerged, Revision(Option<Oid>, Oid) }
struct RequestKey { window: WindowId, wt: WorktreeId, epoch: u64, slot: Slot, seq: u64 }
struct FileKey { path: RepoPath, orig: Option<RepoPath>, side: Side }
struct PathState { key: FileKey, status: Status, modes: Modes, blobs: BlobIds, flags: Flags }
struct Snapshot {
    wt: WorktreeId, epoch: u64, head: Head, operation: OperationState,
    upstream: Option<Tracking>, index: IndexStamp, staged_paths: [u8; 32],
    files: Arc<[PathState]>,
    refs: Arc<[Reference]>, capabilities: Capabilities, observed: Instant,
}
struct Plan {
    id: OpId, wt: WorktreeId, action: Action, expected: Preconditions,
    impact: Impact, backup: BackupPolicy, expires: Instant,
}
enum Outcome {
    Applied(Receipt), NoChange, Paused(OperationState), Blocked(Reason),
    Failed(Failure), CanceledBeforeWrite, Uncertain(VerificationPlan),
}
```

- Approval uses two separate comparisons from one coherent read. The [listing](../crates/arbor-git/src/special.rs) remains independent of HEAD so the same index can be checked after a commit. The [staged paths](../crates/arbor-git/src/status.rs) describe the proposed changes against that HEAD, including empty additions. The Git worker derives both. Native Review and Back store the two fixed-size values and the observed HEAD and identity.
- Repository identity combines canonical physical directory with file identity, using the volume UUID and inode. A device number only identifies a folder while its volume stays mounted, so never store one as a durable name. Volumes without a UUID fall back to it. Recheck before writes, distrust replaced paths, and treat moved or recreated directories as new until verified. Common repository owns refs, stash, graph and mutation queue. Per-checkout identity owns HEAD, index, working files, operation state and drafts. Bare repositories have a separate read route. Never use a display name as a key.
- Use typed full refs, object format and length validated full IDs. Abbreviate only in views, lengthening for ambiguity. Keep OS-native bytes through argv, IPC and SQLite BLOBs. Escape undecodable bytes, tabs, newlines, directional controls and ambiguous names for display, keeping the actual values separate. Never build arguments by reparsing a display string.
- `IndexStamp` represents semantic entries (mode, stage, path, blob, relevant flags) and optional review tree. Capture a conservative change token for fast invalidation. Recompute authoritative facts before writes. Do not rely on mtime alone. `Preconditions` also captures relevant symbolic HEAD, OIDs, operation, path bytes/content identity, effective remote endpoint and config digest where relevant. Approval expires on any material difference. Snapshot epochs can invalidate requests but cannot prove a file is unchanged.
- `OperationState` covers idle, merge, rebase, cherry-pick, revert, bisect, mailbox apply, unmerged outside a sequencer, locked and unknown. Keep unmatched states observable and mutation-disabled. A snapshot can be partial. Counts are unknown until complete. Prior facts always carry their observation time.

### Ports, events and reducers

| Boundary | Interface and contract |
|---|---|
| `GitRead` | `discover`, `status`, `refs`, `history_stream`, `patch`, `blob`, `blame`, `worktrees`. Each takes context, budget and cancellation. Streams have an explicit end or error |
| `GitWrite` | `prepare(intent, snapshot) -> Plan`, `execute(approved_plan, progress) -> Outcome`, `reconcile(op_id)`. No public raw command strings |
| `Store` | Transactional typed operations for bookmarks, settings, drafts, journal, trust and recovery metadata. No SQLite handles in UI |
| `Platform` | File identity, watcher hints, secure native dialogs, reveal/open, lifecycle, activation, main-thread dispatch and notifications |
| `Clock / Ids` | Monotonic deadlines, wall clock for display, injectable operation IDs. Use deterministic doubles in tests |

A single command registry declares stable ID, title, scope, menu, shortcut, predicate, disabled reason, confirmation level and handler. Example IDs are `repo.open`, `index.stageSelection`, `commit.review`, `commit.create`, `ref.switch`, `sync.push`, `resolve.stage`, `sequence.abort` and `activity.recoverBranch`. Every shortcut, menu, palette and context action dispatches the same typed intent. Reject invalid intents in the application layer even if the UI disabled them.

1. A main-thread controller maps native events to `Intent`. The reducer returns updated presentation state plus effects. Schedule work and repaint without waiting for I/O.
2. One shared background runtime executes typed effects. Per common repo allow one mutation at a time, including fetch, stash and worktree operations. Allow at most two expensive reads per repository and four Git children globally initially. Reserve capacity for a foreground action. Coalesce repeated equivalent requests and fetches. Separate read cancellation from the write queue. No queued write runs on expired approval.
3. Bound result channels to 32 chunks per worker. Paginate commit metadata in 200-row batches. Drop superseded reads, merge progress events to at most 10 per second, and never drop a terminal outcome. Prioritize visible status and selected content over prefetch. Use bounded caches, initially 64 MiB for decoded text and 32 MiB for graph data per active repository with a global 192 MiB cap.
4. Deliver immutable results through a main-queue wakeup. Match the entire request key, current selection, comparison and snapshot. Stale read results cannot replace content. Write completion always reaches the shared journal even if the originating window closed. Invalidate related checkout snapshots and refresh the relevant views. Avoid holding locks over child I/O, UI callbacks or await points.
5. Treat filesystem events as hints. Watch checkout, common dir, worktree Git dir and relevant config separately. Exclude internal cache noise, coalesce 150 ms with a 1 s maximum burst delay, and perform a full refresh on overflow, activation, explicit Refresh or write completion. Keep a dirty bit during writes. No automatic network request on focus. Observations while a write is running cannot re-enable mutation controls.

### Native shell

Use [MainThreadMarker](https://docs.rs/objc2/latest/objc2/struct.MainThreadMarker.html) to construct and access UI. Keep delegates retained by their owning controller, use weak references for callbacks, release subscriptions on close and contain panic at FFI boundaries. Test closing with pending work. Use one autorelease pool per bounded callback batch where needed.

- NSApplication, NSWindowController, NSToolbar, NSSplitViewController, NSOutlineView and [NSTableView](https://docs.rs/objc2-app-kit/latest/objc2_app_kit/struct.NSTableView.html) implement the shell. Use reusable cells with model-backed identifiers for file, history and operation lists. Never allocate one view per commit.
- Draw lane connectors in a custom cell within the commit table. Native text, badges and parent actions remain separate accessibility elements. For diffs use a shared row index and visible range, text layout for visible lines plus overscan, a separate gutter, native selection, clipboard, search and accessibility. Test precise trackpad motion, scrolling while rows arrive, IME composition and selection spanning offscreen rows. Use standard NSTextView for messages and conflict output.
- Use native sheets for confirmation and panels for file selection. Long operations remain in Activity. Restore focus to the invoker on dismissal. Respect appearance changes without reopening a repository.

## Durable local state

Proposed root `~/Library/Application Support/Arbor/`, private directory mode 0700, files 0600. Use a single SQLite writer, foreign keys on, schema versioning, transactional migrations, pre-migration backup and rollback on failure. Keep the database on local storage. SQLite [WAL](https://sqlite.org/wal.html) and associated files need the same privacy handling. Use durable commits for journal transitions before destructive writes. If a newer schema is present, offer read-only Git browsing. Never replace a corrupt database automatically.

| Table | Key and minimum fields |
|---|---|
| repositories, worktrees | Local UUIDs, unique physical identity, canonical path bytes, common ID, display name, pin, last open, trust decision and identity evidence |
| windows | Checkout, role, split sizes, route, scope, selected IDs and appearance. Ignore missing selections |
| drafts | Checkout + branch or detached ID + mode, text, body, revision, base HEAD, updated time. Separate normal/amend/merge modes |
| operations | Op ID, repo, checkout, verb, phase, timestamps, affected refs, before/after OIDs, redacted diagnostic category, recovery ID, outcome |
| recovery | Recovery ID, kind, originating action, local ref or protected relative path, size, checksum, original meta, expiry, status |
| settings | Versioned key/value, scope and source. No secrets or Git config mirror |

Draft edits debounce at 300 ms and flush on switch/close. Save locally by default with an opt-out and delete command. For unexpected HEAD changes offer to restore the earlier draft under its original identity. Clear only on verified success or explicit deletion. History summaries and patch bodies are queried from Git, excluded from general logs. Persist only required backup data. Remove expired operational metadata after 90 days by default. Expire protected backups as specified in [GIT-10](04-git-contracts.md#git-10--journal-and-recovery). Forgetting a repository warns separately about retained recovery items.

## Privacy, failure and distribution

- Repository trust precedes Git invocation against a checkout. Recheck physical identity and linked metadata before operations. Trusting a path acknowledges configured hooks, filters, fsmonitor, credential programs, signing and other executable behavior. Follow [Git's security guidance](https://git-scm.com/docs/git#_security) and [safe.directory](https://git-scm.com/docs/git-config#Documentation/git-config.txt-safedirectory). Never exempt a path or use wildcard trust. Revocation stops new work, cancels background reads and removes watcher access. Explain outstanding writes.
- Use system Git credential helpers, SSH agent and configured external signing UI first. No Arbor passwords, OAuth database, ambient environment dump, analytics, avatars fetched by email or code upload. Require an explicit operation before contacting a remote. Offline inspection of incomplete clones must prevent lazy fetches. User-configured external programs can have side effects, disclose this boundary. No direct password field until a separate secure integration is designed.
- Diagnostic export is opt-in with preview. Prefer allowlisted structured data (versions, durations, operation name, failure class). Exclude remote credentials, tokens, full paths, refs, user details, env, argv, commit and file contents. Keep scrubbed transient stderr local and bounded. Secrets cannot be reliably removed from arbitrary hook text, so exclude raw output from persistent/exported logs.
- One app process owns the common-dir scheduler. Secondary opens route to it. Use an interprocess advisory lock in the app support directory per repository for multiple instances. This does not synchronize third-party tools. Git's locks and ref checks are authoritative. A lock conflict stops the operation. Never delete another program's lock. Detect interrupted journal entries on launch and reconcile from observable state. Do not replay writes.
- Before the first destination change, [record the setup attempt](../crates/arbor-store/src/setup.rs) in the private database. This uses the existing settings key space under `setup/v1/`. Store a random attempt ID, a Create or Clone flag and the approved physical path bytes. Before Git starts, bind that attempt to the directory’s device and inode under `setup-directory/v1/`. For Clone include the private sibling name. Compare both the requested path and the observed directory identities when checking for a pending setup. Clear both records in a single transaction. The source URL, branch and diagnostics stay out of the record. A hashed destination key names a private advisory lock. Retain the empty lock file for reuse. While the writer is active, the child inherits this lock. Clearing a reminder requires exclusive access and an exact attempt match. Keep restoration independent of filesystem availability. Never scan a destination to populate the Library.
- The [setup worker](../crates/arbor-git/src/setup/create.rs) pins the destination with an open directory descriptor. Its [child setup](../crates/arbor-git/src/runner/child_lease.rs) uses `fchdir` before exec, closes the duplicate on exec and never changes Arbor’s own working directory. Create prepares a private repository inside the destination and publishes the checked metadata with a same-filesystem rename that refuses replacement. [Clone](../crates/arbor-git/src/setup/clone.rs) downloads into a private sibling without checking out files. The worker moves that folder to the requested name with an exclusive rename. It rechecks the root, origin and branch. The [checkout worker](../crates/arbor-git/src/setup/checkout.rs) then uses the approved location for Git attributes, filters and hooks. It prepares a separate index inside the installed metadata directory. An exclusive rename installs that index once the files and commit pass verification. A stopped operation can leave transferred history, private index data and partial files. Both workflows recheck the folder before opening.
- A Git writer can outlive its launching app. The [Unix process boundary](../crates/arbor-git/src/runner/child_lease.rs) duplicates the empty advisory lock file above the standard streams with close-on-exec set. Only in the forked writer does the pre-exec callback clear that flag. It uses an owned descriptor and async-signal-safe fcntl. It allocates nothing, acquires no Rust locks and aborts the launch on error. Removal includes the exclusive checkout lock as well. The normal path explicitly unlocks after reaping and reconciliation. Abrupt process exit or an abandoned wait leaves release to the last descriptor close. A helper retaining a descriptor after a crash can delay recovery. Configured tools can close descriptors or modify Git state independently. This mechanism coordinates cooperating Arbor instances sharing a support directory.
- Target a signed, hardened, notarized app bundle for direct distribution. Use [Apple's notarization process](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution). Document OS entitlements and any embedded helper. Keep signing secrets off developer machines and untrusted CI jobs. Local unsigned builds are sufficient for development. Shipping requires authorized signing materials, a clean-machine test and verification evidence. Defer automatic update distribution until a signed channel is designed.
