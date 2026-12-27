# 05 · Implementation plan for coding agents

[Guide](README.md) · [UX](02-product-and-ux.md) · [Architecture](03-architecture.md) · [Git operations](04-git-contracts.md) · [Test catalog](06-verification.md)

## How to take a task

Pick one row whose dependencies and earlier release gates have passed. Start with **A00**. Read the matching screen, Git contracts and fixtures before coding. The table is the task list. The architecture document owns interfaces, the Git document owns data effects, and the UX document owns presentation and copy. The walkthrough illustrates sample states. When they conflict, preserve user data first, report the discrepancy and reconcile the spec with the test.

- Keep each change focused and shippable behind its gate. A row with UI includes the command handler, disabled states, keyboard route, error paths, real adapter wiring and a deterministic test. A backend row includes a test adapter or demo usable by the next task. Avoid placeholder success and hardcoded sample paths, IDs, users or counts.
- Confirm the working tree first. Preserve unrelated edits. Never use the developer's checkout as a fixture, run network tests against a personal remote or modify global Git settings. Use isolated temporary repositories and allowlisted local test transports.
- The owner of a shared interface publishes a minimal tested contract before dependents change adapters. Changes to workspace manifests, lockfile, command registry or migrations need a single integration owner at a time. Split independent work only after those boundaries exist. Gate dependencies are implicit in addition to named task IDs.
- Keep a short completion record per task with changed paths, supported scenarios, validation commands and outputs, manual evidence, unverified cases, deviations and newly available dependents. Update the record on integration. An unresolved safety or data corruption defect blocks the gate.
- Suggested size is one reviewable change per row. Split complex items by parser, use case, UI and validation when needed. Keep the parent incomplete until all specified behavior is integrated. No estimates assume staffing or a release date.

### Valid execution order

Read each line from left to right. A plus sign groups tasks whose input contracts are available at the same point. Independent tasks can also be executed one at a time. Task numbers identify rows. Dependencies determine execution order, including A27 before A25.

| Gate | Dependency order |
|---|---|
| G0 | A00 → A01 + A02 + A03 → A04 |
| G1 | A05 → A06 → A07 + A09 → A08 + A10 + A12 → A11 + A13 |
| G2 | A14 → A15 → A16 + A17 → A18 + A20 → A19 → A21 → A22 |
| G3 | A23 + A26 + A27 → A24 + A25 → A28 + A29 → A30 |
| G4 | A31 + A32 + A33 + A34 + A36 + A38 → A35 → A37 → A39 → A40 |

### Agent assignment template

```text
Implement Arbor task <ID> from docs/05-agent-plan.md.
Confirm its prerequisites and current toolchain. Read the matching contracts.
First reproduce the specified fixture and add a failing test or native test plan.
Implement only this behavior and its required error, keyboard and recovery paths.
Use the shared ports. Keep unsafe platform code isolated. No production repository writes during tests.
Verify against Git and the acceptance criteria in docs/06-verification.md.
Return changed files, test evidence, screenshots for UI, remaining risks and dependent task IDs.
```

## G0 · Feasibility

| ID | Needs | Owner and output | Acceptance evidence |
|---|---|---|---|
| A00 | — | Root · inventory starter files, preserve package name and edition, resolve latest stable, pin toolchain, add workspace, locked dependencies, formatting and CI | V01. Clean checkout builds on Mac. Domain can be tested on Linux without AppKit symbols |
| A01 | A00 | macOS · create app lifecycle, toolbar, resizable native split, 100k-row reusable table, selectable syntax-colored sample text, editable IME field and accessible commands | V01 V13 V14. VoiceOver reads rows. Copy across a viewport, switch focus and close with work pending. Record frame and memory measurements |
| A02 | A00 | Git + fixtures · isolated repo factory, controlled Git environment, capability probes, byte-preserving runner, bounded channels, cancellation and fake child | V02 V03 V12. Reap a child with both pipes full. Preserve arbitrary legal filenames. Report missing Git clearly |
| A03 | A00 | Domain + app · typed IDs, snapshot, intents, reducer and operation states, fake ports, injected clock/IDs and command descriptors | V03 V12. Out-of-order result and wrong checkout rejected. Identical menu and palette predicates |
| A04 | A01 A02 A03 | Root · integrate native event loop with background tasks, read a disposable Git status, record stack decision and known platform limits | V01 V12 V13. No main-thread Git or database wait. Close and reopen while receiving results without leaks or stale UI |

