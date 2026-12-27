# Protecting ignored files during integration

27 December 2026 UTC · [Build record](README.md) · [Acceptance tests](../../docs/06-verification.md#v09--conflicts-and-sequences) · [Native refusal](merge-blocked.png)

An ignored file can be the only copy of a local change. Git status can still show a clean checkout. The original branch and a recovery ref for that branch contain no record of the file. Update older development builds before using Merge, Cherry-pick, Revert or Apply Stash.

## Reproduced before the changes

Each test used a disposable repository, synthetic content and real Git. Earlier runs returned success or a verified pause in six cases where the expected private bytes disappeared. A seventh test found incorrect Activity reporting during a refusal.

| Case | Observation |
|---|---|
| Three-way merge | Git replaced an existing ignored report despite `--no-overwrite-ignore`. |
| Merge, Cherry-pick and Revert | A launcher wrote the report during recovery ref creation. Each command then replaced it and completed successfully. |
| Cherry-pick and Apply Stash | Git used a different conflict filename from the private forecast. Tests learned the actual name by exercising the operation in a second checkout. Both operations replaced the local report at that name and paused. |
| Stash preflight | A file arriving at the final stash lookup prevented execution. Activity described the skipped write as Uncertain. |

## Verification on the corrected build

The [forecast](../../crates/arbor-git/src/writes/forecast.rs) compares the private result tree to HEAD with rename detection off. It retains the raw path of each addition. The [worker](../../crates/arbor-git/src/writes/integration.rs) recomputes the approval, checks the paths, protects the tip, verifies the checkout and protection, and checks the paths again before starting Git. A late refusal can retain a valid recovery ref. The [stash worker](../../crates/arbor-git/src/writes/inventory.rs) marks the action Running only after its final checks.

- In SHA-1 and SHA-256, the tests checked original bytes, HEAD, index and journal state. An early refusal created no recovery ref. A late arrival during protection left one protection and no launch of the requested integration. With the file moved to a sibling, the new action succeeded and preserved both versions.
- A rename to a Unicode path containing a tab and a newline was checked during a conflicting merge. Clearing the approved additions caused refusal. The path display escaped control characters. Separate fixtures checked a final symlink, a symlink parent, a directory and a nested checkout.
- [Directory checks](../../crates/arbor-git/src/writes/files.rs) use a checkout descriptor, refuse symlink traversal and check alternate conflict suffixes. An occupied name sharing the stem before the tilde can block the action even if Git would choose a different label.
- A file created on the last stash lookup remained unchanged. The stash stayed available, no apply command ran, and Activity recorded Failed.
- The [native probe](../../crates/arbor-macos/src/change_review.rs) approved a merge after a private file appeared during review. The [alert](merge-blocked.png) identified `release.txt`. After checking its bytes and moving it aside, the fixture reviewed and approved a fresh merge. Independent checks verified the parents, final file, saved copy and seven Activity entries including the failed preflight.

## Reproduction

Nine focused tests passed in three consecutive debug runs and one optimized run on Apple Git 2.54.0. They also ran in each of the three [workspace suites](test-results.txt).

```sh
cargo test --locked -p arbor-git --test local integration_additions
cargo test --release --locked -p arbor-git --test local integration_additions
cargo build --locked
env TMPDIR=/private/tmp target/debug/arbor --pick-probe
```

- `integration_additions_check_actual_stash_conflict_name`
- `integration_additions_check_conflict_names_chosen_by_git`
- `integration_additions_late_stash_collision_is_a_refusal`
- `integration_additions_pin_raw_rename_destinations_and_conflicted_merges`
- `integration_additions_protect_ignored_work_and_allow_unrelated_files`
- `integration_additions_recheck_cherry_pick`
- `integration_additions_recheck_merge`
- `integration_additions_recheck_revert`
- `integration_additions_refuse_special_occupants_and_nested_checkouts`

## Limits

This is a preflight against a prediction. It cannot prevent changes after the last check, constrain arbitrary hooks or merge drivers, or prove that a different Git build will choose the same conflict naming convention. Back up private files and pause writers before integration. Inspect blocked file/directory transitions in Git before moving tracked content.

## Scale checks

These optimized checks ran on the same 128 GiB development Mac while some other checks were active. Each 160,001-entry run created a long-path index and tested cancellation, commit, Stage and Unstage. The [earlier slowdown during concurrent verification](termination.md#repeat-after-concurrent-checks) did not recur in these two runs. These single observations do not establish performance under sustained load.

The reader figures measure Git and the adapter. They exclude display latency. The first history traversal has one sample per repository and the stress percentiles use only five samples. The [reference hardware and display checks](../../docs/06-verification.md#v14--proposed-performance-budgets) remain open.

```text
sha1 entries 160001 index bytes 138241052
snapshot 700.411584ms
cancel 7% to return 694.458µs
commit 4.830684542s
stage 4.986301s
unstage 5.00055325s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 22.51s
sha256 entries 160001 index bytes 140801132
snapshot 807.828125ms
cancel 5% to return 1.258083ms
commit 5.323146291s
stage 5.607948125s
unstage 5.517681083s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 25.95s

Medium
First history 200 n=1 median=133.0ms p95=133.0ms
Git CLI status n=30 median=56.5ms p95=77.8ms
Arbor snapshot n=30 median=117.1ms p95=135.7ms
Repeat history 200 n=30 median=13.7ms p95=16.8ms
100 KiB diff n=30 median=11.8ms p95=14.6ms
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 8.80s

Stress
First history 200 n=1 median=703.7ms p95=703.7ms
Git CLI status n=5 median=313.3ms p95=363.0ms
Arbor snapshot n=5 median=471.2ms p95=552.0ms
Repeat history 200 n=5 median=11.9ms p95=15.4ms
100 KiB diff n=5 median=13.0ms p95=15.9ms
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 29.47s
```
