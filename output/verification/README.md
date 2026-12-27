# Arbor 0.1.0 · Local verification

27 December 2026 UTC · macOS 27.3 build 26C62 · arm64 · 128 GiB · Rust and Cargo 1.101.0 · Apple Git 2.54.0 at /usr/bin/git. Development workspace with no source commit yet. The [source manifest](source.sha256) records 184 inputs including the code, tests, lockfiles, packaging and CI configuration. Check the listed files with `shasum -a 256 -c output/verification/source.sha256` from the project root. [Reproduction commands](../../README.md) · [Release and recovery guide](../../docs/08-development-release.md)

[Acceptance status](../../docs/07-progress.md#acceptance-review) · [354 tests passed with three Git builds](test-results.txt) · [Native captures](#native-content-captures)

## What ran

| Check | Observed |
|---|---|
| Cargo formatting, locked build, all-target, all-feature Clippy with warnings denied in debug and release | Passed locally |
| Clean offline build | Copied source and manifests to a fresh path without target artifacts. Release builds caught a worktree probe call to a debug-only helper and later two references to the test speech sample. After guarding the assertions a clean, locked release build succeeded offline on this Mac. CI includes a macOS release build and optimized Clippy checks with benchmark features. The hosted workflow has not run here. Separate builds produced different Mach-O UUIDs. This is a buildability check, with no byte-reproducibility claim |
| Portable workspace | Arm64 Linux container, [Git 2.45.0 and 2.47.3](git-compatibility.md), Rust and Cargo 1.101.0. Compared the 181 source, test, packaging and Cargo manifest inputs shared with the Mac against the [source manifest](source.sha256). The CI workflow, Cargo configuration and toolchain selector are environment specific and excluded from that comparison. Each run passed 354 tests with the scale, large-index and installed LFS checks counted separately. Ran offline under the unprivileged nobody account with vendored dependencies, a read-only source copy, a temporary writable build directory, no network or added capabilities. An earlier run as an unmapped UID failed the OpenSSH fixture. The full run with an account known to OpenSSH passed. No AppKit dependencies in the portable layer. This checks the core, Git adapter, store and fixtures. Hosted CI and Linux UI are outside this run |
| [Stage and Stash conversion checks](../../crates/arbor-git/tests/local.rs) | Reproduced an unreviewed index blob and loss of original working bytes during Stash. In both object formats the corrected worker declined the stale operation before starting the live write. A fresh review allowed the intended conversion and protected the exact stash input. |
| [Attribute values](../../crates/arbor-git/src/special.rs) | Rejected changes to filter name, command, automatic line endings and EOL with identical status and converted path sets. Verified Recovery for drivers called `unset` and `unspecified` while leaving an unfiltered control file out of the copy list. |
| [Concurrent reads](../../crates/arbor-git/src/observation.rs) | Paused the semantic index during an external change to file conversion rules. Verified that refresh repeated and matched a fresh snapshot on all three Git builds. |
| Locked workspace suite | 354 passed. Includes five [Git termination tests](../../crates/arbor-git/src/runner/termination.rs), five [writer lifetime tests](../../crates/arbor-git/tests/write_lifetime.rs), five [history replay tests](../../crates/arbor-git/tests/history_order.rs), 190 integration tests in [local.rs](../../crates/arbor-git/tests/local.rs), 16 [session tests](../../crates/arbor-git/tests/sessions.rs), eight [replay and editor tests](../../tests/replay.rs) and migrations from all five prior schemas. The scale, large-index and installed LFS tests run separately |
| [Two AppKit processes](../../examples/instances_macos.rs) | Five consecutive runs per object format, ten pairs total, passed on schema 6 using a shared private database and separate linked worktrees. The second process read status during a commit hook and refused branch creation on the common-directory lease. It coalesced 32 activation hints and read again before release. Activity showed a single Running commit. Refresh after watcher invalidation kept the peer on All Worktrees and showed the observed result in the selected row. After observing the changed ref, a fresh request created a different branch. Checked one hook invocation, exact tree and parent, no blocked branch and exactly two Applied entries with correct ownership. This exercises [the native event loop](../../crates/arbor-macos/src/instances.rs) and production command service. The branch plan is submitted directly without opening the naming prompt. Finder routing is separate |
| [Writer lifetime](../../crates/arbor-git/tests/write_lifetime.rs) | With lock inheritance disabled in a temporary source copy, both the live commit and removal tests reported Interrupted too early. With inheritance enabled, the sibling could read, the writer lease refused another operation, and the checkout under removal refused another open. The removal fixture exits without deleting the worktree. A [descriptor test](../../crates/arbor-git/src/runner/child_lease.rs) held two locks after abandoning a wait, excluded an unrelated third lock and verified release after the child exited. |
| Git 2.45 interruption timing | An initial pre-commit test expected a new HEAD and observed the old one. The protected index and working edit require verification regardless of whether the message reached Git before owner exit. The cause was not reproduced in 45 traced repeats. Git reported a broken pipe after successfully creating commits in traced runs. The final tests distinguish the early exit, rejection and receipt of the complete message. The latter requires one exact commit. |
| [Describing a line](line-description.png) | The palette returned to the same UTF-16 selection. The focused editor reported the line role and side across a split switch and two staged review files. Checked the notification dictionary, current mark, total, repeated Space, Escape, no feedback during ordinary movement, fresh staged counts and commit ID. The probe stops before asking macOS to speak. Real VoiceOver output is unverified. |
| [Backup refusal](backup-stopped.png) | The native fixture disabled private backups, requested discard twice, canceled export once and saved the 11-byte working file on the second refusal. The probe supplied the destination. Two failed receipts, no new backup, unchanged checkout and index, private 0600 export and unchanged preference. Separate tests exported earlier staged bytes, isolated partial and uncommitted copies after real child exits, and refused altered recovery files, changed folders and missing ref receipts. Late damage after Git wrote produced Uncertain |
| [Unrecorded ref](recovery-unrecorded.png) | Interrupted a real Amend protection between the Git update and SQLite record. Verified selection of the earlier commit after independent changes. A late source move prevented branch creation. A symbolic replacement elsewhere no longer suppresses the audit. The [native review](recovery-branch.png) canceled once and preserved the exact SHA-256 commit on a new branch with no checkout change. The source and warning remained |
| Recovery identifiers | A removed ID exported a newer copy in the failing test. Schema 5 fixed this with SQLite AUTOINCREMENT. Migrated from schemas 1 through 4 and verified old record IDs, checksums, paths, mode and expiry, followed by allocation above the prior high ID after deleting all rows. On both Git formats a retired ID could no longer export, restore or remove the next copy |
| Tracked discard | Injected a second writer inside Git restore for a modified and a deleted file with both hash formats. The competing save survived and staging stayed intact. Restored mode and contents on a mixed path with literal special characters and a newline. Recreated missing parent directories. Refused changed index, replaced contents and additional metadata. Save Copy remained available |
| [Diagnostic export](diagnostics.png) | Previewed and copied an eight-line report under ordinary conditions and with a [stale index](diagnostics-stale.png). The native probe exercised Cancel and Copy separately with a private pasteboard. No clipboard access was requested on cancellation. [Two portable tests](../../crates/arbor-app/src/diagnostics.rs) checked malformed versions, sensitive error strings and reset behavior. The session exercise checked invalidation and isolation |
| [Missing signature](signature-missing.png) | The native SHA-256 fixture used a temporary SSH key. A hook replaced a signed commit with an unsigned equivalent, preserving the tree, parents, identities and message. Checked the warning, retained draft and Activity after double submission. The [worker tests](../../crates/arbor-git/tests/local.rs) also covered launch-time changes, altered identities, amend and three conflict continuations. Git verified fixture signatures independently. Arbor checks stored header presence only |
| [Signing configuration](signing-expired.png) | Changed the configured key during Review and again in History. Both invalidated Review with the draft intact. On both Git object formats, changed key, program, format and SSH key command settings stopped the worker before hooks or signing. A color preference change allowed verified SSH signing. Merge and rebase checks exercised stale signing choices |
| [Commit composer](composer-ready.png) | Checked the empty accessible prompt, guarded provisional input, verified the signing row and diff selector at 14 size and appearance combinations and retained a UTF-16 emoji selection at the height cap. Compared [compact](composer-compact.png) and [wrapped](composer-wrap.png) layouts. Verified native mode selection, narrow fallback and automatic restoration |
| [Native direct commit](../../crates/arbor-macos/src/commit_probe.rs) | Filtered Changes to one unstaged file, checked keyboard focus gating, clicked Commit and compared the result with the pre-recorded SHA-256 tree and parent. Verified the remaining disk edit, cleared draft and file-list focus. A peer committed before Show in History. The link selected the original commit, then Back restored the filter |
| [Interrupted staging](index-interrupted.png) | The SHA-256 row probe began a batch without recording its result, then completed two later operations. Activity identified the interruption, showed the current one staged and three unstaged paths and returned to Changes without another write. The [Git subprocess tests](../../crates/arbor-git/src/runner/index_input/tests.rs) separately exercise exits during delivery and reopening the database. |
| [Ignored files during integration](checkout-paths.md) | Reproduced six local overwrites and a mistaken Activity phase. Nine tests exercise additions, rename targets, protected directories, alternate conflict filenames, replacement during tip protection and late stash refusal. |
| [Index verification and interrupted resolution](resolution.md) | Five worker tests check post-write replacement, index flags and observed conflict state. Native tests before and after staging checked draft retention, protected contents and the [Inspect Changes action](resolve-activity-after.png). |
| [Git termination](termination.md) | Killed Git while it held the checkout lock and after a ref update. Verified [observed HEAD](commit-unconfirmed.png), [difference from review](commit-unconfirmed-diff.png), [draft and retry guard](commit-repeat-blocked.png) and Activity. The two additional hook variants use the existing native probe. |
| [Large index preparation](large-index.md) | A real Git index above 128 MiB passed interrupted preparation, commit, stage and unstage in SHA-1 and SHA-256. [AppKit progress](index-preparation.png) showed the active phase and Stop shortcut while Commit was disabled. The opt-in tests are separate from the workspace count. |
| [Commit approval](commit-approval.txt) | Five regression tests passed in ten debug runs and in release mode. The previous direct path accepted an extra empty addition after external staging. An index temporarily replaced during tree capture allowed a hook to add an unapproved file without a mismatch warning. Both cases now stop before the commit hook. The linked worktree split-index test also confirmed a real commit without changing the main index. |
| [Intent to add](intent-to-add.png) | Both native observation probes checked [external staging](intent-staged.png) and revocation through Back. A real post-commit hook moved the index away. Two submissions created one commit with the expected tree. Arbor kept the draft and showed [a verification warning](commit-index-missing.png) with a separate selectable HEAD field. The first version of the alert visually hyphenated the object ID. The replacement shows the whole ID on one line. |
| [Missing index](index-missing.png) | Direct commit previously accepted apparent deletions after the index was moved aside in a fixture. [Three regressions](index-recovery.txt) passed in release mode and ten repeated debug runs. Removing a valid empty index invalidated approval even with identical entry fingerprints. Both AppKit observation fixtures retained the draft, showed read-only recovery, kept History available and required another review after restoration. An initial full run sent a History step to the new recovery test. Fixture selection now checks the launch argument. The full native rerun passed. |
| [Invalidated review](external-index.png) | Two observation probes verified a preserved draft after a real index lock and external staging. Attempting Commit after replacement issued no write. Review again enabled Commit only after the new staged patch included the externally edited README. The resulting HEAD remained unchanged |
| [Native outbound review](../../crates/arbor-macos/src/sync.rs) | Started Push without an upstream, confirmed the new destination preview included a commit already tracked on another remote, cancelled, retried and published to a disposable bare repo. Verified exact tracking, zero outgoing rows, unmodified main and a newer peer commit surviving cancellation of replacement. The local suite checked 50 displayed commits, 100 displaced commits, refusal of 101, stale reviews and extra update prevention |
| [Native reference reviews](../../crates/arbor-macos/src/ref_inspector.rs) | The SHA-256 probe checked disabled actions for an [occupied branch](branch-occupied.png), deleted a [merged local branch](branch-delete.png) and inspected and removed an [annotated tag](tag-annotation.png). Verified both recovery objects, unchanged index and surviving tips. The portable tests also checked stale tracking, current rename, unmerged upstream, a tag pointing at a blob and a late symbolic redirect |
| Named scope | Selected main without checkout, advanced it externally, retained the inspected root while the graph grew from one commit to three, renamed the ref and checked that the missing scope had no action target. Back and Forward distinguished the missing name from Current HEAD |
| Native conflict editing | Verified region-only Select All, rejection of changes across protected edges, multi-range refusal, multiline CJK and emoji edits across navigation, both combination orders, an empty result and a replacement without a final newline. Menu and palette eligibility followed the review state. Synthetic marked input blocked acceptance. Checked stale and busy controls including the merge-app button. Physical input methods and third-party merge app round trips remain open |
| Back and Forward | The initial filtered Changes list returned 141 pt too high. With row-relative scrolling, selected the staged side of a mixed path, restored the exact list offset and checked Review at 1,548 pt. Selected a different Review row before the patch arrived. Restored filter and Unicode summary selections across History, including after an external index edit and an added untracked file. Required a fresh Review. Verified the original one-commit history, changed index entry, untracked filename, staged and unstaged counts and representative working bytes with independent reads. The hunk check kept a Split addition 127 pt below the top, then verified a late diff did not steal Find focus. The graph check returned to a partially visible row above the offscreen selection |
| Native opening | Checked the default Cancel button and clicked the actual modal buttons on temporary folders. Canceled before and after setup review, created with a branch override and canceled trust. Inspected an unstaged file, reopened a nested path with both trust choices, confirmed a symlink, checked linked metadata and suppressed initialization during restoration. Verified saved decisions, branch, file bytes and empty index independently. Opened bare History and checked command availability. For offscreen alert images only, a neutral layer supplies the window background and is removed before presentation. Physical keyboard, Finder and VoiceOver testing remain separate |
| Native discard | SHA-256 fixture cancelled once, reviewed the unstaged diff, discarded and restored the mixed retry file, edited README externally after discard and saw Save Copy without Restore File, then recreated an executable with mode 0700. Four Applied records, two copies, exact staged listing and expected disk bytes verified |
| Protection cleanup | Reproduced loss of a same-length replacement and removal of a symbolic ref at an identical object. Both object formats now preserve mismatches. Tested hard links, symbolic links, widened permissions and an occupied rename destination. A child exited with the private copy moved and a pending SQLite DELETE. Verified export after two reopens and refusal of a later change. Native probe checked restricted actions for both states |
| Activity after interruption | A window with a stale snapshot could not confirm it after an external commit. A fresh read left the recorded result empty. Tested an interrupted entry past 505 applied records with linked worktree filtering. Native hook probe verified the separate snapshot and opened its HEAD by full ID |
| Recovery on reopen | Exited a child process while the journal showed Validating, Protecting, Running or Reconciling. Reopened the database, checked interruption and unchanged HEAD and index, preserved unrecorded file and ref, flagged missing ref and truncated copy. An active lease blocked reconciliation. These exits exercise journal boundaries and simulated protections, not every timing inside a Git mutation |
| Lost commit receipt | A child ran the real commit plan through a wrapper that held the successful Git response. Exited before Arbor received it. Reopened twice in SHA-1 and SHA-256. Verified one interrupted entry, exact approved tree and parent, index, remaining working edit, retained draft and no replay |
| Storage pressure | Set a temporary database’s maximum page count to force SQLite to return SQLITE_FULL on draft revision 8. Reopened with revision 7 intact. Simulated a full 256 MiB recovery quota in the ledger and verified rejection of a further copy before file creation, with the first copy readable |
| [Push stopped](../../crates/arbor-macos/src/sync/stopped.rs) | Advanced a SHA-256 branch at its bare endpoint while the tracked tip remained unchanged. Approved Push, reviewed the observed mismatch, separately approved Fetch, confirmed one incoming change, inspected the two-commit diff and canceled a second attempt. Verified one Applied Publish, one Failed Push and one Applied Fetch. The original Verify Remote observation remained attached to Publish. [Git tests](../../crates/arbor-git/tests/local.rs) checked stale and gone refs in both formats, an absent pre-push hook marker, comparison direction and rejection of an unavailable commit |
| Publish | Created a differently named branch on a local bare repository, verified the tracking branch and original local name. Refused invalid names and a branch created after preview. The [preview capture](publish.png) uses synthetic endpoint text with no request |
| Two-client cycle | Published to a local bare server, changed a peer, refused a stale push, fetched, checked ancestry and conflicting path forecast, merged, reopened with an unresolved file, verified side labels, resolved, continued, checked both parents and pushed to the peer |
| Partial staging | Seven changed lines across three hunks. All 127 nonempty subsets in each direction and both object formats matched an independent byte oracle. Applied 16 representative cases via Arbor and compared the Git index and disk |
| [Generated partial staging](../../crates/arbor-git/tests/generated_selection.rs) | 32 paths per object format, two directions and 64 masks per case. Of 8,192 attempts, 506 impossible joins after an unterminated line were refused. All 7,686 remaining selections matched the generator’s independent byte model. Git checked and applied 512 of those edits in 16 batches on copied indexes. Exported bytes, executable modes, the unrelated staged file, original index entries and working files matched expectations. The parser also rejected eight malformed marker and truncation cases |
| Remote editing | Independently set, renamed and restored endpoint settings with local bare repositories. Tested a read-only connection, refused stale changes and multiple push destinations. A separate fixture changed the push URL during server observation. Neither destination received refs |
| [Checkout at the requested location](../../docs/07-progress.md#checkout-at-the-requested-location) | Reproduced skipped conditional filters and an ignored file overwritten during checkout. Verified path-specific conversion and two hook calls, one per hook, with branch flag, exact zero and new IDs, final root and live index. A competing file, index and replacement repository survived. Changed HEAD, changed index and redirected worktree blocked trust. Checked an unborn source, literal tree entries and a gitlink. [Native checkout](setup-checkout.png) and [Stop after transfer](setup-checkout-stopped.png) exercised cancellation using a paused fixture command |
| [Clone destination reuse](../../docs/07-progress.md#clone-destination-reuse) | Real Git changed HEAD in a competing repository during the failing test. Cloned both object formats through local upload-pack. The fixed build preserved every compared file and the branch in the competing checkout. Checked the retained private repository, both trust guards, successful SHA-256 publication, cleared reminder and [temporary location in AppKit](setup-running.png) |
| [Optimized setup tests and repeat runs](setup-tests.txt) | Passed all 20 setup unit tests and five setup session tests in the Rust release profile on macOS. Repeated seven checks 20 times each in the ordinary test profile, including the real transfer collision, path-specific hooks, late file and index writes, and the simulated helper surviving its owner. These runs reuse workspace tests and add no new cases to the count |
| [Renamed destination](../../docs/07-progress.md#moved-setup-folders) | Reproduced a trust offer while a surviving helper was writing to the renamed folder. Verified refusal after the fix, continued writes to the original directory, preservation of the replacement, nested and alias protection, failed identity recording before launching Git and rollback on failed dismissal. The [macOS review](setup-moved.png) showed both paths and left both folders intact. Fixture selection bypassed the system folder picker |
| [Interrupted Create and Clone](../../docs/07-progress.md#interrupted-setup-and-transfer-progress) | Exited the owner during a simulated clone with a live child. Another process could see the reminder but could neither open the checkout nor clear the record. Verified a single launch, both retained files and the later untrusted Open. A failed intent insert stopped Create before the first write. The saved record excluded the URL and branch. Checked stale dismissal and arbitrary path bytes. Native checks covered Close, Next, dismissal, the running state, transfer progress, blocked window closure, Stop and reopening the database. No Finder gesture was simulated |
| Setup and checkout | Rendered the native SSH clone accessory with host, port, source, resolved folder and optional branch. The test used a synthetic review and did not drive the system location picker. Backend tests detected a changed parent, a URL rewrite after review, a competing file, a formerly empty folder, replaced folder and changed initial branch. Preserved the fetched commit after failed checkout filters and hooks |
| [Authenticated Git](../../tests/transport/README.md) | One additional standalone suite passed on macOS and offline arm64 Linux with loopback enabled. Used the production Git runner with a test wrapper, private configuration, a fresh SSH agent, generated keys and a private HTTPS server. Both protocols verified clone, no remote access during push planning, normal push, exact remote observation, fetch, fast-forward, denied fetch and the journal. Fixture secrets, helper text and remote URL were absent in the checked user messages and database files |
| Authentication failures | Refused an untrusted certificate before calling the helper, absence of a helper, denied credentials, changed SSH host key and denied agent key. Interrupted a second clone during a sleeping credential helper and verified the preserved destination. No personal account or keychain was used |
| HTTP destination | A failing test showed Git followed an initial redirect. Applied a per-command and URL-scoped policy. Verified zero requests to the alternate path for clone, remote observation, fetch and push even with a URL-specific redirect preference |
| Dropped HTTPS acknowledgement | Both platforms recorded one Git push process, two receive-pack POST requests inside that process and one accepted old-to-new ref change. Reopened the journal to find Uncertain and the exact old, proposed and destination values. The journal refused a repeat attempt. Remote verification saved the proposed tip as observed, retaining the Uncertain outcome with no additional push process or POST. See [transport log](transport-results.txt) |
| Clone and diagnostics | Simulated transfer at 48%, interrupted it and found the partial destination intact. Tested split progress records, bounded handling of oversized output, and redaction of credentials in SSH and HTTPS diagnostic samples |
| Diverged pull | Peer advanced two commits and the local branch advanced one. Verified both counts and the fetched tip. HEAD, index and working files stayed unchanged. Activity recorded Fetched. A normal push remained blocked |
| Special repositories | A Git 2.45.0 test exposed a silent fetch during a local diff. After restricting transports, the real blobless clone retained its missing objects with zero upload service contacts on all three Git builds. Explicit fetch reached the service. Used a real sparse checkout and excluded staged path, uninitialized submodule and SHA-256 LFS pointer with unavailable tooling. The missing-tool case uses isolated configuration |
| [Git LFS 3.8.1](git-compatibility.md#git-lfs) | Real clean filter, exact pointer and cache bytes, unstage, commit and offline switch passed on each Git build. Refused optional and failed filters without changing the index. No change to global Git configuration |
| Submodules | SHA-1 and SHA-256 fixtures verified moved nested HEAD, staged and removed gitlinks, embedded repository directory records, an untrusted filter, independent trust and revocation. Additional tests covered path redirects and a multi-stage gitlink conflict. The native inspector showed one modified file and one untracked file, withheld private data before trust and disabled opening for an inactive checkout |
| Interrupted tag publication | Both formats preserved the proposed annotated-tag object after a local branch change. Verified through a renamed remote, refused an address change and a stale check, and recorded an unadvertised ref without assuming deletion |
| Pending publication | An unresolved check remained visible beyond 500 Activity entries and blocked another update from a linked worktree to the same address and ref. A new observation saved after review satisfied the check |
| Case and composition | With two names for one file on this Mac, Git advertised an untracked spelling alongside the modified index path. The original preview of the decomposed name was empty. Verified true diff, protected actions, exact index and working bytes with both object formats. Linux kept both names distinct and allowed independent staging. Covered a second index spelling hidden from status, a case-only rename and independent edits |
| Same-size edit | The original CRLF fixture failed on the eighth isolated repetition with Git 2.45.0. A forced timestamp collision reproduced stale staged bytes on macOS. Preserving the original index timestamp passed the deterministic test with both object formats on all three Git builds and 100 repetitions of the original fixture on Git 2.45.0 |
| Lost acknowledgement | A post-receive hook in the test server paused after acceptance. Interrupted the client and reopened the repository. Verified the advertised destination object, a single receive and no implicit tracking change |
| Cancellation and signing | Interrupted a pre-commit hook, reconciled HEAD, released the writer lease. A failing signer preserved the index and configuration. A disposable Ed25519 key signed a real commit. Git verified its principal, tree and parent. Personal signing tools remain untested |
| New worktree | Both object formats created a new branch at the first commit with the old bytes while preserving the other checkout's newer edits and index. Missing objects, a tree, a blob, an annotated tag object and a 40-digit prefix of a SHA-256 ID left the destination absent and refs untouched. Native probe checked the menu model with a selected commit, pasted ID option, unused branch and exclusion of occupied branches. The system folder picker needs manual coverage |
| Checkout lifetime | Same-basename checkouts under separate parents. A second process kept the target open, blocked removal and exited abruptly. A same-process reader also blocked removal. The exclusive lock blocked opening. A later clean removal kept the branch |
| Live index during staging | In a separate source copy a launcher staged a unique version at the start of the last Git process. The previous writer replaced that version and reported success. [Guarded input](../../crates/arbor-git/src/runner/index_input.rs) checks the observed index with the first record still incomplete. Tests cover normal and unborn branches, whole-file and line selection, an early exit, a reader without a lock, external staging during resolution and a single hook in a split-index checkout. Repeated the competing stage, unborn removal, early exit and conflict race tests five times on macOS. All 20 additional invocations passed |
| Stack usage | Adding the guarded input initially overflowed debug stacks during AppKit branch review, local writes, Linux rebase and authenticated transfers. On this Mac the snapshot, query and write futures measured 12,160, 14,400 and 17,856 bytes. After boxing the nested process, snapshot and dispatch futures, the same debug check measured 248, 816 and 2,640 bytes. With the rebase destination check these measured 248, 816 and 2,680 bytes. These are sizes of Rust future values. They exclude allocations and the rest of each call stack |
| Local replacement refs | A local mapping from a staged blob to its original version reproduced the wrong backup and wrong discard bytes on the previous build. The [native mixed diff](stored-index.png) and [discard preview](discard-review.png) now use the stored blob. In both object formats the tests checked line approval, whole-file backups, discard, restore, the actual commit tree, conflict sides and local versus recorded comparisons. A packed replacement changed after approval invalidated the plan even with identical branch tips and index |
| Private worktree files | Reproduced deletion of a private draft in a clean checkout before adding the check. Both object formats retained private entries and a message that differs from the commit. A byte-identical index replacement or a new file during blob reads stopped the command before Git removal. [Native selection](worktree-private.png) shows an idle checkout and disabled Remove. A matching commit message allowed the clean control to finish |
| Removal fidelity | Git reported clean status for CRLF bytes normalized to LF and for nested metadata. Refused both in SHA-1 and SHA-256. Verified stale lock reasons and an offline checkout, refused late edits and additions in the metadata pass and preserved a symlink destination outside the removed tree. Split the Git object stream at every byte and rejected malformed and incomplete results |
| [Hidden working edits](stash-hidden-clean.png) | A successful save in the original fixture replaced an unlisted local edit. Both scopes now refuse a new save with assume-unchanged set. An older approval also failed. After the flag cleared, Git saved the previously hidden edit. Staged special flags survived refused unstage requests. Recreated names at a staged deletion or rename stopped Save even when ignored |
| [Recovery before conversion](stash-preview.png) | Tested a lossy clean filter and legacy CRLF conversion. With copies disabled, Save stopped and the original survived. With copies enabled the stash contained Git’s converted data and the reopened database supplied both original files. In a separate test five edits injected during the last stash-list read prevented Git from starting the save |
| Stash safety | Both object formats. Reviewed a mixed path once, changed bytes without changing status and refused the stale save. Excluded untracked paths, then saved them separately. Reopened after Drop, verified exact stash ID, staging and untracked data, preserved unrelated edits and older entries. Refused duplicate recovery, changed protection and symbolic stash refs |
| Stash probe | A disposable SHA-256 checkout dropped a stash through the write service. Verified the Activity action, switched to the reflog and back, confirmed restoration in the native alert, viewed the third parent and checked disabled Apply with local edits. Confirmed a second save from the path preview, switched selections while reviewing an application, cancelled a predicted conflict and restored the saved index on a clean application. Git independently verified both source objects, HEAD, the complete index, working versions and restored untracked file. Rechecked the stash review separately after adding the plaintext and expiry notice. Checked an external assume-unchanged edit at zero visible changes and after applying an unrelated stash. Verified the disabled toolbar button, palette reason, panel tooltip, original flag and local bytes. The probe bypasses initial message, scope and Drop dialogs |
| Stash apply review | Reproduced Git changing a tracked path before refusing an ignored destination. Both object formats now refused the review and stale application with the original contents and index intact. Tested staleness after moving HEAD, an assume-unchanged entry, conflict only in the saved index and independent choice of restoring the index with stash.index enabled. During the preview the live index bytes, refs and object count were unchanged. The temporary merged tree remained unavailable to Git in the original repository |
| Additional conflict cases | Reopened a conflicting stash application, refused sequencer Continue, resolved the file and retained the stash. Reopened an empty cherry-pick and explicitly skipped it with HEAD and index intact |
| Whole-file recovery | Forced an index lock after deleting a reviewed file in both object formats. A restarted service recovered the backup, reviewed absence and staged the deletion without a second backup. A replacement before approval invalidated the plan. During the index command, injected a competing file or unrelated staged edit and verified preservation, reviewed index bytes and an Uncertain journal entry. Tested both directions of executable changes and refusal to remove an extended attribute. An externally edited result retained its attribute when marked resolved |
| Process exit during resolution | For SHA-1 and SHA-256, terminated the Rust writer before the index command or after Git had staged the removal, before delivery of a receipt. Reopened and audited twice. The first audit warned, the second retained the original Interrupted entry. Verified exact HEAD and MERGE_HEAD, original recovery bytes, index listing including the unrelated file and no replay. Only the pre-write case required another user action |
| Native whole-file review | A SHA-256 merge paused on two missing working files. Cancelled one review, staged a deletion, restored an empty executable with disk mode 0700 and Git mode 100755. Verified exactly two journal entries without copies, no unmerged rows and unchanged incoming merge parent. Captured the native comparison and confirmation content |
| Native Settings | The [probe](../../crates/arbor-macos/src/settings/sheet/probe.rs) opened all four sections in a 900 × 600 window, selected 18 pt with a process-local override, checked the Git version and different global and repository values, and reopened via Git Settings. The Clear Recents dialog showed only the closed unpinned path. AppKit confirmed and the second library window dropped the removed selection. Reopening the database showed both protected locations still trusted, the cleared checkout still on disk, no trust for that checkout and the saved draft intact. Inspected Privacy with a Dark Aqua override. Personal app and Git preferences stayed unchanged. |
| Native debug probe | Real AppKit windows, 100,000 synthetic rows, selected rows 99,999 then 50,000. 11 cells allocated for 34 layouts. Checked mixed status, live diff, review, root history, split view, hunk button, draft, commit, duplicate window routing and close |
| Layout and comparison | Checked 8-point resizes, collapsible groups, switching below and above the split threshold, cursor restoration on the same addition, context preview with partial writes disabled and native tab membership. Selected an older commit after HEAD advanced, checked the inspector and both comparison IDs. Git tests pinned full author, committer, timestamp and UTF-8 message and checked whitespace-only edits |
| Git settings | SHA-1 and SHA-256 fixtures with local identity and global overrides. Parsed NUL-delimited scope, origin and effective value independently. Checked tabs, embedded line breaks and literal backslashes, unset values, global update with a repository override, a changed global value and duplicate entries. The writer rejected a stale change. |
| Privacy and library | Two database connections exercised open checkout leases, a changed pin and an identity replacement. Confirmed rollback of the earlier item and its stored branch in a rejected batch. Clearing a closed location preserved drafts and an unlisted repository. The dispatcher test observed a pin, a rejected stale clear, trust revocation and removal in another session. |
| [Whole-file staging](../../crates/arbor-git/src/writes/stage.rs) | Reproduced changes to hidden entries on Stage and Unstage and staging unreviewed bytes despite a reported error. Five new [integration tests](../../crates/arbor-git/tests/local.rs) ran on both hash formats with all three Git builds. Verified preservation of an index-only version, no unintended subtree restoration, a hidden assume-unchanged child, a distinct sibling, a replacement directory, persistent and transient file replacements, and one live hook invocation per action in a linked split index. Checks compare the complete listing on refusals. A write by another process during final publication can still require reconciliation |
| Delayed batch previews | AppKit narrowed a two-row selection before its preview arrived. In a second request, widening the filter left the original path visible but changed the list. Both responses were discarded without writing. Then two row buttons updated only their respective paths. A [directory replacement](directory-change.png) disabled the single-file and group actions, with the same explanation in the palette |
| File metadata and partial staging | The [native test](../../crates/arbor-macos/src/file_info.rs) selected eleven rows in one SHA-256 repository. Verified opposite executable transitions for the same path, staged and working binary sizes of 9 and 14 bytes, an edited symbolic link, a separate copied file, an empty untracked executable, attributes and CRLF. Only the stable executable text modification enabled partial editing. Checked cleared metadata during loading, tooltips, gutter and menu availability, then read unchanged staged and working content directly. |
| Copy and rename scope | Both object formats reproduced a copy with a separately edited source. Previously the preview also showed the source change. The corrected preview and write used only the destination, kept the source index entry intact and protected the old blob. The same test then verified both endpoints for an actual rename. The destination contained pathspec syntax and a newline. |
| Line preview safety | Reproduced an accepted partial preview for a modified symlink before adding mode checks. The revised test verifies refusal, successful whole-link staging and mode 120000. A fresh comparison now rejects a changed file even if its status codes have stayed the same. Checked text conversion and core.autocrlf refusal, successful line application to mode 100755 and HEAD size for a staged deletion with a replacement on disk. |
| Native diff copy | [Private pasteboard test](../../crates/arbor-macos/src/gutter/copy_probe.rs) invoked the standard copy action and the whole-line handler. Verified emoji selection, unchanged pasteboard on header-only selection, a folded replacement, split side isolation, preserved CRLF, tabs and missing final newline with marks on and off. Loading and unavailable messages removed the previous mapping. The system clipboard and other apps were outside the check |
| Scroll restoration | Before the fix the addition at line 1,505 moved from 127 to 267.5 points below the top in Split. After the fix the input client measured 127 points within one point in the right pane and again in Unified. Verified the same source line and matching split scroll offsets |
| Hunk controls | The [AppKit check](../../crates/arbor-macos/src/hunks/probe.rs) used a mixed SHA-256 file. A real button collapsed the first change. Split retained the fold and supported navigation and disclosure from the right pane. In Unified, a button staged the second change, then another unstaged a different replacement. The fixture checked the preview and supplied approval. Compared disk, HEAD and index independently. Detached senders and previews with a changed caret or filter were refused. A selection across three replacements with the middle one folded included only the four visible changes, both as a range and as gutter marks. Scrolling a second file to hunk 300 detached the first control and retained fewer than 20 nearby sets. Checked the last accessible label, fold and expansion, plus disabled actions in whitespace mode |
| Hunk hit testing | The native content view hit both first-header button centers at three window sizes, two code sizes and both appearances, plus two high-contrast configurations. This exercises AppKit routing. Physical pointing and VoiceOver remain separate |
| Row-level actions | The SHA-256 probe kept README selected while the native Stage button targeted the mixed retry path and Unstage targeted the test file. Verified their accessibility labels, rejected a mismatched filter and detached control, checked both canonical previews, supplied fixture approval and independently read the resulting Git index. The retry file alone was staged, including the log edit. Test edits remained on disk and HEAD was unchanged. The paused-rebase probe opened the resolver from the conflict row |
| Review navigation | Corrected the header after a failed native test. Verified first and second filenames, Next and Previous Hunk, and scrolling both ways across a synthetic 160-line document. Git fixture matched raw headers with spaces, tabs, newlines, quotes, backslashes and Unicode in both quotePath modes |
| Mixed-file probe | Filtered Changes to README only, entered Review and saw both staged files and all three excluded edits. The disposable hook refused the first submission. Confirmed retained draft, retried and typed a new draft before the receipt. Verified return to Changes, new draft retained, one additional commit matching the recorded SHA-256 tree, correct submitted subject, logging off in the commit and on in the checkout, README edit and untracked trace intact. No remote configured |
| External tools | Accepted a Unicode path. Rejected missing, nested, directory, hard-linked and symlinked paths. Resolved TextEdit without opening it. In a separate probe the [temporary receiver](../../crates/arbor-macos/src/receiver.rs) accepted a single working file through NSWorkspace in another process. Checked file identity and contents before saving, read back the refreshed diff and verified no staging. Third-party merge apps and user preference persistence remain open |
| Opening, cancellation and partial results | Checked that a foreground activity ends after cancellation, an incomplete read and the three-second timeout on retry. A fixture then sent two complete records followed by a truncated one. The native list retained two rows and refused a write. Retried, resized to 900 × 600 during a five-second wait and received full status. A separate stress run canceled a preview, reopened, selected the fourth tracked row and verified its path when the complete list arrived. Compared the streamed index digest to Git bytes. Parsed real status at every split point in both object formats, including a two-path rename |
| Keyboard | Moved from the table to the diff and back. Set marked text in the native summary editor and verified the guard against moving focus or submitting. Resumed pane navigation after unmarking. Controlled hunk and resolver navigation. Read the focused editor’s accessibility help for the same addition in unified and split views and confirmed the new line number. Domain cases cover metadata, multiple hunks, context, removal, Unicode, missing newline markers and overflow rejection. These calls exercise application commands, with physical input and assistive technology still open |
| Observation | Changed the tracked file on disk and inspected its refreshed diff. A lock disabled actions while retaining the previous rendering. Verified recovery after release. Staging outside Arbor invalidated Review and retained the draft. Changed the identity configuration and exercised activation. Wrapper tests changed HEAD and index after status. One change retried successfully and continuing turnover refused an inconsistent snapshot |
| Linked sessions | Ran real dispatcher requests across two linked checkouts. Read while a write was active, canceled a waiting command and refused an obsolete branch plan. Checked independent drafts, invalidation across windows, and dropping delayed detail after reset |
| Activity retention | A missing copy and an unrecorded file each blocked expiry. After repair, pruned finished records older than 90 days. Verified protection, publication, replay source and result, other repository, unfinished outcomes and recent records survived. New receipts did not reuse the highest expired ID after relaunch |
| Hook probe | Issued two Commit commands during one write. The test pre-commit hook ran once and added README.md. Verified the extra README line, omission of the two previously reviewed paths from the difference, Uncertain journal state, refreshed index and retained composer draft. Rejected stale Commit and Amend previews on both object formats even when paired with an updated snapshot |
| Marked lines | Shift-click at column zero previously selected 116 of the expected 143 UTF-16 units in both directions. After fixing inclusive endpoints, verified the exact range both ways and identical record IDs for Command-click and Space. In a disposable SHA-256 checkout, delivered Space and Escape to the native diff responder. Checked a context line, held key, empty selection, multi-line selection, Clear Marks and focused help text. Marked 1 and 3 of three insertions, moved to 2 and staged. Unstaged 3 and restaged it using only the mark. Checked all three complete previews before automatic acceptance, then read back the index and working file with independent byte comparisons. The probe skips modal interaction |
| [Cherry-pick and revert](../../crates/arbor-macos/src/change_review.rs) | In a SHA-256 checkout, changed selection during preview, cancelled once, confirmed a pick and the inverse, then used Back twice. The next pick paused on a conflict. Selected the incoming side and staged it, then confirmed the paths and prepared message separately. Git verified the selected branch, author sequence, tree after the first pick, restored tree after revert, three resolved paths and an unaffected test file. Closed an unchanged inverse, cancelled a conflicting and a clean merge, then approved a merge while an ignored file occupied the destination. Verified the [refusal](merge-blocked.png), moved the intact file aside, approved a new merge and verified both parents and the added file. Activity contained seven entries and five protected tips |
| [Automatic integrations](../../crates/arbor-git/src/writes/forecast.rs) | In SHA-1 and SHA-256 repositories, post-commit and post-merge hooks replaced results while keeping the parent list. All six outcomes were Uncertain with recovery refs. Verified private object and index isolation, combined edits to one path, changed forecast refusal, fast-forwardable two-parent merge, unchanged revert refusal and a hidden gitlink |
| Sequencer safety | Tested original and inverse root changes in SHA-1 and SHA-256, genuine roots next to shallow boundaries, merges, replacement objects, stale destination, patch and identity. Reopened conflicts for both directions and checked stage inputs, resulting parent and tree. A Git wrapper replaced the staged file inside Continue. The test now verifies that Git created the unexpected contents and Arbor reported Uncertain. An external multi-commit list refused Continue, Skip and Abort |
| [Ignored rebase destinations](rebase-blocked.png) | Before the fix the Git worker issued verified receipts on Continue, Skip and Abort after each replaced a local ignored file with a tracked version in SHA-1 and SHA-256. All six cases now refuse the write and preserve the staged or unresolved state. The [worker tests](../../crates/arbor-git/tests/local.rs) also exercise a rename between picks, an obstructing folder, a symlink parent, hidden flags, autostash, an external apply rebase and arrivals during backup. A [fresh interactive rebase](../../tests/replay.rs) stopped on a late arrival, then succeeded after the file was moved. Empty ignored parent directories no longer prevent retry. On macOS all seven replay tests and six selected rebase and late edit tests also passed in release mode. |
| [Branch input](branch-invalid.png) | The old Create panel accepted provisional Japanese text with a successful modal response. The new panel requires a confirmed candidate. Tested focused and resigned fields, required and optional branch values, [Unicode input](clone-branch.png), five invalid names, correction, accessibility help, marked URL entry and multiline message approval. The open fixture typed `feature/start` into the active field and validated both the status and symbolic HEAD after creation. Physical input and candidate panels remain unverified. |
| [Branch verification](../../crates/arbor-git/src/setup.rs) | Compared the immediate validator to Git for 13 full-ref cases. Six invalid setup requests left the destination absent. Verified Unicode names in the unborn repository and after local clones, including a blank selection that used the remote default. Repeated with SHA-1 and SHA-256 clone sources. All seven setup tests passed separately in release mode on the Mac. |
| [Configured identity](open-unborn.png) | The Mac supplied a host-derived identity during initial setup. Removing the configured address at commit launch also allowed Git to write a new commit using an inferred address. Both failures reproduced before the fix. Tests now check the missing-name and missing-email cases, configured author and committer values across scopes, the late removal, and unchanged HEAD and index on refusal. The native probe checks an absent identity and disabled Commit |
| [Repository setup](../../crates/arbor-git/src/setup/publication_tests.rs) | Four regressions reproduced a competing checkout receiving template files, a replacement directory receiving metadata, an unexpected first commit passing checks and valid reftable storage failing the initial branch check. Seven tests now cover these scenarios, moves before launch, late working files, interruption, index checks and template preservation. The independent [open fixture](../../src/main.rs) ran three times with `ARBOR_OPEN_REFTABLE=1` on Apple Git. Each run verified the selected branch, empty index, original notes and stored trust |
| Initial branch investigation | One native open run observed an unexpected unborn branch after setting `feature/start`. Added assertions on the approved field and the observed HEAD. Five consecutive open runs passed, then the open check passed again in the native suite. The cause remains unknown. The separate marked input failure below was reproducible. Recheck with physical typing and input methods before release. |
| Resolver probe | Paused two-region rebase. Verified isolated undo and redo, navigation, mixed choices, disabled saving, draft retention across an external edit, private export, reopening, exact stage and a paused rebase. Continue first identified the ignored file at build/retry.json. Closing the warning retained the local bytes. After the fixture moved the obstruction and requested Continue again, the rebase finished with both the local and tracked versions intact |
| Abort and Skip | A real merge with a rename on both branches left three ambiguous index stages. Both SHA-1 and SHA-256 fixtures declined single-file resolution. A launcher held the index lock during Git’s abort, then released it before reconciliation. The previous implementation mislabeled the failure as a verified pause. The fix reported Uncertain for both the rejected command and an apparent success that did nothing. Verified both saved files, unmerged entries, HEAD, incoming tip and one invocation per request. Reopened and aborted explicitly with Git. A rejected skip also preserved the paused cherry-pick and literal conflict-marker example in the source. A symlink conflict refused whole-file resolution and abort without copying the destination |
| Additional Git tests | SHA-256 binary, empty, deletion, add/add, custom driver output, original backups and stale writes. Simulated a lock between saving and staging, reopened and completed staging. Competing edits preserved in the exchange test |
| Rebase and inventory probe | Verified multiline Unicode CRLF paste and grouped Undo, blocked first fixup, restored valid order, checked preview, current worktree counts, untrusted sibling isolation and tracked plus untracked stash previews. Ran a four-step plan, compared the two original patches against their folded result, inspected an omitted step and reopened Results from Activity |
| Replay verification | Confirmed order, messages, authors, parents, paths and original reference. Reopened between two conflicts. Verified two consecutive squashes followed by fixup, recovery branch without checkout, explicit skip in both object formats, abort, and rejection of stale messages, a changed todo, a new tag and a moved branch. A hook inserting an extra commit left an Uncertain record. Recorded checksums excluded replacement text |
| History | Compared all 248 commits and ordered parents against Git for an octopus merge across a page boundary. Refused absent and ambiguous merge bases. A failing test showed that skipping a rename lost the second page. Reading from the pinned tip before slicing retrieved all 245 file revisions. Attributed all 601 lines at an earlier snapshot in both object formats. The native probe jumped from line 233 to its parent and commit and returned to that line. Verified filtered row 230, reveal, Back and Forward across pages. Opened a tree with 412 names, reached page three, tested the empty result, filtered to client.rs with uppercase text and opened the right history |
| Shallow history and search | The native SHA-256 probe inspected a true root and a depth boundary, deepened the checkout, confirmed a parent patch without changing the selection, corrected an invalid date, found a phrase by email, retained a selection beyond row 200, removed its last ref and verified the inspector cleared. Selected a parent by ID and cycled through three parents, compared two rows and deselected. Jumped to parent 44 by number, checked its patch base, scrolled to the far edge, checked native column alignment and wrapped to parent one. HEAD and the index stayed unchanged. Both object formats passed a literal path with hidden parent, ambiguous prefix, annotated tag, private ref exclusion, Latin-1 and UTF-8 search. A batch over 8 MiB resumed at the first unread commit. Corrupt and truncated frames failed closed |
| [Command search](../../crates/arbor-macos/src/palette.rs) | AppKit field editor events moved up and down, rejected Return on empty and unavailable results, dismissed on Escape and opened Help on Return. Compared the Review tooltip and shortcut with the search result. With no key window the test calls the same owning window validator directly. Exact “Commit” ranked ahead of staging. Changing the underlying selection rejected the file action before a query. Restored the selected two UTF-16 units of an emoji in the summary |
| Resolve row targeting | Two conflicted files. Started on run.sh and clicked the obsolete.md row action. Checked that the new selection matched the request, switching away invalidated it and the reviewed result used the correct file. Both the text editor and whole-file chooser check the live selection |
| Section navigation | Scrolled between groups, sent Up Arrow underneath a pinned title, invalidated stale controls on filter change and checked both actions at minimum width. Opened full Review, checked the selected path and scrolled the two panes independently |
| [Amend](amend-draft.png) and [Merge](merge-draft.png) | Native sheets, simulated SQLite failures, autosave, canceled [amendment](amend-review.png), reopening a checkout, alternate incoming commit, deletion and two successful writes on a SHA-256 fixture. Verified original author, amended tree, exact Unicode message, both merge parents and independent ordinary draft. Separate worker tests checked that a failed receipt or cleanup kept the draft with one reflog rewrite. |
| [Draft recovery](draft-unsaved.png) | SQLite rejected a save on return to Library. Kept a Unicode message, retried, blocked closure during commit, canceled a pending close with an edit and switched branches twice in another process. Canceled [commit of an earlier draft](draft-moved.png) after an outside branch update. Verified both commits, the staged file, stored base and both drafts after deferred window closure. |
| Activity and lifecycle | Viewed eligible Undo, backup expiry and separate reflog. Opened and closed one linked worktree 20 times. All 20 window weak references were empty at the final sample. Closed the final library window. Verified disabled Commit and available File commands. Created a library window through the menu, delivered a Command-T event to AppKit, checked tab membership, closed both and invoked the Dock reopen delegate with and without an existing visible window. The physical Dock interaction remains unverified. The checkout protection build’s debug run peaked at 331,216 KiB during 17.67 seconds of capture. V14 measures steady memory in a release build. See [earlier debug peaks](memory.md#earlier-debug-captures) and [release measurements](memory.md#draft-base-and-privacy-checks). |
| Concurrency | Confirmed the worker signaled after delivery, a sibling inbox stayed empty and invalidation rejected an already delivered answer. AppKit now coalesces wakeups through the main queue. An earlier cancellation test exposed an intermittent lock handoff. Explicit release now has a regression test with a duplicate descriptor. Two 10-thread runs of the earlier 33-test integration suite passed. The expanded suite passed in the current workspace run. After an intermittent Linux executable-busy error in a test stand-in, a fixed launcher passed 15 consecutive 12-thread runs of the 31 adapter tests |
| App package | Apple silicon Mach-O with minimum macOS 14.0, SDK 27.3. Runtime flag, ad hoc signature, plist lint, 54 dependency entries and linked AppKit. The generator checks the normalized registry manifest for the objc2 repository and declared license before using the bundled project notice for crates including dispatch2. No WebKit, Chromium or Electron dependency found in the executable’s dynamic library list |
| [Dependency evidence](dependencies.tsv) | Matched all 54 normal Cargo tree entries on this Mac to their Cargo.lock SHA-256 values using the local registry archives. Compared 3,916 archived files with the expanded registry source. Checked the complete package list and the sorted top-level LICENSE, NOTICE, COPYING and UNLICENSE texts against the packaged file. Fifteen crates use the [shared objc2 notice](../../packaging/objc2-notices.txt). Notices SHA-256 `3ab354e04e86ed5fda97e756443b3946288798b6c391a051086c59a2b6ef3cdc`. This comparison excludes build-only packages and does not assess license obligations or independently authenticate upstream publishers |
| Capture privacy | An earlier Create screenshot contained a host-derived identity. Six others showed account-specific temporary directory paths. Repeated the native fixtures with `TMPDIR=/private/tmp` after the identity fix. Checked the [new composer](open-unborn.png) and [Git Settings](settings-git.png) visually. Local Apple Vision text recognition found no matches for the original account tokens, home path prefix, private per-user temporary path prefix or local hostname suffix across 211 PNGs. Rechecked both Activity images after the two-process run. Text recognition can miss text, so review the actual images before external distribution |
| Build-path privacy | The initial release binary included local Rust source paths. The packaging task now remaps the home, source, Cargo and toolchain paths. Scanned all five files in the final signed bundle for the local home, checkout, user directory and private temporary directory prefixes. No matches |
| Archive round trip | Ran `cargo xtask archive` to rebuild, archive with ditto, unpack to a new directory, verify the signature again and compare all five files byte for byte. A fixture rejects extra resources and links. Development archive SHA-256 `f141ce68fc46d63cb3b0628995199a2301137d7e17b26eede2ec713080a5fb41` |
| Packaged smoke check | Ran [archive --smoke](../../xtask/src/smoke.rs) on the development ZIP. The extracted app started twice with write permissions removed, in one disposable home. Both SQLite quick checks returned ok. The second launch preserved the seeded draft and both launches left the library empty. Verified the signature after termination |
| Fresh support directory | Ran the final packaged binary with a temporary HOME and CFFIXED_USER_HOME. Process alive after three seconds. Read-only checks found schema 6 and zero bookmarks. Sampled RSS 94,336 KiB. Stopped only this test instance |
| Upgrade interruption | Exited the migration process before commit. Reopened the version 3 source, raced two opens and verified one completed migration, an intact draft, the untouched partial backup and two valid private copies |
| Packaged upgrade | Created schema 5 using the previous app from archive `94106f6bc847af002af3381e0101832a93ab2cee39c601088c989be1cc29fcfb`. Seeded a draft, pin, discard operation, copy, restore check and legacy push. Launched the extracted schema 6 app twice with write permissions removed from the bundle and a private HOME. Verified `before-6.sqlite`, data, SQLite sequence, retained restore check, legacy push without inferred endpoint and both signatures |
| Rollback | Ran the previous binary against a disposable schema 6 directory. Its logical dump and version remained unchanged. Restored the entire offline version 5 support directory and relaunched the previous executable. Checked the original schema and contents. No read-only volume or visual check of the error dialog |

The [appearance probe](../../crates/arbor-macos/src/appearance_probe.rs) first received a 1,050 pt content height when requesting 1,080 pt. The fixture now holds its requested minimum through asynchronous layout and checks the actual bounds. Two successive runs passed. The PNG headers of the 12 mixed-file, two wide and two contrast samples matched their expected dimensions at 2×. No system display preferences changed.

These are separate tests. The native probes use the debug build. The packaged launch check exercises startup, with no simulated user gestures. Distribution signing, quarantine, other macOS versions and clean-machine operation have separate gates.

## Study rehearsal

Both variants of the five [moderated tasks](../../docs/09-usability.md) opened in isolated AppKit processes on this Mac. The [release example](../../examples/study/main.rs) enables [native assertions](../../crates/arbor-macos/src/study.rs) only during rehearsal. These captures show synthetic data, with the pre-amend and primary checkout screens captured before the moderator or participant acts.

| Task | Variant A | Variant B | Native check |
|---|---|---|---|
| Stage one replacement | [Retry](study-a-1.png) | [Timeout](study-b-1.png) | Mark the first deletion and addition in the gutter. Ask for Stage 2 Lines. The proposed index retains the disabled log or trace on line two. |
| Inspect a merge | [Retry](study-a-2.png) | [Timeout](study-b-2.png) | The summary was restored, the checkout was clean and a differently named tracking branch was present. |
| Resume a rebase | [Logging](study-a-3.png) | [Tracing](study-b-3.png) | The detected operation allowed Abort and Resolve. Resolve opened the editor. |
| Recover an earlier tip | [Cap](study-a-4.png) | [Maximum](study-b-4.png) | One unpublished commit, staged limit change and enabled Amend command. |
| Protect a peer update | [Primary A](study-a-5.png) | [Primary B](study-b-5.png) | Open Worktrees and verify the linked checkout among two entries. |

The [state tests](../../examples/study/tests.rs) run separately through the worker and Git. They verify the golden commit after independent staging, the second-parent patch and draft, rebase completion and abort, recovery without publishing, and rejection of a stale push. A lost untracked edit, changed draft, transient remote rescue branch and modified sibling index all failed verification as intended. The CLI comparison test recovered the pre-amend tip without using an Arbor profile. The moderator must still observe which side, checkout and destination people chose and what they expected to happen. No user scores are included.

## Large repositories

### Nested conversion rules

The [release reader](../../tests/performance.rs) passed the medium and stress cases with the nested rule checks enabled. Other validation jobs were running. [Reader output](reader-rules.txt) includes Git’s temporary directory warning. The values are median / p95 in milliseconds from 30 medium and five stress samples. The first history traversal has a single observation on each repository.

| Measurement | Medium | Stress |
|---|---:|---:|
| Git CLI status | 70.9 / 103.1 | 334.5 / 436.5 |
| Arbor snapshot | 120.3 / 167.4 | 469.5 / 575.1 |
| First 200 commits | 163.7 | 741.1 |
| Repeat 200 commits | 11.4 / 15.0 | 15.7 / 18.7 |
| 100 KiB diff | 10.3 / 13.7 | 16.4 / 22.4 |

The reader compared the full index digest with Git. Stress checks included a tracked preview and the separate 20,000 untracked entries. The fixture has only a few distinct directories containing changed files. It does not establish performance with a different parent directory for every change.

### Concurrent snapshot reads

The [reader test](../../tests/performance.rs) ran against disposable repositories before and after overlapping index, conversion and identity checks. The second pair used the same two release executables in reverse order. Each row includes 30 medium and five stress samples. The table reports median / p95 in milliseconds. The stress p95 is the maximum of five observations. [Raw output](reader-concurrent.txt)

| Run | Medium Git status | Medium Arbor snapshot | Stress Git status | Stress Arbor snapshot |
|---|---:|---:|---:|---:|
| 1 · Serial | 163.9 / 199.4 | 227.1 / 252.7 | 205.6 / 212.3 | 358.1 / 473.8 |
| 2 · Concurrent | 160.8 / 195.8 | 205.3 / 261.8 | 380.1 / 440.2 | 556.2 / 558.5 |
| 3 · Concurrent | 110.5 / 121.4 | 176.4 / 233.9 | 191.3 / 251.1 | 347.2 / 405.2 |
| 4 · Serial | 26.9 / 30.1 | 110.3 / 117.6 | 297.7 / 306.9 | 473.8 / 490.7 |

All eight fixtures passed the index, file inventory, search and history assertions. On the first medium pair, with similar CLI medians, the Arbor median fell from 227.1 to 205.3 ms and p95 rose from 252.7 to 261.8 ms. On the repeat, the CLI itself dropped from 110.5 to 26.9 ms between builds. Stress results also changed direction. Other system activity and filesystem caching were uncontrolled. A consistent speedup remains unproven. These 128 GiB development Mac measurements exclude window presentation.

The [concurrency regression](../../crates/arbor-git/src/observation.rs) holds the index reader until Git returns the old attribute values. It then changes the root or repository-specific attribute file. Refresh must throw away the first result, include the new conversion rule and match an independent read. The three background process limit and final reference check still apply. The [later conversion checks](../../docs/07-progress.md#nested-conversion-rules) also cover nested rule files on affected paths.

### Index flags and conversion attributes

The [release reader](../../tests/performance.rs) passed on both [generated repositories](../../crates/arbor-fixtures/src/scale.rs) after adding assume-unchanged detection and checking a sixth attribute. [Run output](reader-stash.txt) includes a Git temporary-directory warning. The two runs were sequential with other Arbor suites finished. The reader checked the complete raw index digest, the 100 tracked paths and the stress case’s 20,000 additional untracked files. It also checked an oversized patch, a second page of search results and identical history on repeated reads.

| Milliseconds | Medium, 50,000 commits | Stress, 250,000 commits |
|---|---:|---:|
| First 200 commits, single sample | 116.1 | 612.0 |
| Git status, median / p95 | 84.5 / 89.7 | 291.6 / 293.2 |
| Arbor snapshot, median / p95 | 138.5 / 145.7 | 437.7 / 448.1 |
| Repeated history, median / p95 | 8.5 / 10.1 | 9.5 / 10.8 |
| 100 KiB patch, median / p95 | 7.7 / 8.6 | 10.6 / 11.6 |

Medium includes 30 repeated samples and stress includes five, so the stress p95 is the slowest observation. These results cover the Git reader on a 128 GiB Mac. They exclude window presentation and user input. The first stress page still took over half a second. The 16 GB hardware and display checks remain open.

### History page reuse

[Native runs and command timings](appkit-order.txt) · [Memory observations](memory.md#history-page-reuse) · [Integration tests](../../crates/arbor-git/tests/history_order.rs)

The [release window](../../crates/arbor-macos/src/measure.rs) switched from Changes to History after each external edit. Each round required a full 200 rows and ten scroll updates, then reopened the repository. The first page had no saved order. Repeats used the same tips and process. These times include AppKit display submission. They exclude fixture creation and do not measure compositor presentation. Values are in milliseconds. The before run recorded one combined History series.

| Observation | Medium, 30 visits | Stress, 20 visits |
|---|---:|---:|
| First History visit, one observation | 156.68 | 703.64 |
| Repeat visits, median / p95 | 69.10 / 72.84 | 69.77 / 70.86 |
| All visits, median / p95 | 69.17 / 74.06 | 69.83 / 70.86 |
| All visits before reuse, median / p95 | — | 700.99 / 710.24 |
| Warm full status, p95 | 184.79 | 483.06 |
| Warm 100 KiB patch, p95 | 26.96 | 27.99 |
| External save to updated diff, p95 | 336.48 | 597.76 |
| Find during load, p95 | 18.33 | 17.22 |
| Scroll callback, p95 | 3.47 | 4.18 |
| Longest measured tick | 56.66 | 55.56 |

The [release reader](../../tests/performance.rs) independently verified identical metadata across visits and compared raw Git output byte for byte. Each direct Git history comparison used five samples. Repeated adapter timings below use 30 on medium and five on stress. At five samples p95 equals the maximum. First adapter reads occurred after the Git profiling run with no page order in Arbor.

| Operation in milliseconds | Medium median / p95 | Stress median / p95 |
|---|---:|---:|
| Git order and parents | 118.4 / 122.8 | 699.0 / 738.2 |
| Git order, parents and metadata | 122.0 / 122.5 | 703.5 / 710.8 |
| Git metadata and parents given ordered IDs | 10.8 / 11.2 | 10.9 / 18.1 |
| Arbor first page, single sample | 121.9 | 667.6 |
| Arbor repeat page | 10.0 / 11.0 | 10.3 / 13.1 |
| Git status | 127.3 / 170.0 | 374.7 / 376.4 |
| Arbor snapshot | 186.3 / 227.0 | 538.0 / 564.5 |
| Arbor 100 KiB diff | 9.0 / 9.9 | 12.2 / 14.3 |

The first stress visit still took over half a second. Scope, shallow or object changes, new pages and filters can require full traversal. The [cache](../../crates/arbor-git/src/history/order.rs) uses no on-disk data of its own. Its inputs and replay order are bounded, and a canceled replay stops without starting another walk. Tests verify that a replacement arriving while the first response is held back forces a fresh walk. These are observations from the development host. The 16 GB reference machine and physical frame timing remain open.

### Earlier message editor build

Both [release reader fixtures](../../tests/performance.rs) passed twice. The first pair of runs overlapped other verification work. The repeat ran by itself after packaging and all other tests finished. The medium fixture used 30 samples and stress used five. Values are median / p95 in milliseconds, with the five-sample p95 equal to the maximum. These measurements cover the command and adapter work, excluding AppKit drawing. The Git fixture reported falling back to /tmp for temporary files.

| Operation | Medium alone | Stress alone | Medium with other tests | Stress with other tests |
|---|---:|---:|---:|---:|
| Git CLI status | 157.8 / 161.6 | 205.3 / 206.9 | 95.1 / 112.8 | 257.4 / 343.0 |
| Arbor snapshot | 214.8 / 219.8 | 353.1 / 360.0 | 208.7 / 232.8 | 412.0 / 498.3 |
| History 200 | 120.2 / 132.2 | 659.5 / 659.7 | 310.0 / 575.4 | 705.7 / 716.0 |
| 100 KiB diff | 10.0 / 10.6 | 13.3 / 13.5 | 16.9 / 20.4 | 14.6 / 15.0 |

With competing jobs removed, history on the medium fixture fell within 500 ms. On the 250,000-commit stress fixture, the reader alone still took 659.7 ms at p95. This is slower than the 500 ms target for the medium fixture. V14 tracks the larger stress workload separately. End-to-end results on the reference machine remain an open gate.

### Folder discovery build

After the folder discovery changes, the release reader passed on both [synthetic repositories](../../crates/arbor-fixtures/src/scale.rs). The two runs were sequential with no other Arbor tests running. They verified tracked previews where applicable, index contents, deep search, the oversized patch limit and 200-row history pages. Git reported falling back to /tmp for temporary files in the sandbox. Times are median / p95 in milliseconds. The stress p95 is the maximum of five samples. These timings exclude fixture generation and AppKit rendering.

| Reader operation | Medium · 30 samples | Stress · 5 samples |
|---|---:|---:|
| Git CLI status | 148.3 / 162.3 | 281.1 / 290.4 |
| Arbor snapshot | 205.5 / 215.6 | 426.4 / 433.9 |
| First 200 commits | 116.3 / 123.5 | 650.6 / 660.9 |
| 100 KiB diff | 9.8 / 10.4 | 13.0 / 13.8 |

The medium snapshot median increased by 105.9 ms from the earlier run while the CLI status median increased by 103.1 ms. These separate measurements cannot isolate the cause. The [reference hardware and frame targets](../../docs/06-verification.md#v14--proposed-performance-budgets) still require a dedicated run.

### Earlier diff copy run

With the diff copy changes, the [release reader suite](../../tests/performance.rs) passed on the medium and stress fixtures, including deep filtered search, oversized patch handling and comparison of the streamed index digest with the complete Git listing. Median / p95 in milliseconds. The two reader runs were sequential. The end of the native memory test overlapped the first. Git reported using /tmp for temporary files under the sandbox.

| Reader operation | Medium · 30 samples | Stress · 5 samples |
|---|---:|---:|
| Git CLI status | 45.2 / 46.6 | 240.3 / 244.5 |
| Arbor snapshot | 99.6 / 102.3 | 386.2 / 389.6 |
| First 200 commits | 115.4 / 121.2 | 638.5 / 648.5 |
| 100 KiB diff | 9.5 / 10.2 | 13.1 / 13.2 |

### Earlier history run

[Reader and window runs](appkit-history.txt) with Git abbreviations and the new parent menu. Sequential release tests with no other Arbor suite running. Values are median / p95 in milliseconds. Each stress p95 is the maximum of just five samples.

| Reader operation | Medium · 30 samples | Stress · 5 samples |
|---|---:|---:|
| Git CLI status | 115.5 / 122.4 | 188.5 / 191.7 |
| Arbor snapshot | 167.3 / 171.9 | 330.2 / 335.8 |
| First 200 commits | 110.5 / 114.3 | 601.1 / 608.4 |
| 100 KiB diff | 8.6 / 9.4 | 12.6 / 12.8 |

### Earlier filename run

After adding file identity checks for similar path spellings, the release reader suite passed on both fixtures. The numbers below are median / p95 in milliseconds. Runs overlapped other verification processes. These are local adapter timings. They do not measure the reference hardware or compositor.

| Operation | Medium · 30 samples | Stress · 5 samples |
|---|---:|---:|
| Git CLI porcelain status | 50.8 / 75.0 | 309.4 / 311.9 |
| Arbor snapshot | 130.7 / 266.8 | 423.4 / 444.7 |
| First 200 commits | 158.3 / 219.4 | 669.0 / 708.6 |
| 100 KiB diff | 13.6 / 45.5 | 13.2 / 14.3 |

### Earlier reader comparisons

[Scale fixture](../../tests/performance.rs) generates Git history locally by fast-import. The two runs with the metadata row, before the copy path correction, each found a matching commit about 2,500 commits back on the second search page using author, quoted text and path together. The 2 MiB patch hit the preview limit. Setup time is excluded. Git emitted a sandbox warning about the temporary directory and fell back to /tmp. Results are warm adapter measurements in milliseconds. Cells show median / p95 using the test harness’s upper middle sample and nearest-rank percentile.

| Operation | Medium · 30 samples | Stress · 5 samples | Earlier medium | Earlier stress |
|---|---:|---:|---:|---:|
| Git CLI porcelain status | 91.6 / 117.2 | 306.0 / 311.0 | 146.5 / 162.3 | 183.9 / 201.9 |
| Arbor snapshot | 146.2 / 155.3 | 445.1 / 445.7 | 198.7 / 232.7 | 311.2 / 316.0 |
| First 200 commits | 120.3 / 124.1 | 599.3 / 615.0 | 115.0 / 123.0 | 630.3 / 703.9 |
| 100 KiB diff | 9.0 / 10.6 | 12.4 / 12.5 | 9.0 / 9.7 | 13.1 / 17.9 |

The snapshot median exceeded the CLI median by 54.6 ms on medium and 139.1 ms on stress. Before adding the attribute checks and metadata row, the median gaps were 52.0 ms and 129.4 ms. The current graph uses rev-list with ordered parents and formatted metadata. The earlier graph used a formatted log. Free text search now requests bounded message batches separately. The history timing measures an unfiltered page. Machine load and cache state were uncontrolled. These observations alone cannot establish the cause.

Medium has 10,000 tracked paths, 50,000 commits, 200 refs and 100 changed paths. Stress has 100,000 tracked paths, 250,000 commits, 2,000 refs, 100 tracked changes and 20,000 untracked paths. The synthetic history contains periodic merge parents. These adapter measurements exclude recovery audit, layout and drawing. Five stress samples give a maximum as p95. The machine was also used for development. Variability between runs is significant.

### AppKit window measurements

#### Nested conversion build

[Release AppKit run](appkit-rules.txt) on the medium fixture, 30 cycles with `--drain`. First displayed status took 481.15 ms. The table reports milliseconds. The earlier adapter check ran with other verification work in progress. This window run followed those jobs.

| Measurement | Samples | Median | p95 | Maximum |
|---|---:|---:|---:|---:|
| Warm status | 30 | 236.42 | 281.95 | 286.32 |
| 100 KiB patch | 30 | 25.84 | 29.54 | 31.01 |
| History including first visit | 30 | 68.61 | 71.91 | 156.07 |
| External save to refreshed diff | 30 | 386.63 | 409.19 | 428.61 |
| Find while loading | 30 | 16.42 | 17.82 | 20.08 |
| Programmatic scroll | 300 | 2.37 | 3.14 | 8.36 |
| Full callback | 1570 | 0.04 | 15.29 | 62.32 |

After returning to the library and waiting 15 seconds, none of the 122 sampled editor views or backing stores remained. All sampled tables and snapshots cleared. The earlier intermittent empty store did not recur in this run. The 128 GiB Mac reached the proposed thresholds for status, patch, History, external save and programmatic Find. Reference hardware, physical input and compositor frame times remain unverified.

#### Concurrent reader build

[Two release runs](appkit-concurrent.txt) each opened the medium fixture for 30 warm cycles. The first printed its final measurements before a shell wrapper attempted to assign the read-only zsh variable `status`. Its exit code is unavailable. The repeat used a corrected wrapper with `--drain` and exited successfully. Times below are median / p95 / maximum in milliseconds. Each run included 300 programmatic scroll calls. Initial status took 377.03 and 415.12 ms respectively, one sample per run.

| Measurement | First run | Repeat |
|---|---:|---:|
| Warm status | 180.19 / 212.55 / 214.47 | 159.00 / 175.02 / 189.17 |
| 100 KiB patch | 25.64 / 26.76 / 27.38 | 26.09 / 28.37 / 31.66 |
| History including first visit | 68.54 / 71.48 / 153.88 | 70.32 / 72.83 / 174.52 |
| External save to updated diff | 321.89 / 353.57 / 357.82 | 309.82 / 320.64 / 323.46 |
| Find while loading | 16.47 / 17.10 / 19.22 | 16.66 / 17.53 / 20.45 |
| Programmatic scroll call | 2.45 / 3.48 / 6.93 | 2.36 / 3.34 / 8.30 |
| Full callback | 0.11 / 38.48 / 61.20 | 0.04 / 18.68 / 68.21 |

The repeat reached the proposed medium targets for status, patch, history, external save and programmatic Find on the development Mac. Neither run measures physical input or frame delivery. The 16 GB reference run is outstanding.

At the end of the first run, two sampled editors remained with empty backing stores. The repeat returned to the library and waited 15 seconds. All 122 sampled editor views, all sampled tables and all snapshots were released. One empty description storage object remained with one layout manager. This is consistent with the [earlier intermittent retention](memory.md#diagnostics-build). No draft text was present in the retained store.

#### Earlier measurements

The [retired editor run](memory.md#repeat-after-clearing) followed the draft cleanup with 100 warm cycles before the signing guard was added. Every observed retired store had zero characters at all 104 checks. One empty History store remained after idle. [The release example](appkit-retired.txt) processed 749 AppKit wakeups. App-only RSS after 20 cycles was 152,480 KiB, with direct children tracked [separately](appkit-retired-rss.csv). Times below are milliseconds for work inside Arbor. Scroll calls do not measure display presentation.

| Measurement | Median | p95 | Maximum |
|---|---:|---:|---:|
| Warm status | 269.92 | 285.25 | 325.05 |
| Warm 100 KiB patch | 25.95 | 27.42 | 27.96 |
| Warm History | 70.78 | 76.36 | 77.56 |
| External save to refreshed diff | 422.38 | 435.77 | 483.12 |
| Find while loading | 16.89 | 17.99 | 20.11 |
| Scroll call | 2.23 | 3.15 | 8.44 |
| Full callback | 0.05 | 13.08 | 64.16 |

The [diagnostics build](memory.md#diagnostics-build) ran 30 cycles with populated drafts on the medium fixture. The app used 148.9 MiB after 20 view changes. The maximum sampled app RSS was 153,776 KiB, with direct child RSS measured separately. All editor views were released. Two empty backing stores survived for at least 15 seconds. The [run log](appkit-diagnostics.txt) recorded 202 AppKit wakeups. Times below are in milliseconds on this Mac.

| Measurement | Median | p95 | Maximum |
|---|---:|---:|---:|
| Warm status | 247.08 | 290.55 | 300.27 |
| Warm 100 KiB patch | 26.07 | 29.06 | 32.28 |
| Warm History | 69.83 | 73.22 | 73.41 |
| External save to refreshed diff | 390.24 | 405.06 | 409.86 |
| Scroll call | 2.22 | 2.93 | 8.33 |
| Full callback | 0.04 | 12.43 | 61.71 |

The [composer run](memory.md#adaptive-commit-description) used a release build before diagnostic export, 100 cycles with populated drafts, and 15 seconds idle. All 402 sampled editor views and stores were released. The highest cycle-boundary RSS was 160,096 KiB. Warm status p95 was 294.01 ms, patch p95 was 32.98 ms and warm History p95 was 74.44 ms. Scroll calls reached 3.39 ms p95. The slowest recorded full callback took 62.72 ms. These timings measure work inside Arbor on the development host. Display presentation and the 16 GiB reference machine remain unmeasured.

See [History page reuse](#history-page-reuse) for the latest medium and stress measurements.

[Navigation and focus run](appkit-navigation.txt) · [Memory and view lifetime](memory.md#navigation-and-focus). After the navigation changes the release example ran on the medium fixture for 100 warm cycles and 15 seconds idle in the library. Peak app RSS at cycle boundaries was 151.6 MiB. All times are in milliseconds.

| Window operation | Samples | Median | p95 | Maximum |
|---|---:|---:|---:|---:|
| Full status | 100 | 159.80 | 167.60 | 191.62 |
| 100 KiB patch | 100 | 25.25 | 26.53 | 27.24 |
| External save through refreshed diff | 100 | 315.49 | 329.45 | 344.55 |
| First 200 history rows | 100 | 155.30 | 161.86 | 181.02 |
| Find | 100 | 16.62 | 17.61 | 19.87 |
| Scroll and redraw | 1,000 | 2.63 | 3.89 | 4.97 |
| Window callback | 4,024 | 0.06 | 22.04 | 56.06 |

A [repeat in a separate process](memory.md#independent-repeat) peaked at 152.6 MiB at cycle boundaries. No sampled editor view, snapshot or table survived the final 15-second idle interval in either run. Two of 402 text stores remained in the first run and one in the second, including a commit description store on both runs. Their retaining paths and longer-term behavior remain unverified.

AppKit display work was submitted synchronously. Measuring physical input latency and compositor presentation on the 16 GB reference machine remains outstanding.

#### Earlier diff selection and copy run

[Diff selection and copy run](appkit-diff-copy.txt) · [Release memory samples](memory.md#diff-selection-and-copy). The medium fixture completed 100 warm cycles and 15 seconds idle in the library. Other local tests ran concurrently for part of this measurement. All 402 observed retired editors and backing stores were released. Cycle-boundary RSS peaked at 149.0 MiB. The table shows elapsed milliseconds.

| Window operation | Samples | Median | p95 | Maximum |
|---|---:|---:|---:|---:|
| Full status | 100 | 271.59 | 333.05 | 560.24 |
| 100 KiB patch | 100 | 24.49 | 29.48 | 38.67 |
| External save through refreshed diff | 100 | 426.32 | 489.32 | 526.67 |
| First 200 history rows | 100 | 154.08 | 168.30 | 297.03 |
| Find | 100 | 16.16 | 17.73 | 21.63 |
| Scroll and redraw | 1,000 | 2.22 | 3.57 | 4.87 |
| Window callback | 4,714 | 0.05 | 18.65 | 61.33 |

These observations meet the proposed medium thresholds for warm status, patch, History and external edit on the development host. The callback timings include work submitted to AppKit. Physical input latency, compositor frame times and the 16 GB reference configuration still require separate measurements.

#### Earlier parent picker run

[History and parent picker build](appkit-history.txt). Warm window operations in milliseconds, median / p95. History measures the first page of the full graph. The [44-parent picker](history-wide-scrolled.png) has a separate functional check.

| Window operation | Medium · 30 cycles | Stress · 5 cycles |
|---|---:|---:|
| Full status | 161.77 / 166.42 | 479.45 / 481.98 |
| 100 KiB patch | 24.52 / 25.54 | 25.47 / 25.92 |
| External save through refreshed diff | 325.89 / 336.71 | 626.78 / 634.98 |
| First 200 history rows | 137.54 / 147.86 | 624.28 / 637.66 |
| Find | 13.65 / 15.13 | 14.00 / 15.06 |
| Scroll and redraw | 2.31 / 5.09 | 2.32 / 4.26 |
| Window callback | 0.07 / 36.13 | 0.05 / 7.91 |

The longest callback took 53.97 ms on medium and 50.37 ms on stress. At the final open checkout each run retained one observed snapshot and zero sampled retired tables, editors and backing stores. Stress history exceeded 500 ms in the reader alone. The 500 ms acceptance target applies to the medium fixture on reference hardware. These local redraw measurements exclude compositor presentation.

#### Earlier pinned groups run

[Release run with pinned file groups](appkit-sections-medium.txt) · 30 warm cycles on the medium fixture with no concurrent test suites, heap inspection or leak scan. Median and p95 in milliseconds on the development host.

| Operation | Median | p95 |
|---|---:|---:|
| Full status | 195.91 | 245.00 |
| 100 KiB patch | 24.33 | 25.44 |
| External save through refreshed diff | 363.53 | 410.99 |
| First 200 history rows | 137.70 | 146.21 |
| Find | 13.60 | 15.31 |
| Scroll and redraw | 2.31 | 8.58 |
| Window callback | 0.06 | 36.24 |

The longest of 1,110 callbacks took 73.16 ms. One snapshot and no sampled retired tables, editor views or text stores remained at the final open checkout. The [separate inspection run](memory.md#pinned-file-groups) had a 112.43 ms callback with concurrent work. These measurements leave compositor frame timing and the proposed 16 GB reference Mac outstanding.

#### Earlier hunk controls run

[Release-mode run before the metadata row](appkit-current.txt) with tagged AppKit wakeups, per-row file and hunk controls, scoped navigation activity and TextKit 1. Five independent medium launches reached displayed status in 341.06 / 373.20 ms (median / p95). Timing starts after fixture setup, before service initialization. Process loading and cache eviction are excluded. All values below are in milliseconds, median / p95. The stress run has only five cycles, so its p95 here is the slowest observation.

| Measurement | Medium · 100 warm cycles | Stress · 5 warm cycles |
|---|---:|---:|
| Warm tracked preview | — | 187.21 / 188.08 |
| Warm full status | 306.15 / 323.83 | 352.98 / 390.15 |
| 100 KiB patch | 23.64 / 25.18 | 25.99 / 26.74 |
| External save through refreshed diff | 448.06 / 467.10 | 533.90 / 558.88 |
| First 200 history rows | 143.37 / 150.31 | 634.29 / 643.38 |
| Find through focus in the search field | 14.49 / 15.21 | 14.18 / 15.44 |
| Scroll and redraw | 7.71 / 11.04 | 2.19 / 4.63 |
| Window callback | 1.59 / 38.88 | 0.05 / 8.75 |

The medium run met proposed p95 targets for warm status, patch, Find, History and external saves. The slowest of 3,253 medium callbacks took 77.08 ms. The longest stress callback took 51.32 ms. The [previous run](appkit-row-actions.txt) had one 102.95 ms callback. Warm status, patch and save p95 increased from 219.74, 21.57 and 422.15 ms. The runs used the same fixture sizes on a machine with uncontrolled load. They do not isolate the cost of hunk controls. These callbacks include forced layout and test actions. The scroll samples do not measure compositor frame duration.

The [pinned group check](memory.md#pinned-file-groups) tracked the new file scroll view through 20 cycles. The [event lifetime investigation](memory.md#appkit-event-lifetime) tracks the change from direct dispatch to AppKit application events and from floating to in-list section headings. That medium run counted 676 event deliveries with work waiting. After 100 cycles and 15 seconds in the library, no retired tables, snapshots, text views or text stores from the probe remained live. Heap growth from cycles 20 to 100 averaged 11.5 KiB per cycle. Longer-term allocations, physical input and reference hardware remain open.

#### Main queue delivery

The earlier [timer run](appkit-polling.txt) and [direct dispatch run](appkit-dispatch.txt) used the same revision reader, fixture generator, scoped activity and 30 warm medium cycles. Previously each completed result waited for a 33 ms timer, which the OS can delay. The direct dispatch version coalesced notifications on the main queue after successful delivery to a bounded inbox. The current version posts a tagged application event on that queue so AppKit can complete an event-loop turn without waiting for a click. The timer remains available for progress, file watchers and deferred work.

| Medium p95 in ms | Timer polling | Worker notification |
|---|---:|---:|
| Full status | 603.79 | 190.43 |
| 100 KiB patch | 120.00 | 21.38 |
| External save to refreshed diff | 792.00 | 346.72 |
| First 200 history rows | 184.77 | 143.61 |
| Find | 19.09 | 15.49 |
| Scroll and redraw | 10.28 | 5.38 |

These two runs were sequential with uncontrolled system load. Timing differences can reflect cache and activity state as well as the new delivery path. The five-cycle stress sample had a slower tracked preview at p95 (252.68 ms, previously 218.06 ms) and a slightly slower full status (427.75 ms, previously 424.82 ms).

In the direct dispatch run, live heap rose from 17,975 KiB after one warm cycle to 22,943 KiB after 30, compared with 18,161 → 22,639 KiB during the polling run. The final weak-reference check found zero retired tables, one snapshot, zero retired editor views and 33 live stores from 120 editor observations. An earlier [100-cycle memory test](memory.md#editor-lifetime) also found continued growth. This host has 128 GiB. V14 still needs sustained use, reference hardware, physical input and frame traces.

### Earlier native runs

These timings predate the additional open-checkout lock and stash changes.

The [release example](../../examples/measure_macos.rs) exercises a native window, a private database, disposable checkout, production session and real Git. The [measurement driver](../../crates/arbor-macos/src/measure.rs) forces layout and pending display work after the expected data arrives. It uses the probe’s automatic trust decision, avoids user preferences and does not ship in the bundle. Warm samples reopen from Library in the same window. Each selects the first changed path, rewrites it on a separate thread, waits for the matching 100 KiB diff, enters History, focuses search while loading, and scrolls the resulting 200 rows ten times.

All times in milliseconds, median / p95. [Medium repeat](appkit-medium.txt) · [Stress](appkit-stress.txt) · [Initial medium run](appkit-medium-initial.txt)

| Observation | Medium, 30 cycles | Stress, 20 cycles |
|---|---:|---:|
| Read-only tracked preview | Skipped for smaller index | 359.34 / 732.23 |
| Reopen through displayed full status | 155.88 / 159.36 | 555.47 / 1,115.16 |
| Selection through displayed patch | 33.58 / 35.44 | 32.40 / 102.13 |
| External save request through updated selected diff | 331.56 / 519.29 | 759.00 / 1,136.18 |
| History command through first 200 rows | 166.07 / 258.92 | 695.65 / 974.87 |
| Find command through focused search editor | 15.14 / 44.34 | 15.72 / 65.03 |
| Programmatic scroll and redraw, 300 / 200 calls | 2.13 / 8.80 | 2.40 / 11.08 |
| Window timer callback including test actions | 1.59 / 36.37 | 0.04 / 24.89 |

Five fresh processes on separate medium fixtures measured **390.57 / 393.45 ms** from starting the app services through displayed status. Timing starts after fixture creation, before Git runner, database and AppKit setup. It excludes executable loading and filesystem cache eviction. The first stress open displayed the tracked preview at 480.75 ms and the full status at 722.03 ms. The larger fixture showed the preview on all 20 reopens. The stress sample preceded the final File menu and Dock reopening changes. The benchmark stays in a single window.

**V14 stays open.** Initial medium p95 times were 872.53 ms for status, 230.09 ms for patch and 65.75 ms for Find. Each exceeded the proposed target. The repeat fell inside these three targets, with individual outliers. The longest callback was 184.91 ms on the repeat and 194.37 ms on stress, exceeding the 100 ms main-thread target. The 33 ms timer influences response times. Focus and scroll measurements start when Arbor handles the command and exclude input queue delays. No compositor or reference-machine result is claimed. [Budgets and reference hardware](../../docs/06-verification.md#v14--proposed-performance-budgets)

| Memory observation, KiB | Medium | Stress |
|---|---:|---:|
| App RSS after cycles 5 / 10 / 20 | 135,568 / 137,120 / 141,088 | 142,992 / 144,832 / 171,040 |
| Sampled peak app RSS | 150,048 | 178,112 |
| Peak combined RSS of direct children | 45,376 | 199,936 |
| Most direct children observed at once | 3 | 3 |

A separate process sampled RSS approximately every 100 ms from app setup. Short-lived children can fall between samples. The medium window reached 142,784 KiB at cycle 30. On stress the live Darwin heap rose from 23,654 to 30,427 KiB between cycles 1 and 20. The retired tables were released. One current snapshot remained live. The [allocation comparison](memory.md) documents the separate before and after runs that motivated streaming the Git index. The later memory growth needs longer observation.

### Callback investigation

A separate instrumented comparison used two consecutive 30-cycle medium runs. [Default activity](appkit-passive.txt) · [User-initiated activity](appkit-active.txt). The example samples the calling thread’s CPU clock and labels slow operations. The second run holds an NSProcessInfo activity token for the duration of the test while permitting system sleep. It uses the same repository generator, operation sequence and sampling code. The current app uses [Apple’s activity API](https://developer.apple.com/documentation/foundation/processinfo/beginactivity%28options%3Areason%3A%29) for a direct open, retry or navigation. It releases the activity on completion, cancellation, window teardown or the first serviced timer tick at three seconds. Watcher refreshes and automatic restoration do not start this activity. The whole-run override is only in the measurement example. The measurement runs preceded the selected-line accessibility help change. The benchmark does not focus the diff editor.

| Measured time in ms | Default | User-initiated |
|---|---:|---:|
| Longest window callback | 184.87 | 53.12 |
| Highest main-thread CPU time per callback | 182.66 | 51.78 |
| Full status p95 | 824.60 | 196.21 |
| Patch p95 | 104.52 | 34.75 |
| Focus search p95 | 63.56 | 16.47 |
| External save to selected diff p95 | 825.61 | 501.28 |
| First 200 rows p95 | 308.42 | 167.30 |

The slow callbacks combined processing the new status with forced AppKit layout and display, or switching to History and immediately focusing its search field. These include test actions that normally occur on separate input events. Thread CPU time tracked wall time closely. The difference between the two runs suggests activity state may matter. Run order and machine load were uncontrolled. Recheck with physical input and frame traces on a reference system. The faster run does not clear the gate.

## Native content captures

The images come from AppKit content views in a disposable sample repository. Window-server decorations are outside these captures. The design references are in [the product brief](../../docs/02-product-and-ux.md).

| View | Capture |
|---|---|
| Setup recovery | [Reminders](setup-library.png) · [Interrupted](setup-interrupted.png) · [Moved folder](setup-moved.png) · [Still running](setup-running.png) · [HTTPS confirmation](setup-clone.png) · [Transfer](setup-progress.png) · [Stopped](setup-stopped.png) · [Checkout](setup-checkout.png) · [Stopped after transfer](setup-checkout-stopped.png) |
| Project setup | [Ordinary folder](open-folder.png) · [Review initialization](open-create.png) · [Name correction](branch-invalid.png) · [Clone branch](clone-branch.png) · [First trust](open-trust.png) · [Initial changes](open-unborn.png) |
| Trust and history | [Nested selection](open-nested.png) · [Saved trust through an alias](open-resolved.png) · [Linked worktree](open-linked.png) · [Bare trust](open-bare-trust.png) · [Bare history](open-bare.png) |
| Library | [Open, create, clone and drop](library.png) · [Last branch and time](library-recents.png) · [Clone preview](clone-preview.png) |
| Submodules | [Changed pointer and nested edits](submodules.png) · [Separate trust](submodule-trust.png) · [Inactive checkout](submodule-missing.png) |
| Opening | [Cancelable scan](opening.png) · [Tracked changes](tracked-preview.png) · [Incomplete result](incomplete.png) |
| File metadata | [Mode transition](mode-change.png) · [Staged binary](mode-binary.png) · [Copy destination](mode-copy.png) · [Directory replacement](directory-change.png) · [Ambiguous names](path-alias.png) |
| Settings | [General](settings-general.png) · [Git and scope](settings-git.png) · [Tools](settings-tools.png) · [Privacy](settings-privacy.png) · [After clearing recents in Dark](settings-privacy-dark.png) |
| Hunk actions | [Unified](hunk-actions.png) · [Collapsed](hunk-folded.png) · [Split](hunk-split.png) · [Scrolled split](split-anchor.png) · [Return to unified](unified-anchor.png) |
| Back and Forward | [Filtered Changes](back-changes.png) · [Restored Review](forward-review.png) · [Stale Review](back-stale-review.png) · [After an insertion](back-insert.png) |
| File groups | [Before pinning](sections-before.png) · [Unstaged](sections-unstaged.png) · [Staged](sections-staged.png) · [Filtered at 260 pt](sections-filtered.png) · [Review](sections-review.png) |
| File actions | [Before](row-actions.png) · [After staging retry and unstaging the test](row-updated.png) · [Inspecting an interrupted batch](index-interrupted.png) |
| Changes and staging | [Unified](changes.png) · [Marked lines](marked-lines.png) · [Line description](line-description.png) · [Split](split.png) |
| Review | [Included and excluded](review.png) · [Draft ready to commit](commit.png) · [Unexpected change from a hook](commit-mismatch.png) |
| External changes | [Stale view](stale-lock.png) · [External staging](external-index.png) · [Index recovery](index-missing.png) · [Intent to add](intent-to-add.png) · [External inclusion](intent-staged.png) · [Uncertain commit](commit-index-missing.png) |
| Changes to History | [Direct commit](commit-success.png) · [Verified commit](committed-history.png) · [Branch advanced](branch-history.png) · [Missing branch](missing-branch.png) |
| Mixed-file test | [README filter](filtered-changes.png) · [Retry after rejection](review-retry.png) · [Remaining edits and next draft](next-draft.png) |
| History refresh | [Shallow boundary](shallow.png) · [After deepening](deepened.png) · [Missing commit](missing-commit.png) · [Three parents](merge-parent.png) · [Message search](message-search.png) |
| Wide merge | [Parent 44](history-wide.png) · [Scrolled to metadata](history-wide-scrolled.png) |
| History | [Root commit](history.png) · [After commit, dark](history-dark.png) · [Filtered selection](filtered-history.png) · [File picker](history-paths.png) · [File history](file-history.png) · [Attribution](blame.png) |
| Local references | [Checked out elsewhere](branch-occupied.png) · [Merged branch](branch-delete.png) · [Annotated tag](tag-annotation.png) |
| Before sending | [Remote moved](push-moved.png) · [Behind](push-behind.png) · [Local to tracking](push-compare.png) |
| Push verification | [Activity](publication-activity.png) · [Address review](verify-publication.png) · [Moved tip](remote-moved.png) · [Compare](remote-comparison.png) |
| Publish and Push | [Sample SSH destination](publish.png) · [Local publication](publish-destination.png) · [Up to date](push-up-to-date.png) · [Review displaced commits](replace-review.png) |
| Commands | [Palette](palette.png) · [Unavailable command](palette-disabled.png) · [Arbor Help](help.png) · [Keyboard shortcuts](shortcuts.png) |
| Discard and recovery | [Unstaged edits](discard-review.png) · [Deleted executable](discard-deleted.png) · [Restore comparison](discard-restore.png) · [After another edit](discard-stale.png) |
| Recovery notices | [Damaged file](recovery-damaged.png) · [Interrupted removal](recovery-interrupted.png) · [Unrecorded ref](recovery-unrecorded.png) · [Preserve commit](recovery-branch.png) · [Backup stopped](backup-stopped.png) |
| Whole-file resolution | [Base and named sides](whole-versions.png) · [Keep deletion](whole-deletion.png) · [Restore empty executable](whole-restore.png) |
| Conflict editor | [Inputs and result](resolve.png) · [Commands](resolve-palette.png) · [Empty region](resolve-empty.png) · [Compact dark](resolve-compact-dark.png) · [Complete file](resolve-review.png) · [Staged with rebase paused](resolve-staged.png) · [Blocked path](rebase-blocked.png) |
| Merge | [Predicted conflict](merge-conflicts.png) · [Clean forecast](merge-forecast.png) |
| Single commit | [Cherry-pick](cherry-pick.png) · [Revert](revert.png) · [Already reverted](revert-unchanged.png) · [Second pick](pick-conflicting.png) · [Conflict](pick-resolution.png) · [Continue](pick-continue.png) |
| Rebase | [Ordered plan](rebase.png) · [Invalid row](rebase-invalid.png) · [Fixup preview](rebase-compact.png) · [Result](rebase-results.png) · [Folded original](rebase-original.png) · [Recorded steps](rebase-activity.png) |
| Activity | [Running in a sibling](activity-running.png) · [After refresh](activity-finished.png) · [Local operation](activity.png) · [Backup expiry](activity-copy.png) · [Uncertain outcome](activity-uncertain.png) · [Reflog](reflog.png) |
| Linked checkouts | [Worktrees](worktrees.png) · [Locked checkout](worktree-locked.png) · [Private files](worktree-private.png) · [Tracked stash](stashes.png) · [Untracked stash](stash-untracked.png) |
| Hidden edits | [Zero visible paths](stash-hidden-clean.png) · [Mixed changes](stash-hidden-changes.png) · [New Stash disabled](stash-hidden.png) |
| Apply a stash | [Predicted conflict](stash-conflicts.png) · [Working files and saved index](stash-apply.png) |
| Stash recovery and save | [Activity](stash-recovery.png) · [Restored entry](stash-restored.png) · [Save preview](stash-preview.png) |
| 900 × 600 | [Light](compact.png) · [Dark](compact-dark.png) |
| 1,920 × 1,080 | [Light](wide.png) · [Dark](wide-dark.png) |

### Changes at standard and larger code sizes

The first compact dark capture with line marking showed the keyboard hint obscuring the alternate-side action. The footer now shows only the action on mixed paths. The single-side fixture checks the opposite state. The native probe kept the same mixed path selected and verified its added line, other-side button, commit summary accessibility label and commit button position. At 900 × 600 it checked that the empty description was folded and could be opened. The probe changed only its window appearance and thread-local code size. The high-contrast samples use AppKit’s named high-contrast appearances. System-wide display preferences, assistive speech, marked input and participant testing still need manual verification.

| Window | 14 pt light | 14 pt dark | 18 pt light | 18 pt dark |
|---|---|---|---|---|
| 900 × 600 | [Light · 14](changes-900-14-light.png) | [Dark · 14](changes-900-14-dark.png) | [Light · 18](changes-900-18-light.png) | [Dark · 18](changes-900-18-dark.png) |
| 1,360 × 800 | [Light · 14](changes-1360-14-light.png) | [Dark · 14](changes-1360-14-dark.png) | [Light · 18](changes-1360-18-light.png) | [Dark · 18](changes-1360-18-dark.png) |
| 1,920 × 1,080 | [Light · 14](changes-1920-14-light.png) | [Dark · 14](changes-1920-14-dark.png) | [Light · 18](changes-1920-18-light.png) | [Dark · 18](changes-1920-18-dark.png) |

High contrast at 1,360 × 800 with 18 pt code · [Light](contrast-light.png) · [Dark](contrast-dark.png)

![Staged review with excluded edits](review.png)

![History after the sample commit](history-dark.png)