**Exit** — Demonstrate native selection, keyboard and VoiceOver, process cancellation and a portable test harness. If the custom diff cannot meet the accessibility tests, prototype a standard native text view with an aligned gutter before committing to custom rendering. A toolkit change requires updating ADR 2 and repeating G0.

## G1 · Read a real repository

| ID | Needs | Owner and output | Acceptance evidence |
|---|---|---|---|
| A05 | A04 | Store · SQLite schema, private permissions, migration and corruption handling, bookmarks, trust, settings, drafts and operation records | V02 V11. Upgrade a prior schema, simulate failed migration and avoid overwriting newer data |
| A06 | A05 | Git + macOS · S01 Open and trust, resolved metadata identity, bare/unborn/detached discovery, locate/forget, window lifetime | V02 V03. Zero repository commands before trust. Correct identity for linked worktrees. Missing bookmarks recover |
| A07 | A06 | Git · GIT-02 status, refs, upstream counts, active operation classifier and read-only capability flags | V03 V04 V09. Compare parsed fields against raw Git. Incomplete or conflicting records disable writes |
| A08 | A07 | App · shared scheduler, watchers, epoch checks, main-thread notifications, refresh policy, manual refresh and cache budgets | V05 V12 V14. Burst changes coalesce. Terminal writes update visible state. Late results cannot replace a new selection |
| A09 | A06 | macOS · repository shell, sidebar, toolbar, navigation stack, palette, native menus, persisted layout, reduced-width state and settings basics | V01 V13. Keyboard opens all implemented destinations. History navigation never invokes a Git write |
| A10 | A07 | Git + domain · GIT-03 patch and blob parsing, canonical records, stats and fallback classifications | V04 V05 V15. Preserve no-final-newline, binary and non-UTF-8 evidence. Stop at limits without reporting a partial file as complete |
| A11 | A08 A09 A10 | macOS · S02 groups, filter, unique count, mixed-path banner, virtual unified diff, gutter, copy and pending/error states | V04 V05 V13. Match Changes reference. Distinguish staged and unstaged edits to one path and preserve selection across refresh |
| A12 | A07 | Domain + Git · GIT-05 revision stream, bounded object reader, deterministic lane placement, ref labels and pagination | V06 V14. Verify every parent edge and page boundary against the Git oracle |
| A13 | A08 A09 A10 A12 | macOS · S04 native graph, scope, parent selector, basic literal message/ID search, details and file patch | V06 V13. Reveal selected tip without checkout. Keyboard reaches second parent. New refs preserve selected OID |

**Exit** — Open a trusted checkout with a terminal making edits. Demonstrate graph → file → Changes → back, correct mixed status, stale result suppression and read-only handling of unknown states. Check refs, index entries and working file content unchanged by inspection.

## G2 · Local alpha

