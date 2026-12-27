# Stress repository memory investigation

[Overall results](README.md#appkit-window-measurements) · [Index reader](../../crates/arbor-git/src/special.rs) · [Git pipes](../../crates/arbor-git/src/runner.rs)

Two diagnostic runs used the same generated workload with 100,000 tracked files, 250,000 commits, 2,000 refs and 20,000 new files. Each repeated opening the checkout, changing a file, refreshing its diff, using history and returning to the library. Cycle 0 precedes the warm opens. The first run buffered the entire index listing. The second streamed the listing into a digest and collected gitlink metadata incrementally. Both runs preceded the later status preview and pane cleanup. The main verification page reports the current build separately.

The table pairs app RSS in KiB from process sampling with the physical footprint and resident size of the `Malloc Large (empty)` regions from `vmmap -summary`. Footprint and resident region sizes use the units printed by macOS. A dash means the row was absent. Sampling times differ slightly between instruments. These metrics overlap and should not be added.

| Cycle | Buffered RSS | Footprint | Empty large | Streaming RSS | Footprint | Empty large |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 137,488 | 61.4M | 7232K | 129,680 | 53.8M | — |
| 2 | 176,832 | 90.8M | 35.3M | 140,640 | 55.5M | — |
| 6 | 237,664 | 150.1M | 91.8M | 143,696 | 58.3M | — |
| 10 | 298,704 | 209.7M | 148.3M | 146,704 | 61.2M | — |
| 16 | 234,080 | 129.8M | 70.6M | 160,832 | 74.9M | — |
| 20 | 221,680 | 112.7M | 42.4M | 170,928 | 84.4M | — |

Sampled app peaks were 328,592 and 179,792 KiB respectively, a 45% reduction in these runs. The combined peak for immediate children stayed close to 200,000 KiB. At cycle ten the former run had 148.3M resident in empty large allocations. That row disappeared with streaming, consistent with avoiding the repeated large buffer. Allocator reuse, the window server and shared memory affect RSS. The later increase in the second run warrants longer tests before drawing conclusions about sustained sessions.

The scale test checks the incremental digest against the complete bytes emitted by Git. Unit tests split index records across read boundaries and reject oversized or incomplete input. The reader limits total index output to 256 MiB, individual records to 1 MiB and gitlink entries to 100,000. These limits are independent of the number of rows drawn.

## Editor lifetime

[Per-cycle samples](editor-memory.csv) · [Driver](../../crates/arbor-macos/src/measure.rs) · [Example](../../examples/measure_macos.rs)

The medium window benchmark repeatedly opens Changes, updates a working file, switches to History, scrolls and returns to the library. The driver records weak references when replacing a view. Each count describes what the process still held at the final observation. The current window stays open. Samples below predate the keyboard mark UI. They use the same host as the [release measurements](README.md#appkit-window-measurements).

Two diagnostic runs used the release example with both --cycles and --active. The latter holds a user activity assertion throughout the diagnostic. We sampled heap classes near cycles 2, 12 and 18 and used the macOS leaks tool near cycle 18. Those tools can pause execution. Do not compare these runs for latency. The first run also had an extra per-timer autorelease pool. This comparison cannot isolate a single cause.

| Editor configuration | Heap at cycle 1 → 20, KiB | Growth, KiB | Surviving sampled editor views | Surviving sampled backing stores |
|---|---:|---:|---:|---:|
| Default layout | 18,549 → 25,396 | 6,847 | 0 / 80 | 80 / 80 |
| Explicit TextKit 1, including the summary editor | 17,852 → 21,440 | 3,588 | 0 / 80 | 29 / 80 |

The second run grew about 48% less. Both point-in-time leak scans reported zero leaked blocks. That result does not detect reachable retained objects. The second class census also showed growth in gesture, view layout and observation objects. The weak references cover the Changes diff, commit description, History diff and inspector, with one lifetime observation per replaced editor. The counters exclude the summary field.

A separate release run with --soak used normal activity handling, without the diagnostic assertion. RSS came from the Arbor process at each cycle boundary, excluding Git subprocesses. Other workloads were running. These are samples, not a high-water mark. No heap inspection tool was attached.

| Completed warm cycles | Heap in use, KiB | Process RSS, KiB |
|---:|---:|---:|
| 1 | 18,072 | 131,856 |
| 20 | 21,255 | 135,968 |
| 40 | 24,101 | 130,304 |
| 60 | 26,982 | 133,264 |
| 80 | 29,911 | 136,496 |
| 100 | 32,713 | 139,376 |

At the end, zero retired tables, one snapshot and zero of 400 sampled retired editor views remained. Of 400 backing stores, 7 Changes, 21 description, 13 History and 13 inspector stores remained. The heap continued growing by about 143 KiB per cycle from cycle 20 through 100. RSS at cycle boundaries stayed below 300 MiB. This leaves sustained growth open for V14. Repeat with allocation generations and an idle drain, then check the retaining paths of the stores and layout objects before attributing growth to a specific owner.

## AppKit event lifetime

[Cycle samples](appkit-lifetimes.csv) · [Object counts](appkit-diagnostics.csv) · [Native event delivery](../../crates/arbor-macos/src/lib.rs) · [Table configuration](../../crates/arbor-macos/src/widgets.rs)

The release example now accepts `--drain` with `--cycles` or `--soak`. It retires the final checkout, empties the session, displays the library and samples after 1, 5 and 15 seconds of the ordinary AppKit run loop. The driver tracks retired objects with weak references. It also counts passes that actually deliver a waiting result through the app event route. Multi-cycle runs fail if every delivery depends on the fallback timer.

### Diagnostic comparisons

Each case ran 20 medium cycles on the same development host. The heap tool sampled the process around cycles 2 and 18 and after five seconds in the library. The leaks tool checked for unreachable memory in the library. Heap values below are KiB in use from the in-process Darwin allocator. The other columns count live objects at the five-second inspection and live backing stores from 82 observations at the end. These runs include inspection pauses and are unsuitable for timing comparisons.

| Configuration | Cycle 1 | Cycle 20 | Idle 15 s | Scroll effects | Press recognizers | Live stores |
|---|---:|---:|---:|---:|---:|---:|
| Original floating sections and dispatch callback | 18,201 | 21,726 | 17,822 | 22 | 129 | 24 |
| Disable floating only on table teardown | 18,161 | 21,638 | 17,729 | 22 | 131 | 20 |
| In-list headings from table creation | 17,281 | 19,113 | 15,242 | 0 | 127 | 28 |
| In-list headings and a pool per callback | 17,294 | 19,142 | 15,225 | 0 | 131 | 22 |
| In-list headings and one diagnostic event per cycle | 17,307 | 18,015 | 14,031 | 0 | 11 | 1 |
| In-list headings and application event delivery | 17,248 | 18,072 | 14,102 | 0 | 11 | 2 |
| Floating headings restored with application events | 17,966 | 20,467 | 16,608 | 22 | 11 | 2 |

All seven leak checks reported zero unreachable blocks. All sampled retired editor views and tables were released. Reachable objects still contributed to memory use.

**What the traces showed.** In separate short allocation traces, the scroll effects came from the floating table group layout path. Restoring floating rows while retaining the event change brought the count back to 22. That build kept file and reference headings in the list. The [new pinned file groups](#pinned-file-groups) keep AppKit’s floating group mode disabled. The staged review file title remains pinned separately. Changes shows an action per eligible row and Review marks each row Included or Excluded.

The press recognizer stacks passed through AppKit’s text selection manager. A retaining path ran through an array in the main thread’s autorelease pool. Many surviving text stores also appeared in that pool. A smaller pool around the dispatch callback had little effect. Returning through the application event loop reduced both counts. The main queue now posts a tagged, windowless application event. A local monitor handles only that event and obtains the delegate weakly. The event carries no paths or Git data. Delivery still reads the bounded session inbox and validates request keys. The timer remains available during nested modal handling.

The automatic benchmark previously spent long periods without any keyboard or pointer events. A person using the app may produce a different lifetime pattern. The evidence supports changing the event delivery and table setup together. It does not isolate a platform defect.

### Sustained check

The two 100-cycle checks below used no attached heap inspection tools. The test driver sampled process RSS at cycle boundaries and used weak references for 201 retired table and snapshot observations and 402 editor and backing-store observations. Each run used ordinary foreground activity settings. The first preceded the per-row action change. The second included it.

| Observation | First pass heap / RSS, KiB | With row actions heap / RSS, KiB |
|---|---:|---:|
| Cycle 1 | 17,286 / 130,288 | 17,299 / 131,232 |
| Cycle 20 | 17,964 / 138,624 | 18,007 / 140,432 |
| Cycle 40 | 18,066 / 124,512 | 18,102 / 126,544 |
| Cycle 60 | 18,281 / 126,224 | 18,335 / 126,960 |
| Cycle 80 | 18,577 / 126,528 | 18,630 / 127,888 |
| Cycle 100 | 18,759 / 126,960 | 18,817 / 128,080 |
| Library, 1 s | 15,035 / 121,888 | 15,085 / 123,328 |
| Library, 5 s | 15,034 / 121,888 | 15,085 / 123,328 |
| Library, 15 s | 15,002 / 121,760 | 15,044 / 123,184 |

Both runs ended with zero surviving tracked tables, snapshots, editor views and text stores. They recorded 669 and 680 AppKit deliveries to windows with waiting results. Maximum observed cycle-boundary RSS was 138,864 KiB and 140,768 KiB. The latter is about 137.5 MiB and excludes Git subprocesses. These are samples, not instantaneous peak measurements.

From cycle 20 to 100, heap in use increased by 795 and 810 KiB, averaging 9.9 and 10.1 KiB per cycle. The [earlier series](#editor-lifetime) grew by about 143 KiB per cycle. Other UI changes separate those builds. The short diagnostic comparisons above are more useful for attributing differences. There is still a positive trend. The driver itself retains sample arrays and weak references until reporting. AppKit key-value observation objects also increased in the short diagnostic runs. A longer measurement with fixed-size counters and periodic idle intervals would help distinguish these costs. This evidence does not establish a long-term upper bound.

### Hunk controls

The [release-mode hunk run](appkit-current.txt) repeated the 100-cycle medium check with native disclosure and index actions attached to the text view. The [cycle samples](appkit-lifetimes.csv) use the case name `hunk-current-medium`. The first 20 cycles ended at 18,143 KiB of live heap and cycle 100 ended at 19,066 KiB. The 923 KiB difference averages 11.5 KiB per cycle. The [preceding run](appkit-row-actions.txt) averaged 10.1 KiB. These observations do not establish that live heap reaches a plateau.

Peak cycle-boundary RSS was 132,640 KiB. At cycle 100 RSS was 129,056 KiB. After 15 seconds in the library RSS was 124,288 KiB and live heap was 15,287 KiB. The probe recorded 676 AppKit wakeups with work waiting. All sampled retired tables, snapshots, editors and backing stores were released. Header buttons have their own [attachment and virtual scrolling test](../../crates/arbor-macos/src/hunks/probe.rs) and were not individually counted by the lifetime probe.

### Pinned file groups

[20-cycle diagnostics](appkit-sections.txt) · [Native scroll view](../../crates/arbor-macos/src/file_sections.rs)

With `cargo build --release --locked --offline --features ui-bench --example measure_macos`, ran `target/release/examples/measure_macos --cycles --drain` on the same development host. The file list uses an AppKit scroll view subclass with at most three reusable headings. It leaves `floatsGroupRows` off. Heap samples near cycles 2 and 18 and after five idle seconds retain only the class rows for SectionScroll, KeyTable, NSScrollView, NSScrollEdgeEffect and NSPressGestureRecognizer in the log. A class absent from that sample had no reported instances.

One SectionScroll appeared at the first sample. After returning to the library, the idle sample showed one ordinary scroll view, one table for the library, nine press recognizers, zero SectionScroll instances and zero scroll-edge effects. Apple’s leaks tool reported zero leaked bytes. The probe reported 139 AppKit wakeups, zero remaining retired tables or snapshots from 41 recorded views and zero surviving sampled editors or text stores. Heap in use was 17,395 KiB at cycle 1, 18,145 KiB at cycle 20 and 14,353 KiB after 15 seconds in the library.

This checks retention with the new controls installed. The [separate section probe](../../crates/arbor-macos/src/file_sections.rs) scrolls a long group, filters and resizes it. Process inspection and concurrent tests disturbed the timing run. Its longest measured callback took 112.43 ms, above the 100 ms goal. This run cannot establish the release timing or long-term memory gates.

### Diff selection and copy

[Run log](appkit-diff-copy.txt) · [Per-cycle data](appkit-lifetimes.csv) under `diff-copy-medium` · [Selection map](../../crates/arbor-domain/src/code_copy.rs)

The release example ran 100 warm cycles with the unified diff copy map installed. It repeatedly opened a disposable medium checkout, rendered a 100 KiB patch, made an external edit, refreshed the diff, switched to History, scrolled and reopened the checkout. The last checkout closed before the idle samples. The run used `--soak --drain` with ordinary foreground activity on the 128 GiB development host. Other local checks overlapped part of the run. RSS is for the app process alone and was sampled at cycle boundaries. Heap measures bytes in use according to the allocator.

| Sample | Heap in use, KiB | RSS, KiB |
|---|---:|---:|
| Initial status and patch | 21,076 | 130,688 |
| Cycle 1 | 22,208 | 140,832 |
| Cycle 20 | 23,379 | 146,576 |
| Cycle 40 | 23,422 | 149,712 |
| Cycle 60 | 23,940 | 151,328 |
| Cycle 80 | 24,496 | 150,656 |
| Cycle 100 | 24,880 | 152,416 |
| Library, 1 s | 21,003 | 147,616 |
| Library, 5 s | 21,006 | 147,616 |
| Library, 15 s | 20,975 | 147,472 |

The highest cycle-boundary RSS was 152,608 KiB, below the proposed 300 MiB steady-state threshold. Between cycles 20 and 100, heap in use rose by 1,501 KiB, about 19 KiB per cycle. The earlier [hunk controls run](#hunk-controls) had a lower RSS maximum of 132,640 KiB. Changes to the app and concurrent workloads prevent attributing that difference to a single feature.

The driver counted 660 AppKit wakeups that delivered work. Final weak-reference checks found zero surviving tables or snapshots from 201 observations each. No retired editors or backing stores remained across 402 observations of each. The copy map belongs to the diff view. These observations cover the lifetimes of its owners. The longer-term growth of other allocations, the cost of two simultaneous diff panes and results on reference hardware remain open.

### Navigation and focus

[Release run](appkit-navigation.txt) · [Cycle measurements](appkit-lifetimes.csv) under `navigation-medium`. The [driver](../../crates/arbor-macos/src/measure.rs) opened Changes, observed an external edit, went to History, exercised Find and scrolled. It retired each checkout before reopening. Each transition to History saved a navigation entry. The test exercises repeated window content replacement and retirement. It does not measure a stack of 100 simultaneous entries. The native section and hunk checks exercise actual Back and Forward.

| Sample | Heap in use, KiB | App RSS, KiB |
|---|---:|---:|
| Initial status and patch | 21,118 | 131,568 |
| Cycle 1 | 22,240 | 141,904 |
| Cycle 20 | 23,502 | 149,536 |
| Cycle 40 | 23,940 | 151,808 |
| Cycle 60 | 24,207 | 152,512 |
| Cycle 80 | 24,431 | 154,752 |
| Cycle 100 | 24,666 | 154,272 |
| Library at 1 s | 20,849 | 150,320 |
| Library at 5 s | 20,834 | 150,224 |
| Library at 15 s | 20,803 | 150,080 |

The highest RSS at a cycle boundary was 155,280 KiB (151.6 MiB), excluding child processes. Heap in use changed by +1,164 KiB between cycles 20 and 100. The final weak references found zero surviving tables or snapshots in 201 observations each, and zero surviving editor views in 402 observations. Two backing stores remained live, one for a description and one for a History diff. The check did not identify their owners. The earlier [copy check](#diff-selection-and-copy) had a maximum of 149.0 MiB. This comparison does not isolate individual changes.

#### Populated drafts

A [100-cycle run](appkit-drafts.txt) used a fresh medium fixture and wrote a distinct test description before each switch to History. The release example included the serialized draft queue. The base commit check and transactional privacy check landed after these two measurements. Only the sample number, editor kind, UTF-16 length and layout manager count would be logged for any surviving text stores. The cycle-boundary peak was 155,920 KiB (152.3 MiB) and the sample after 15 seconds in the library was 147,696 KiB. Heap in use changed by +1,013 KiB from cycle 20 to 100. The final sample had zero retired tables, snapshots or editor views. Of 402 observed backing stores, 0 remained live (changes 0, description 0, history 0, inspector 0). The [per-cycle file](appkit-lifetimes.csv) lists this run under `drafts`.

| Window operation | Samples | Median, ms | p95, ms | Maximum, ms |
|---|---:|---:|---:|---:|
| Full status | 100 | 211.20 | 242.13 | 255.59 |
| 100 KiB patch | 100 | 25.62 | 28.05 | 29.62 |
| External save through refreshed diff | 100 | 354.40 | 390.46 | 414.61 |
| First 200 history rows | 100 | 156.03 | 163.55 | 179.18 |
| Find | 100 | 16.67 | 17.72 | 19.35 |
| Scroll and redraw | 1,000 | 2.63 | 4.11 | 5.04 |
| Window callback | 4,301 | 0.05 | 19.51 | 59.71 |

#### Populated drafts repeat

A [100-cycle run](appkit-drafts-repeat.txt) repeated the populated draft test in a fresh process. Neither populated run reproduced the one or two surviving text stores in the earlier navigation measurements. These runs do not establish the cause of the earlier retention. The cycle-boundary peak was 156,416 KiB (152.8 MiB) and the sample after 15 seconds in the library was 151,456 KiB. Heap in use changed by +1,214 KiB from cycle 20 to 100. The final sample had zero retired tables, snapshots or editor views. Of 402 observed backing stores, 0 remained live (changes 0, description 0, history 0, inspector 0). The [per-cycle file](appkit-lifetimes.csv) lists this run under `drafts-repeat`.

| Window operation | Samples | Median, ms | p95, ms | Maximum, ms |
|---|---:|---:|---:|---:|
| Full status | 100 | 209.34 | 231.43 | 265.54 |
| 100 KiB patch | 100 | 26.42 | 29.57 | 31.20 |
| External save through refreshed diff | 100 | 351.47 | 372.02 | 396.74 |
| First 200 history rows | 100 | 155.67 | 163.71 | 176.38 |
| Find | 100 | 16.66 | 17.49 | 20.06 |
| Scroll and redraw | 1,000 | 2.64 | 3.94 | 5.19 |
| Window callback | 4,354 | 0.05 | 18.25 | 61.43 |

#### Draft base and privacy checks

A [100-cycle run](appkit-draft-base.txt) used the final release example with the ordinary draft changes, including tip comparison and transactional privacy checks. It followed the earlier navigation scenario with the description left empty. The cycle-boundary peak was 156,608 KiB (152.9 MiB) and the sample after 15 seconds in the library was 151,344 KiB. Heap in use changed by +1,477 KiB from cycle 20 to 100. The final sample had zero retired tables, snapshots or editor views. Of 402 observed backing stores, 1 remained live (changes 0, description 0, history 1, inspector 0). The [per-cycle file](appkit-lifetimes.csv) lists this run under `draft-base`. History sample 99 was the final History editor. Its storage had zero UTF-16 code units and one layout manager. The final sample had no live commit description stores. The measurements do not identify the owner of the remaining storage or rule out other forms of retention.

| Window operation | Samples | Median, ms | p95, ms | Maximum, ms |
|---|---:|---:|---:|---:|
| Full status | 100 | 267.41 | 291.38 | 320.69 |
| 100 KiB patch | 100 | 25.86 | 32.22 | 35.58 |
| External save through refreshed diff | 100 | 420.23 | 435.13 | 443.54 |
| First 200 history rows | 100 | 156.08 | 160.39 | 172.71 |
| Find | 100 | 16.46 | 17.37 | 18.99 |
| Scroll and redraw | 1,000 | 2.71 | 4.36 | 5.59 |
| Window callback | 4,610 | 0.05 | 18.21 | 55.50 |

## Retired editor contents

[Filtered observations and trace findings](textkit-traces.txt) · [Measurement code](../../crates/arbor-macos/src/measure.rs) · [Commit fields](../../crates/arbor-macos/src/composer.rs)

The two-round tests used a medium fixture and populated draft descriptions. The allocation traces used `MallocStackLogging=lite` with `--quick --drafts --trace-stores --drain`. The second added `--wake-idle`. For each surviving store at one second, the test driver compared the address in the `leaks --noContent --trace` output with the object allocation reported by `malloc_history` on the same child. The History allocation came from the patch editor. The inspector allocation came from the inspector installation path. Both had a direct strong reference from main-thread autorelease pool contents. The reference graph also included edges through a layout manager and conservatively scanned weak pointers in the benchmark.

| Experiment before clearing | At 1 second | At 5 seconds | At 15 seconds |
|---|---|---|---|
| Quiet trace | Empty History store | Same | Same |
| Windowless event immediately after second observation | Empty inspector store | Same | None |
| Temporary pool around delivery, first process | None | None | None |
| Temporary pool around delivery, second process | Two stores, 24 UTF-16 units | Same | Same |

The two traced processes retained different editors. A single extra event coincided with release in the second process. That comparison does not prove that an event will release every remaining object. Wrapping individual callbacks in a pool failed to clear the last description in one trial, so the wrapper was removed. Normal operation sends no additional event for cleanup.

The earlier 20-cycle check saw the most recent two Changes stores containing a combined 24 or 25 UTF-16 units at each warm boundary. None from an earlier instance of the same role was present. In one additional two-round run, a pause in History let the previous text views disappear. Both had already left the heap when the tracing tool attached. At 12 seconds in History, all observed old views and stores were gone.

An empty UI field and an empty backing store are distinct properties. The revised composer first preserves the draft, disconnects its controls from the sampler and clears the retired text. The app also clears the outgoing inspector before replacing content. This is a check of logical string lengths. It cannot prove secure memory erasure or the lifetime of other system copies.

### Repeat after clearing

[100-cycle log](appkit-retired.txt) · [App and child RSS samples](appkit-retired-rss.csv). A new release process ran `measure_macos --soak --drafts --observe-stores --drain` against the medium fixture with no concurrent test suite or inspection tools attached. The collector sampled heap weak references at each boundary and process memory in a separate thread. Each cycle inserted a short, nonempty draft.

| Observation | Result |
|---|---:|
| Cycle-boundary checks, including cycle zero | 101 |
| Checks after returning to Library | 3 |
| Maximum combined text length of observed retired stores | 0 UTF-16 units |
| Stores older than the latest observed instance of their role | 0 |
| Editor views alive after 15 seconds | 0 of 402 |
| Backing stores alive after 15 seconds | 1 of 402 |
| Table and snapshot pairs alive after 15 seconds | 0 of 201 |
| App RSS at cycles 1 / 20 / 50 / 100 in KiB | 143,008 / 152,480 / 153,840 / 156,608 |
| App RSS after 15 seconds in KiB | 151,312 |
| Highest sampled app RSS in KiB | 156,672 |
| Highest combined direct child RSS in KiB | 29,760 |

Two previous editors and two stores were observable during each warm History boundary. They no longer contained text. At one, five and fifteen seconds in Library, only the last History store remained. It had one layout manager and zero characters. The 974 process samples were taken at a median interval of 134 ms and saw up to three direct children. Peaks between samples may be higher. App RSS grew by 4,128 KiB between cycles 20 and 100. Measurements show no accumulation of tracked stores in this run. They do not rule out growth elsewhere.

## Diagnostics build

The [final 30-cycle release example](appkit-diagnostics.txt) used `measure_macos --drafts --drain` in a new process and fixture after the other suites finished. Diagnostic collection was active for accepted results. No copy alert appeared during the measurement. The [364 process samples](appkit-diagnostics-rss.csv) use milliseconds from the start signal, with a median interval of 130 ms. Short-lived processes and spikes can fall between samples. Only app totals and aggregate direct child counts and RSS were recorded.

| Measurement | KiB |
|---|---:|
| App after cycles 1 / 10 / 20 / 30 | 143,024 / 151,968 / 152,496 / 152,896 |
| App maximum sampled | 153,776 |
| Peak combined RSS of direct children | 28,192 |
| App after 15 seconds in Library | 147,472 |

At most three direct children were visible at a sample. After 20 cycles the app used 148.9 MiB, below the 300 MiB budget on this development host. At 15 seconds all 61 observed table and snapshot pairs and 122 editor views were gone. Two of 122 backing stores survived, both from the last cycle. The History and inspector stores each had zero UTF-16 units and one layout manager. Neither description nor Changes storage survived. The earlier longer run below released all stores. The difference alone cannot establish a cause. Repeat with allocation backtraces and check for accumulation across successive windows before closing V14.

## Adaptive commit description

The [release run](appkit-composer.txt) used `measure_macos --soak --drafts --drain` on the medium fixture with TextKit wrapping, the custom description view, marked-input protection and the segmented diff selector. This build precedes diagnostic export. The other test suites had finished. The app repeatedly created and discarded native editors while storing short, nonempty drafts. The separate [visual probe](composer-wrap.png) exercised a wrapped paragraph.

| Boundary | App RSS, KiB |
|---|---:|
| Before warm cycles | 129,696 |
| Cycle 1 | 142,704 |
| Cycle 20 | 155,456 |
| Cycle 50 | 158,640 |
| Cycle 75 | 159,664 |
| Cycle 100 | 160,096 |
| Idle 15 seconds | 155,152 |

All 201 observed table and snapshot pairs and all 402 editor and storage pairs had cleared at the final check. This includes 101 description views. The rise from cycle 20 to 100 was 4,640 KiB. Samples cover the app at cycle boundaries and exclude child processes. A single clean run leaves the intermittent storage retention seen in prior runs unresolved.

## History page reuse

[Full cycle measurements](appkit-order.txt) · [History timings](README.md#history-page-reuse)

The release driver recorded the following heap in use and app RSS in KiB. Each pair gives heap / RSS. RSS comes from sampling the app process when it reported a cycle boundary. Git children and peaks between observations are excluded.

| Observation | Stress before | Stress with reuse | Medium with reuse |
|---|---:|---:|---:|
| Cycle 1 | 27,960 / 159,488 | 28,544 / 156,528 | 22,576 / 141,248 |
| Cycle 20 | 29,073 / 195,088 | 29,494 / 203,040 | 23,597 / 151,008 |
| Library after 15 s | 19,486 / 189,760 | 19,790 / 183,024 | 19,873 / 146,304 |

Stress ended at 20 warm cycles, medium at 30. The new runs had no remaining sampled tables, snapshots or editor views in the library. Each retained one zero-length History text store with a single layout manager, also observed before reuse. This run exercises one repeated page. The [eviction test](../../crates/arbor-git/tests/history_order.rs) separately fills 32 slots and checks that an extra key displaces the least recently used page. A slot holds up to 128 KiB of tip input, 13,000 bytes of ordered IDs, a parent digest, checkout identity and object directory observations. No patch, author or message text is cached. Changes in RSS also reflect AppKit and allocator state. Longer sessions with many large repositories remain to be measured.

## Earlier debug captures

The AppKit lifecycle probe samples the parent process during repeated window changes and screenshot capture. The earliest two runs sampled approximately every 175 ms. Peak resident memory under these conditions can exceed 300 MiB. The V14 target applies to steady release memory on a medium fixture. See [navigation and focus](#navigation-and-focus) and [drafts and privacy](#draft-base-and-privacy-checks) for separate release checks.

| Build | Elapsed seconds | Peak RSS in KiB |
|---|---:|---:|
| Interrupted resolution | 18.47 | 339,056 |
| Interrupted commit | 18.41 | 337,664 |
| Large index preparation | 17.52 | 343,920 |
| Commit approval | 17.14 | 339,056 |
| Missing index recovery | 17.15 | 328,400 |
| Checkout verification | 16.70 | 329,328 |
| Clone isolation | 16.79 | 336,864 |
| Interrupted setup | 16.82 | 330,272 |
| Configured identity | 16.45 | 335,392 |
| Repository setup | 16.63 | 338,848 |
| Commit signature checks | 16.26 | 338,160 |
| Nested conversion rules | 15.93 | 336,992 |
| Concurrent snapshot reads | 16.13 | 337,040 |
| Branch input | 16.39 | 328,736 |
| Rebase protection | 16.27 | 328,832 |
| Replacement ordering | 16.11 | 328,880 |
| Stash protection | 16.15 | 337,552 |
| Interrupted staging | 16.31 | 337,552 |
| Guarded index | 16.63 | 329,328 |
| Private worktree | 15.81 | 323,104 |
| Writer lock | 16.14 | 332,048 |
| Line descriptions | 16.35 | 331,216 |
| Backup verification | 16.11 | 331,216 |
| Recovery | 16.37 | 340,352 |
| Signing guard | 16.49 | 331,744 |
| Editor cleanup | 16.53 | 340,816 |
| Diagnostics | 16.47 | 344,384 |
| Composer | 15.91 | 314,144 |
| Push | 15.71 | 309,312 |
| Earlier capture | 15.72 | 291,024 |
| Earlier capture | 15.91 | 310,736 |
| Earlier capture | 15.54 | 308,624 |
