# Large index preparation

27 December 2026 UTC · macOS 27.3 arm64 · 128 GiB · Apple Git 2.54.0 · Rust 1.101.0 · release profile

[Run both cases](../../README.md#verify-changes) · [Fixture and assertions](../../crates/arbor-git/tests/large_index.rs) · [Native progress](index-preparation.png)

One tracked file had distinct HEAD, index and working versions. Git populated the index with 160,000 additional long paths referencing a shared blob, marked assume-unchanged and absent on disk. In the original SHA-1 run Commit and Stage both stopped before publication.

```text
sha1 entries 160001 index bytes 138241052
snapshot 840.578666ms
commit 917.453166ms Some(Index unavailable or too large to prepare safely.)
Unstaged -> update 900.991791ms Some(Git output exceeded the safe limit. Narrow the selection.)
```

After the change each run canceled a real Commit during the private copy. Activity recorded cancellation. Git confirmed unchanged HEAD and staged tree, the working bytes were intact and no lock remained. The successful retry produced the tree Git recorded before the first attempt. Stage and Unstage preserved the unrelated subtree and working file. AppKit separately displayed the preparation step and offered Stop in the hook fixture.

```text
running 1 test
sha1 entries 160001 index bytes 138241052
snapshot 821.755333ms
cancel 8% to return 861.709µs
commit 4.892845125s
stage 4.939156375s
unstage 4.9340665s
.
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 22.18s

peak worker KiB 9856 samples 383

running 1 test
sha256 entries 160001 index bytes 140801132
snapshot 847.293958ms
cancel 2% to return 694.583µs
commit 5.173889584s
stage 5.287202s
unstage 5.323710042s
.
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 24.81s

peak worker KiB 9904 samples 427
```

Each time is one local observation. Cancel measures the interval from the token request to the operation returning. The memory sampler used `ps` on the release test process about every 50 ms. It excludes Git children and AppKit and can miss peaks. The repository does not model 160,001 materialized files, the reference 16 GB Mac or sustained storage failure. The [V14 budgets](../../docs/06-verification.md#v14--proposed-performance-budgets) need separate evidence.

## Reader measurements

The separate [scaled reader test](../../tests/performance.rs) ran on the same development Mac with other validation tasks active. The medium fixture contains 10,000 tracked paths and 50,000 commits. The stress fixture contains 100,000 paths and 250,000 commits. First History is a single observation. Each stress p95 below is the largest of five observations. These measurements exclude screen presentation, input and launch.

```text
Medium
First history 200 n=1 median=151.8ms p95=151.8ms
Git CLI status n=30 median=33.6ms p95=42.8ms
Arbor snapshot n=30 median=98.1ms p95=113.0ms
Repeat history 200 n=30 median=14.4ms p95=18.8ms
100 KiB diff n=30 median=13.2ms p95=16.3ms
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 9.88s

Stress
First history 200 n=1 median=648.1ms p95=648.1ms
Git CLI status n=5 median=313.7ms p95=371.8ms
Arbor snapshot n=5 median=441.6ms p95=447.4ms
Repeat history 200 n=5 median=10.2ms p95=12.1ms
100 KiB diff n=5 median=11.2ms p95=12.9ms
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 32.14s
```