| ID | Needs | Owner and output | Acceptance evidence |
|---|---|---|---|
| A14 | A05 A08 A11 A13 | App + store · GIT-10 queue, preview approval, revalidation, interprocess coordination, durable journal, protected refs and file copies, retention and expiry | V05 V11 V12. Reject stale plans. Crash at each phase, reconcile without replay. No write when required backup fails |
| A15 | A14 | macOS · S08 operation list, redacted detail, recovery branch, reflog browsing and Save Copy | V11 V13. Recover an old branch tip while leaving HEAD, index and worktree unchanged |
| A16 | A14 A15 | Git + macOS · S01 Create, GIT-05 branch create/switch, availability checks, detached and unborn flows | V02 V03 V10. No implicit staging. Reject occupied or dirty switches without force. No checkout on a sidebar click |
| A17 | A11 A14 A15 | Git + app · stage/unstage whole files and explicit batches, renames, filter scope, unique index backup, unborn path removal | V03 V04 V05. Compare full stage listing before/after. Never include a hidden or unrelated file |
| A18 | A17 | Domain + Git · typed hunk and line selection, index reconstruction, preflight, apply and verify, stale and unsupported paths | V04 V05. Property-test partial subsets in both directions and prove disk stays byte-identical |
| A19 | A18 | macOS · interactive gutter, hunk commands, preview, split diff alignment, syntax styling, whitespace, wrapping and focus restoration | V04 V13 V14. Mouse and keyboard select identical raw lines. No partial action on transformed display |
| A20 | A14 A16 A17 | App + Git · GIT-04 identity resolution, draft store, normal and initial commit, configured signing, hook execution, actual tree check | V03 V05 V07. Commit only the index. Failing hook leaves draft. Report altered tree and ambiguous outcome |
| A21 | A19 A20 | macOS · S02 composer and S03 combined staged review, exclusions, confirmation invalidation and success feedback | V04 V05 V07 V13. All staged entries included regardless of filter. A disk-only edit keeps valid review. Stale index blocks commit |
| A22 | A15 A20 A21 | App + macOS · eligibility for latest ordinary local undo, guarded ref movement, recovery fallback and limitations copy | V07 V11. Prior tip restored with working and index bytes unchanged. No direct undo on moved, published or root history |

