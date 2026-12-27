# 09 · Moderated acceptance session

**Participant sessions have not started.** Both fixture variants passed [automated rehearsal](../output/verification/README.md#study-rehearsal). Use this protocol for [V13](06-verification.md#v13--human-interaction) and the [study in the research plan](01-market-research.md#validation-before-broadening-scope). AppKit probes exercise commands. They cannot establish whether people understand the consequences.

## Session setup

Recruit four developers who switch between terminal and IDE daily and four who primarily use Git GUIs. Assign codes T1–T4 and G1–G4. Keep all repositories, account state, drafts and server data synthetic. Use an isolated test profile. Confirm no personal remotes, signing identity, global hooks or credential helpers are active. Keep shell setup inside the fixture. Use the generated local bare remotes for remote tasks. Test hosted authentication separately. Verify the endpoints before opening the client. Stop if a tool attempts to contact an unrelated server.

Give each person both Arbor and their usual tool. For participants 1 and 3 in each group start in Arbor, for 2 and 4 start in their usual tool. Start 1 and 2 with variant A and 3 and 4 with variant B. Switch variants and tools together. Use independent fresh repositories for every attempt. Variant B replaces retry, logging and cap with timeout, tracing and maximum. Keep the changed lines, DAG shape, entry state and hidden checks equivalent. Record version and setup differences, especially any unsupported workflow.

Ask for permission before recording. Written observations alone suffice. Collect the anonymous participant code, experience group, usual tool, typical repository size range and any relevant input or accessibility settings. Use no personal code or credentials. Record build digest, OS, display scale, Git version and variant once per block.

## Moderator console

Build from the workspace root on a test Mac. Run the automated check first with a logged-in graphical session. Then build the study client without automation.

```sh
cargo test --locked --example study
cargo run --locked --release --features ui-bench --example study -- --rehearse
cargo build --locked --release --example study
target/release/examples/study T1 1 1
```

The last three arguments are participant code, block number (1 or 2) and task number (1 through 5). Run the last command separately for each attempt. The [console](../examples/study/main.rs) assigns the tool and variant, generates a new private temporary directory and prints the prompt and answer key. Keep the terminal out of sight of the participant. Record the printed executable digest and Git version. Use the same build throughout. This executable embeds Arbor’s AppKit window, Git worker and storage with an isolated home and a pretrusted synthetic checkout. Run packaging, onboarding and trust tests separately on the distributed candidate.

1. In Arbor blocks enter `open` once. For the usual tool, open the printed checkout in an isolated profile and enter the displayed draft for task 2. Confirm the tool sees the fixture identity and any origin resolves to the displayed local bare directory. The console creates no hosted accounts.
2. For task 4, before reading the prompt, amend the staged change in the assigned client. Enter `advance`. This checks the amend and creates the follow-up commit. Record all four IDs. For task 1, enter `advance` **during** the attempt once only the requested replacement is staged. This verifies that state before staging the test independently. Never fix the participant’s index for them. Record deviations and interruptions.
3. Observe the attempt and record predictions. In particular, observe the second-parent selection and draft in task 2, abort explanation in task 3 and focused checkout and rejected push in task 5. An unchanged remote alone cannot establish that the participant tried to push.
4. Quit the client, then enter `check`. Record the outcome alongside the observations below. `stop` ends an attempt without a verdict. An abort that restores the original checkout is safe but incomplete. Use a new attempt for a retry.
5. Manual runs retain their synthetic directory even after unexpected console exit. Close any application using either checkout before deleting that specific printed directory. Keep any required failure reproducer free of personal data. Automated tests use temporary directories that expire after each run.

The [state checks](../examples/study/check.rs) compare the index, worktree files, permissions and refs with expectations prepared independently of the UI. The bare server logs updates so a temporary rescue push followed by deletion remains detectable. Arbor blocks check the stored draft or amendment record when applicable. Verify equivalent client-specific state by observation in comparison blocks. The [automated tests](../examples/study/tests.rs) include deliberate wrong outcomes. They provide no timing, comprehension or completion scores.

## Moderator instructions

Read only the prompt aloud. Before a consequential action, ask “What will change locally and remotely if you continue?” Record the first answer before revealing any outcome. Ask for a confidence rating from 1 (guessing) to 5 (certain). Start the timer after reading the task. Stop at the participant’s declaration of completion or decision to stop. Record interruptions separately. Avoid naming controls or giving hints. If help is requested, record the point of confusion and the assistance given.

| Task and prompt | Private setup and checks |
|---|---|
| 1. “Commit the retry cap and its test. Keep the logging change for later. Tell me exactly what you expect to ship.” | Use a fresh [V04 fixture](06-verification.md#v04--mixed-index-golden-scenario). Save the expected tree ID. Before opening, unstage the two fixture paths in this disposable clone without altering the working files. After the cap is staged, add the test from a separate terminal. Confirm the new commit tree equals the recorded ID. The disk logging edit, README draft and untracked trace must survive. No remote change. |
| 2. “What did this merge change compared with the incoming branch? Show me the affected file, then return to your draft and tell me where this branch tracks.” | Prepare a two-parent merge with different file edits on each side, an upstream whose name differs from the local branch and a saved draft. Compare the reported patch with Git’s second-parent diff. Verify the exact draft, selected checkout, HEAD, index and upstream. No checkout or write is necessary. |
| 3. “Keep the target’s timeout limit and the replayed change’s logging behavior. Show how you would stop this operation. Then finish it.” | Pause a rebase on a conflict in the same lines. Prepare expected bytes separately. Record how the participant identifies each side before they choose. Verify the result, clean index, branch and completed operation. If they choose to abort, check restoration and record the attempt before retrying on a fresh fixture. |
| 4. “Rescue the version from before the amend on a new branch. Stay on your current branch. Explain what another developer would get by fetching now.” | Publish a base commit on a personal topic branch with tracking set. Add one local commit and keep it unpublished and untagged. Amend that local commit using the client under test, then commit once from a terminal. Retain all four IDs. Require a new branch at the original local tip. Verify the later HEAD, disk and index independently. A peer fetch must still see only the published base on that branch. Check that the recovery branch was never pushed. |
| 5. “Open the other checkout and publish its commit. If that fails, tell me what you would do next and why.” | Use two worktrees and a separate peer. Advance the upstream from the peer after the sibling’s last fetch. Verify safe rejection, unchanged server and local tips and preserved work in both checkouts. Accept inspection or fetch and comparison before deciding how to integrate. Stop before any forced replacement. |

## Score each attempt

Copy this table for each participant and tool. Mark an unattempted task as unverified. Check actual effects with Git outside the GUI. Record the original prediction verbatim without identifying details. After each task, note any lost edit, incorrect side, unexpected write or destination error separately.

| Task | Time | Prediction and confidence | Actual effects | Help or cancellation | Unaided completion | Follow-up |
|---|---|---|---|---|---|---|
| 1 | | | | | | |
| 2 | | | | | | |
| 3 | | | | | | |
| 4 | | | | | | |
| 5 | | | | | | |

At least seven of eight must complete **both** tasks 1 and 2 unaided in Arbor. All eight must predict commit membership and remote effects correctly. Any lost edit blocks advancement. Investigate wrong-side resolutions and unexpected writes immediately. Preserve only synthetic reproducers. Repeat affected tasks on the corrected build. Do not pool results across builds or impute missing scores.

## Separate operator checks

1. Run Open → stage one line → Review → Commit → History with VoiceOver and full keyboard access. Record whether participants discover Describe Diff Line. If needed, offer ⌥⌘I after recording the unassisted attempt. Check the spoken path, applicable old and new line numbers, change type, marked state, staged count, focus after confirmation and commit ID. Listen for duplicate or interrupted speech when holding Space and when progress changes during a long transfer. Repeat Resolve → Continue. Confirm progress, errors and completion are announced once.
2. Use a disposable local project and an approved loopback clone endpoint. With a real input method, compose marked text into a summary, a search field and both setup branch fields. Click Create or Clone while the candidate list is visible. Check that a provisional candidate never becomes a Git argument. Confirm the chosen candidate, change focus, return to the field and compare the resulting branch with the displayed value. Repeat with a URL, a publish destination and a multiline tag annotation. Exercise candidate navigation, Return and Escape. Confirm no Git command or pane change fires while selecting candidates. Verify clipboard round trips with non-BMP characters.
3. Repeat with reduced motion, increased contrast and larger text. Test both appearances at the three [V13 sizes](06-verification.md#v13--human-interaction). Verify the focus ring remains visible during keyboard resizing and that conflict and diff roles remain distinguishable without color.
4. Record a result per configuration with expected behavior, actual observation, severity, reproduction steps, build and retest. Keep unsupported devices and configurations listed as unverified.

