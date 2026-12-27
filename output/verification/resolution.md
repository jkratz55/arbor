# Inspecting the index after Stage, Unstage and Resolve

27 December 2026 UTC · [Verification overview](README.md) · [Recovery steps](../../docs/08-development-release.md#interrupted-conflict-resolution)

## What went wrong

Three new [worker tests](../../crates/arbor-git/tests/local.rs) reproduced failures on the earlier build. The tests used a disposable checkout and real Git. A launcher controlled the interval between the index update and result verification.

| Interruption | Earlier result | Verified behavior |
|---|---|---|
| A second writer staged another path after Git produced a listing | Stage reported success | Both staged entries remain. Activity records Uncertain. |
| A writer replaced the selected entry before the final status check | Resolve reported a verified pause | The competing blob survives. Arbor also detects a replacement after a deletion. Neither case receives verified success. |
| The launcher returned failure after Git staged the result | The app reported a remaining conflict | Git showed no unmerged entry. Arbor asks the user to inspect staging. |

Two additional cases replaced the index with a file containing the same listing after Unstage, and set assume-unchanged on the resolved path before the first verification read. Both prevented verified success. The tests check for a single update attempt and inspect the actual index.

The [resolution worker](../../crates/arbor-git/src/writes/resolution.rs) calculates the expected listing before publication. The [final checks](../../crates/arbor-git/src/writes/stage.rs) bind the listing to index and working file observations through the last status read. These checks end at verification. A different process can still write later. The tests do not simulate a power failure or failing storage.

## Test results

The five cases passed ten consecutive debug runs and one optimized run on macOS. All five also passed in each [workspace suite](test-results.txt).

```sh
cargo test --locked -p arbor-git --test local -- late_unstage_index late_staging_index late_resolution_index interrupted_resolution_reports
cargo test --release --locked -p arbor-git --test local -- late_unstage_index late_staging_index late_resolution_index interrupted_resolution_reports
```

- `interrupted_resolution_reports_only_observed_state`
- `late_resolution_index_flag_is_checked_even_before_first_read`
- `late_resolution_index_replacement_is_never_verified`
- `late_staging_index_replacement_is_never_verified`
- `late_unstage_index_replacement_invalidates_identical_listing`

## AppKit checks

On a disposable paused rebase, the [debug launcher](../../src/main.rs) exited with status 73 before writing the object or after successfully running Git's index update. Each variant checked the [editor](../../crates/arbor-macos/src/resolve/probe.rs), opened Activity and invoked Inspect Changes. The operation stayed paused. The editor retained an editable draft matching the previously exported result and blocked repeat writes. The earlier external edit remained recoverable after reopening the database. Each run recorded exactly one attempt.

| Exit point | Warning | Preserved draft | Activity and Git |
|---|---|---|---|
| Before staging | [Still unresolved](resolve-save-only.png) | [Earlier version](resolve-save-only-draft.png) | [One conflict](resolve-activity-before.png). Continue disabled. Git still showed unmerged entries. |
| After staging | [Check staging](resolve-check-index.png) | [Earlier version](resolve-check-index-draft.png) | [One staged file](resolve-activity-after.png). The index and disk both matched the export. Continue remained a separate action. |

```sh
cargo build --locked
env ARBOR_RESOLUTION_EXIT=before target/debug/arbor --resolve-probe
env ARBOR_RESOLUTION_EXIT=after target/debug/arbor --resolve-probe
target/debug/arbor --resolve-probe
```

The ordinary run staged mixed decisions, stopped before overwriting an ignored file, then finished the rebase after the fixture moved that file and explicitly retried Continue.