**Exit** — Complete the mixed-file acceptance story in [V04](06-verification.md#v04--mixed-index-golden-scenario) from the GUI with real Git. Show a failed commit and safe recovery. A developer can use Arbor alongside the terminal on a local branch.

## G3 · Daily beta

| ID | Needs | Owner and output | Acceptance evidence |
|---|---|---|---|
| A23 | A22 | Git + macOS · S01 Clone, trusted endpoint resolution, credentials, SSH agent, progress, cancellation and setup diagnostics | V02 V08 V12. Clone a disposable remote. Handle authentication rejection and partial destination without deleting it |
| A24 | A23 | Git + macOS · S05 fetch, tracking state, publish, normal push preview, actual push URL checks and uncertain remote verification | V08 V12. Show exact target and commits. Reject diverged and multi-target push. Recover from timeout after acceptance |
| A25 | A14 A17 A22 A27 | App + macOS · GIT-09 stash list, inspect, save tracked or include untracked, apply and protected drop. Detect conflicts before enabling apply UI | V09 V10 V11. Correct stash selected despite concurrent insert. Keep source on conflict. Use the A27 resolver |
| A26 | A14 A16 A22 | Git + macOS · S09 list/open/create/lock/remove, cross-window invalidation, per-checkout drafts and occupancy | V10 V12. Show sibling changes without index leakage. Block removal with ignored files, locks or nested repos |
| A27 | A10 A14 A19 A22 | Domain + macOS · S07 stages, three-way proposal, explicit decisions, external edit checks, backups, save and stage, nontext handoff | V09 V11 V13. Preserve independent edits. Failure between save and stage is reported and recoverable |
| A28 | A24 A27 | Git + macOS · S05 FF-only pull and merge preview, policy, apply, pause, continue, abort and resume on reopen | V08 V09 V12. Divergence never silently integrates. Restart while paused and finish with expected parents |
| A29 | A22 A24 | Git + macOS · amend preview, publication checks, config scope and signing diagnostics | V07 V11. Block protected history. Recover original ID from Activity after a subsequent commit |
| A30 | A25 A26 A28 A29 | Integration · cross-window commands, sharing policy, tool handoffs, end-to-end beta and incident reconciliation | V08 V09 V10 V11 V12. One mutation across sibling windows. Stash conflict has no synthetic Continue. Reopening never replays a push |

**Exit** — Run a two-clone change cycle on a local bare remote through publish, rejection, fetch, merge conflict, restart, resolution and a second push. Demonstrate external signing failure, stash retention and an independently staged sibling checkout.

## G4 · Intended 1.0

| ID | Needs | Owner and output | Acceptance evidence |
|---|---|---|---|
| A31 | A30 | History · author/path/date filters, compare endpoints, file history, blame and jump back to graph | V06 V13 V14. Rename, root, ambiguous base and shallow states remain intelligible |
| A32 | A30 | Git + macOS · local branch rename/delete, tag inspect/create/delete/publish, remote add/rename/edit/remove with effects preview | V06 V08 V10 V11. Honor occupied, unmerged and duplicate restrictions. Preserve annotated tag objects |
| A33 | A30 | Git + macOS · cherry-pick, revert, empty commits, correct continuation, abort and conflict labels | V09 V11. Inverse commit preserves shared history. Reject ambiguous merge parents |
| A34 | A30 | Domain + helper · S06 linear planning, visual replay, keyboard reorder, validations, one-use Rust editor bridge and lifecycle | V09 V12 V13. Reject a changed todo, invalid first squash, unknown operation or stale session. Test protected paths with spaces |
| A35 | A33 A34 | Git + macOS · real linear rebase, named sides, repeated conflicts, skip and abort, post-comparison and original tip recovery | V09 V11 V12. Verify commit order, messages, contents and recovery on interrupted and completed sequences |
| A36 | A30 | Store + macOS · constrained tracked-file discard, save and restore copies, private retention UI and storage limits | V04 V05 V11. Never lose an outstanding index version. A later edit disables in-place recovery |
| A37 | A24 A32 A35 | Git + macOS · optional guarded remote replacement, explicit expected ID, fresh inspection and separate approval | V08. Stale lease, protected or unknown branch fail closed. Never mutate an additional remote ref |
| A38 | A30 | Git + macOS · LFS pointer and tool detection, submodule inspection, partial and sparse checkout restrictions, oversized/binary recovery | V03 V15. No silent recursive access or lazy network call. Each restriction has an actionable explanation |
| A39 | A31 A32 A35 A36 A37 A38 | QA + UX · accessibility, responsiveness, regression and formative usability gates, copy review and reference captures | V01–V15 and user tasks. Document actual results, remaining issues and retests. Correct safety failures before proceeding |
| A40 | A39 | Release · bundle main binary and helpers, licenses, migration test, signing and notarization workflow, clean install, upgrade and rollback instructions | V16. Report development vs distribution status separately. No release claim without signed artifact validation |

**Exit** — The complete acceptance suite, reference recordings and release checklist are reviewable. Usability and packaging tasks that depend on participants or authorized credentials remain explicit gates.

## Coordination and later work

After A00, A01–A03 have separate owners. After A07, the status/watch, history and diff modules can proceed independently. After A22, transport, worktrees and conflict support share frozen ports. Integrate stash after conflict resolution. A30 is their integration checkpoint. In G4 keep one owner for shared sequencer state. The dependency list governs work ordering even if staffing changes.

| Deferred investigation | Trigger | First deliverable and decision test |
|---|---|---|
| GitHub then GitLab review | Users repeatedly leave Arbor during review | Prototype read-only list, checks and browser deep links. Define permission scopes, storage and revocation before write APIs |
| Rich assets, LFS locks and submodule writes | Frequent asset or nested-repo blockers | Design bounded image rendering and dedicated nested trust/dirty-state tests |
| Stacks, bisect, partial stash, patch export and ignore editor | Repeated requests after individual Git loops are stable | One workflow at a time with expected refs, previews, error paths and recovery |
| Additional native shells | Validated demand outside Mac | Run A01 and V13 on the new platform against existing core ports. Assess AppKit fidelity loss versus a shared renderer |
| Workflow automation or generated messages | Explicit demand and acceptable privacy model | Local-only experiment first. Any outbound data requires separate user consent and an inspectable payload |

Do not put provider, AI or pricing work on the critical path for the native Git client.
