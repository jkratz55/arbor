# Git stopped after updating HEAD

27 December 2026 UTC · macOS 27.3 arm64 · Apple Git 2.54.0 · Rust 1.101.0

[Runner fixture](../../crates/arbor-git/src/runner/termination.rs) · [Reproduction commands](../../docs/06-verification.md#v07--commit-and-hooks) · [Implementation](../../crates/arbor-git/src/writes/commit.rs)

## Reproduction

Git had already published a commit when the test stopped it in a post-commit hook. The original code left an Activity observation, but told the caller the commit failed or had stopped. The caller received no comparison when the pre-commit hook had included an extra file. Three failing assertions on the earlier implementation produced these messages.

```text
Missing actual diff after HEAD changed: Commit failed. Check hooks, signing and identity settings.
HEAD advanced but received: Commit failed. Check hooks, signing and identity settings.
HEAD advanced but received: Operation stopped. Local or remote changes may have been applied. Check Activity, refresh the checkout and use Verify Remote on the Activity entry before retrying a push.
```

## Retest

| Scenario | Independent check |
|---|---|
| Git killed after commit | One invocation and one new commit. Parent, tree, disk, index and the observed ID agree with Git after reopening storage twice. The receipt remains unverified. |
| Hook added an excluded file | The error names the observed commit and the original approved tree. Its patch contains the extra README edit. The hook’s private output stays out of the warning. |
| Stop during the post-commit hook | Repeated both cases through Arbor cancellation. Activity records Interrupted. The tree check still ran. |
| Initial commit and message-only amend | Checked parent count or original parent, tree, message and observed HEAD. On Amend, checked the author, retained message record and protected original tip after reopening the database. |
| Git killed while updating the index | Git had taken the lock and consumed a single byte. No complete update had been sent. The lock identity, size and timestamps survived two reopens. No trusted snapshot while locked. Git’s listing and the working file were unchanged. Only the fixture moved the abandoned lock after reaping its child. |

All cases cover both object formats. The ordinary [cross-platform suite](test-results.txt) ran them on three Git builds. The counts below are additional macOS runs.

| Test | Debug | Release |
|---|---:|---:|
| `canceled_after_commit_checks_both_trees` | 10/10 | 1/1 |
| `killed_git_after_commit_shows_observed_head` | 10/10 | 1/1 |
| `killed_git_after_hook_changes_tree_shows_difference` | 10/10 | 1/1 |
| `killed_initial_commit_and_amend_retain_observation_and_protection` | 10/10 | 1/1 |
| `killed_update_index_keeps_old_index_and_git_lock` | 10/10 | 1/1 |

## AppKit

The two `--hook-probe` variants used a disposable Git launcher. After completing the real commit, the launcher staged an independent edit and returned exit 71. This exercises the native response to a nonzero exit. The worker tests above separately terminated Git directly.

- [Observed HEAD](commit-unconfirmed.png) showed an unconfirmed result for a matching tree.
- [Unexpected contents](commit-unconfirmed-diff.png) showed the two IDs and actual difference.
- [Review again](commit-repeat-blocked.png) showed the new staged edit. An attempted second commit was refused. One new commit existed and the original draft survived reopening storage. Activity opened History at the checked HEAD.

A different writer can move the branch again. An observed object ID alone cannot prove the action created it. Abrupt volume loss, OS crashes and power failure remain open.

## Scale checks on the interrupted resolution build

See the [checkout protection build](checkout-paths.md#scale-checks) for the latest run. On the earlier build we repeated the [large-index](large-index.md) and scaled reader exercises while other verification processes were active. These raw development Mac timings are for regression diagnosis. First History has one observation. Stress p95 uses five observations. There are no display measurements here.

```text
sha1 entries 160001 index bytes 138241052
snapshot 5.35157325s
cancel 6% to return 592.5µs
commit 10.238568666s
stage 53.281403292s
unstage 34.346586209s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 129.95s
sha256 entries 160001 index bytes 140801132
snapshot 865.722667ms
cancel 4% to return 848.542µs
commit 5.514514667s
stage 5.450759209s
unstage 5.762303208s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 31.08s

Medium
First history 200 n=1 median=205.8ms p95=205.8ms
Git CLI status n=30 median=230.2ms p95=303.5ms
Arbor snapshot n=30 median=293.1ms p95=392.6ms
Repeat history 200 n=30 median=16.0ms p95=20.4ms
100 KiB diff n=30 median=14.0ms p95=18.5ms
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 21.34s

Stress
First history 200 n=1 median=764.4ms p95=764.4ms
Git CLI status n=5 median=175.1ms p95=228.4ms
Arbor snapshot n=5 median=331.5ms p95=392.4ms
Repeat history 200 n=5 median=12.2ms p95=18.8ms
100 KiB diff n=5 median=13.7ms p95=19.5ms
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 31.96s
```

## Repeat after concurrent checks

We repeated the SHA-1 fixture with the same binary and 160,001 entries after the builds, workspace tests and scaled reader had finished. Only the end of the packaging checks overlapped the repeat. Git preserved the expected files and index in both runs.

| Run | Commit | Stage | Unstage |
|---|---:|---:|---:|
| Concurrent verification | 10.24 s | 53.28 s | 34.35 s |
| Reduced load | 5.03 s | 5.14 s | 5.16 s |

One observation per condition cannot isolate the cause of the difference. Repeat under controlled CPU and storage load on the [reference configuration](../../docs/06-verification.md#v14--proposed-performance-budgets) before relying on the timings.
