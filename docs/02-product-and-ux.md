# 02 · Product and interaction specification

[Guide](README.md) · [Evidence and rationale](01-market-research.md) · [Nine-screen walkthrough](../output/pdf/Arbor-walkthrough.pdf)

**Product promise** — Review precisely what will be committed, understand where it will go and know what can be recovered. Arbor should be useful offline, with existing repositories, without registering an account. The primary user alternates among the GUI, terminal and editor. A secondary user knows commit, branch and push but needs guidance with conflicts and history repair.

## Release boundaries

The user requested the latest Rust, a native desktop application and macOS first with a portable Rust core. The proposed shell uses real AppKit controls. All priorities, sizes, minimum versions, retention periods and targets below are recommendations for implementation. Dates, distribution business model and feature parity with any vendor are undecided.

| Gate | A person can… | Deliberate limits |
|---|---|---|
| **G0 feasibility** | Navigate a native table and diff, use menus, enter international text, stream a Git result, close safely | Synthetic rows and disposable repositories |
| **G1 reader** | Open a trusted local checkout, see status, changes, refs and history, switch file and return after external edits | Inspection only, no recovery promises |
| **G2 local alpha** | Initialize, stage files/hunks/lines, review, commit, create/switch branches, inspect Activity, recover a previous tip | No network. No destructive cleanup. Detect ongoing operations and route to external completion |
| **G3 daily beta** | Clone, fetch, pull, publish, push, stash, work across worktrees, merge, resolve, abort, amend and recover | Linear fast-forward pull by default. No arbitrary history editing |
| **G4 intended 1.0** | Compare, blame, cherry-pick, revert, rebase linear series, recover tracked discards, manage tags and remotes, use configured signing and tools | No managed hosting account, arbitrary scripts, built-in terminal, mass cleanup or general undo |
| **Later** | Based on observed demand, expand host reviews, history tools, assets, automation and platforms | Each needs its own discovery and safety review |

Deliver each gate as a usable increment. Hide commands for later gates. Once a command ships, show it disabled with a reason when its preconditions fail. The [work packages](05-agent-plan.md) specify dependencies.

## Design system

The [walkthrough](../output/pdf/Arbor-walkthrough.pdf) is a linked storyboard. Its top navigation, outside captions and page arrows belong to the document. The app occupies the inset window. The screens are independent scenarios using fictional data. Changes and Review form a pair, History branches into Push or Rebase, and Rebase leads to Resolve. Activity illustrates a separate amended commit. No repository is modified by the document.

### Window and navigation

- Default content bounds 1,360 × 800 logical points including the unified title/toolbar and status strip. Minimum 900 × 600. Use standard traffic lights, window resize, full screen, native menus, scrollbars, tooltips, text selection, spelling in prose and focus rings. Restore frame within a connected display. Support multiple repositories in separate windows and native tabs. Opening the same checkout raises its existing window unless New Window is explicit.
- Toolbar 59 pt high at reference size. Left to right, sidebar toggle, back/forward, repository picker, branch picker, incoming/outgoing counts, Fetch, Pull, Push, Stash, Find and overflow. Prefer system sizing to pixel-perfect recreation of window chrome. Counts have labels in help and accessibility, e.g. “2 ahead, 0 behind origin/fix/retry-cap as of 10:26”. Unknown is a dash. Show No upstream, Detached at <ID>, Initial branch or Rebase in progress as appropriate.
- Sidebar 215 pt, range 180–320. Changes with unique path count, History, Worktrees, Activity, then collapsible branches, remotes, tags and stashes. Selected destination gets tint and increased weight. A separate checkmark marks the checked-out branch. Footer shows the effective commit identity, click for source and settings. The 32 pt status strip summarizes the last operation or progress at left and fetch age at right. Clicking progress opens Activity. It never steals focus.
- Changes list 305 pt, range 260–480. File rows 48 pt, section headers 36, compact ref rows 34. Composer stays at the bottom, expands upward for body text to 45% of pane height. The two file groups scroll as one with sticky headers. The diff gets all remaining width. History uses a horizontal split, default 2:1 with a 180 pt minimum inspector. Drag, double-click reset or adjust each divider by keyboard in 8 pt increments. Persist per view.
- At widths below 1,150 collapse the sidebar unless the user pinned it. Below 1,050 collapse toolbar labels into labeled overflow starting with Stash, then Pull. Keep repo, current branch, Push and activity reachable. At diff widths below 640 use unified rendering and remember the previous mode. If a pinned pane or enlarged text leaves less than 440 pt for content, present the sidebar as a temporary panel. At heights below 680 keep the subject and commit action visible, body expands on demand. Conflict inputs become tabs if either side would be narrower than 360. Allow horizontal code scrolling.
- Back/forward records repository, route, ref, query, selected OID/path, side, first visible row and focus. Replacing a filter or moving through a list coalesces into one entry. Navigating back never changes Git. If a target disappears, explain and select its surviving parent view. Save no private file contents in navigation history.

### Appearance and component states

Use system text at 14 pt equivalent, medium 14 for selected rows, 20–23 semibold for view titles, 12–13 for metadata and 14 monospaced with 25 pt baseline spacing for code. Respect scaled type and the system accent on standard controls. Use 4/8/12/16/24 pt spacing, 7–10 pt control radii and 1 pt separators. Reserve elevated surfaces for system sheets and popovers. Use outlines from the native symbol set with accessible labels. File status letters remain visible without color.

| Semantic role | Light | Dark | Additional cue |
|---|---|---|---|
| Main canvas / sidebar | `#FFFFFF / #EEF3F4` | `#1A2329 / #202A30` | Split divider |
| Primary / secondary text | `#192B33 / #566873` | `#E9F1F2 / #9DAFB7` | Size and weight |
| Accent / selection | `#106558 / #DAF0E9` | `#79D8BE / #183F3B` | Focus ring or leading bar |
| Addition / tint | `#15613D / #E5F6EA` | `#81D8A4 / #203B32` | Plus and new line number |
| Deletion / tint | `#A13836 / #FFECEB` | `#FF9E98 / #402C31` | Minus and old line number |
| Warning / tint | `#8B5213 / #FFF2D8` | `#EFC787 / #3F3628` | Icon and specific consequence |
| Graph secondary lanes | `#265DAC / #7951AC` | `#94C6FF / #C4ADFF` | Parent IDs and node shapes |

Treat these as visual references for custom views. Standard controls use adaptive semantic colors. Aim for 4.5:1 text contrast and 3:1 controls, focus and meaningful graphics. Validate actual composites under Increase Contrast, Differentiate Without Color, Reduce Transparency and light/dark appearances. Remove motion under Reduce Motion. Highlight moved focus immediately. Never flash a whole diff on refresh. Target 28 pt or larger action hit areas and an equivalent menu for small icons. Every hover affordance also appears on focus.

## Screen contracts

### S01 · Open, clone and create

Library lists pinned and recent local checkouts, disambiguated by parent path, last known branch and last opened time. Show cached facts until an explicit open. First launch uses the same layout with a drop target and three actions. Missing bookmark offers Locate or Forget. Forget only removes the bookmark and window state. No background disk crawl.

1. Open via native folder panel, drag, recent row or app open event. Resolve location, handle missing Git, ask for trust before repository commands, then discover root. For a nested path show the discovered root. A bare repo offers history-only access. An ordinary directory offers an explicit Create flow. Never initialize implicitly.
2. Clone asks for URL, destination, name and optional branch. Display resolved target path, protocol and host without credentials. Require an absent destination and a supported transport. Validate a supplied branch and use the remote default for a blank field. Show phase, transfer amount if available, elapsed time and Stop Operation. Show a percentage only for measured phases. Switch to a [moving indicator](../output/verification/setup-checkout.png) while checking out files. Distinguish cancellation before and [after transfer](../output/verification/setup-checkout-stopped.png). On interruption explain any remaining folder and offer Reveal. Do not erase a partial clone automatically. Keep a [Review Setup](../output/verification/setup-library.png) action in the Library while a Create or Clone is unresolved. Let users compare requested and temporary paths, check the location of a moved folder, reveal a verified location, move between reminders and dismiss a specific reminder once the operation is idle. Dismissal must never grant trust, retry an operation or delete checkout files.
3. Create asks for a new or existing folder and initial branch (Git preference, otherwise main). Prefill the editable initial branch. Require a valid nonempty name for Create and allow a blank branch for Clone. Show syntax feedback while editing and keep the dialog open until text composition ends. Show the exact directory and warn if non-empty or inside another checkout. Never stage existing files automatically. First commit uses the normal composer.
4. Trust sheet shows physical path, linked metadata paths if applicable, and “Git settings and hooks here can run programs on this Mac.” Cancel is default. Offer Trust Once and Trust This Checkout. Provide revocation in Settings. A dubious owner error stays blocked.

### S02 · Changes

When Git reports staged deletions from a populated HEAD but the checkout’s own index is absent, replace both file panes and the composer with [read-only recovery steps](../output/verification/index-missing.png). Hide file counts and sync actions. Keep the draft. The toolbar’s **Index missing** button identifies the checkout, expected index path and HEAD. Offer Show in Finder, Review Setup and Refresh. Keep History accessible. Expire Review even if a restored index lists the same entries. Require another review before submission.

![Changes with a file in both groups](design/changes.png)

A row key includes the path **and** index side. Staged compares HEAD to index. Unstaged compares index to disk. A path with both states appears twice and counts once in the sidebar. Show basename, parent, status and action. Codes are M modified, A added, D deleted, R renamed, C copied, T type change, ? untracked, U unresolved. Display old → new for rename. Pin Conflicts above both groups. Its rows open S07. Never classify an unresolved path as ready.

- Single click or arrows inspect. Space stages or unstages the focused selection in a file list. Shift selects a range, Command toggles rows. Do not mix sides in a batch. Preserve selection by path and side, then next sibling, previous sibling, counterpart, section header. Changing list filtering never stages. With a filter active, replace Stage all with Stage visible (N), show hidden counts, always show the full staged count in the composer.
- File header names the path, comparison endpoints, line counts, mode and Stage file or Unstage file. A mixed path also shows View staged diff or View remaining edits. Hunk header has ranges, disclosure and a side-specific verb. Select changed lines by gutter click, Shift range or keyboard. Count each visible changed line touched by any selection once. Skip context and folded records. Gutter marks take precedence until cleared. Show “Stage 3 Lines” and offer Clear Marks. When a selection spans hunks, disable the general Hunk and Fold commands. Keep each hunk’s own controls available. Cancel a pending preview if the chosen changes differ at approval. Copy text omits gutters and diff prefixes. A stale selection clears with “File changed outside Arbor. Review the new diff.”
- Unified and Split share stable hunk/line IDs and scroll anchors. Pair replacements, use empty counterparts, show intraline emphasis, synchronize vertical scrolling and allow horizontal scroll. Expand context, wrap, find within diff and show whitespace. Ignoring whitespace is display only. Disable partial writes until the canonical patch is visible. For binary, converted, rename, special mode or oversized paths show available metadata and why partial actions are unavailable. See [GIT-03](04-git-contracts.md#git-03--diff-and-index-edits).
- Composer shows summary, optional plain body, advisory character count after 50, identity and effective signing state, staged count and destination. Keep summary one line. Paste multiline text into empty summary splits at first newline and adds remaining text to body with a single undo. Preserve Unicode and input method composition. Enable normal commit only for a nonblank summary, resolved identity, ready repository, staged delta and valid destination. Amend is explicit and shows the outgoing tip and message before editing. Empty changes for a message-only amend are valid.
- Clicking Commit invokes one local commit of the full index. No staged entries means no automatic staging. On success only clear the submitted draft revision, focus remaining edits, announce short ID with Show in History. Failure preserves draft, selection and hook diagnostics with Retry after refresh. Push is separate.

### S03 · Review staged

An [intent-to-add path](../output/verification/intent-to-add.png) appears under Unstaged. The file description, tooltip and accessible status explain that the proposed addition is excluded. After an external writer [stages the empty file](../output/verification/intent-staged.png), expire the open review and any saved review reached with Back. The object ID and number of changed lines can stay identical. Count actual staged files and keep the draft. When commit verification is uncertain, show the Activity number and a selectable observed HEAD when available. Preserve the whole ID on one line. An observed HEAD does not establish which writer created it.

Review N or the keyboard command opens the entire staged patch, ordered by path with sticky file headers and navigation by file. The left list indexes included paths and summarizes excluded paths, including remaining edits in mixed files. The composer stays available. Selection and filters in Changes do not constrain review. Show binary and truncated entries inline. Never say all content has been read. Unstage invalidates the old snapshot and updates totals. If another process changes the index or HEAD, disable Commit and offer Refresh review. A disk-only edit updates exclusions while keeping an identical staged tree valid. Escape returns to the prior file and side. Review is optional.

### S04 · History, refs, compare and blame

![Dark history graph and commit details](design/history.png)

- Default graph scope is all local and remote branches plus tags and HEAD. Allow Current branch and Selected ref, hide remote labels separately and indicate shallow boundaries. Columns show topology, refs, subject, author, abbreviated unique ID and time. Full dates and time zone on demand. The inspector shows parents in order, author/committer when different, message, file stats and patch. For a merge default to parent 1 with an explicit parent chooser. For a root compare against an empty tree.
- Clicking a ref reveals its tip. Return opens details. Switch Branch is a distinct command. Creating a branch needs name and start ID, with explicit Switch after creation. Show the worktree if already checked out. Rename local branch preserves tracking. Delete only merged, non-current, unoccupied local branches with confirmation. Tag actions support local lightweight or annotated creation, inspect and confirmed deletion. Publish tags separately. Remotes support add, rename, edit fetch/push URLs, test via user-initiated contact and remove after affected tracking refs are listed.
- Search accepts free text and explicit author, ID, date range and path fields. Terms combine by AND. Treat user content literally. Filtered results use a list with Reveal in graph, avoiding invented edges. Two selected commits enable Compare. Label left and right, allow swap, offer Direct (A to B) or Since fork (merge base to B). Explain missing or ambiguous bases. File history follows a single rename when Git supports it. Blame shows commit, author, date and line, with jump to commit and parent. Back restores file, line and scroll.

### S05 · Network, integration and push

Fetch shows remote and updates tracking information. Pull shows upstream and fetches before calculating choices. Fast-forward only is the default. If diverged show incoming and outgoing counts with Compare, Merge, Rebase when available, or Cancel. Never automatically merge after a failed fast-forward. Merge shows target **into** current, local changes, likely conflicts if checked and recovery scope. A forecast is advisory.

Push shows source, destination name, sanitized effective URL, exact outgoing list or boundary, last observed remote ID and whether tracking will be set. No upstream opens Publish with explicit target. A changed destination invalidates confirmation. Normal push never escalates to force on rejection. A separate advanced Replace remote tip action requires fresh inspection, expected remote ID, displaced commit list and typed full branch name. Disable on protected or unknown destinations under the policy in GIT-06. A network timeout after sending means unknown outcome. Offer Verify remote before any retry.

### S06 · Rebase plan

For a clean linear topic select the exact new base. Present oldest first with full subject, original ID, action and accessible Move Up/Down. Support Pick, Reword, Squash, Fixup and Drop. Show message editors for Reword and combined commits. Draw predicted survivors, flag changed IDs, drops and known published refs. Invalid plans disable Start with a row-level reason. Include backup expiry. Recompute on source or target changes. No implied push. Closing before Start cancels the plan and asks first if it was edited. Refresh keeps it. Closing mid-operation keeps a resumable status route.

### S07 · Resolve and resume

![Rebase paused with named revisions and editable result](design/resolve.png)

Pin operation, progress, file count, Abort and relevant next action above content. List unresolved paths when multiple. Label the two inputs from the operation, including IDs. On rebase use New base plus earlier replayed commits and Replayed commit. Common base is a separate read-only view. The result below is editable. A proposed line is unresolved until explicitly accepted.

1. Navigate regions. Take left, right, both in selected order, or edit manually. Accept this region records a choice in memory. Show next unresolved region and count. Support text undo. Keep disk unchanged while drafting.
2. Save and stage is per file, available when all regions have decisions. Recheck disk and stages, show residual marker warning, back up the old file, write, stage and verify. External edits offer Reload or Save draft elsewhere. Keep a failed stage visible as “Saved on disk, still unresolved”.
3. Binary and delete/modify conflicts offer named whole versions or explicit deletion. Unsupported rename/directory, custom merge and submodule cases provide paths and external resolution, Refresh, and a verified stage step. Do not pretend they are ordinary text.
4. Continue requires no unmerged entries and a compatible operation. Show the exact next action, including a merge commit message if needed. Repeat conflicts stay in this flow. Abort previews effects on entered resolutions and warns about externally started work. A failed abort retains operation state, diagnostics and an editor/terminal escape. Stash application conflicts have no rebase-style Continue.

### S08 · Activity and recovery

Chronological list by checkout, expandable to sibling operations. Each item has verb, target, time, outcome, before/after IDs, local vs remote effects, scrubbed details, backup scope and expiry. Activity describes Arbor actions. Reflog shows Git ref movements from all tools. Do not invent attribution. Recover into a new branch at an earlier ID without changing checkout. Offer guarded Undo last local commit only when eligibility is verified. Stale context removes Undo and explains why. Tracked discard shows exact file and backup before confirmation, with Restore copy available even after another edit. Never imply remote rollback.

### S09 · Worktrees, stashes and settings

Worktrees lists path, branch or detached ID, current/locked/prunable markers, dirty and staged counts with observation age. Show Unknown for untrusted or unavailable locations. Open raises or creates its own window. Add chooses empty new path and existing eligible branch or new branch from an ID. Lock and unlock are explicit. Remove requires a clean, unlocked, non-primary checkout without extra files, plus a path confirmation. Branch deletion is separate. Show where a conflicting branch is in use.

Stashes are shared. List message, base, timestamp and stable ID. Inspect the patch, choose tracked only or include untracked for Save, preview affected paths. Apply keeps the entry by default. Offer restore index as an explicit option. Confirm Drop separately. For conflicts show the retained source. No automatic stash on switch.

If the index contains an assume-unchanged entry, Git may omit local edits. Suppress the clean-state claim when no paths are listed. Explain the risk, show an example path and how to inspect other flags, and disable Save Stash in the toolbar, menu, palette and Stashes panel. Permit unrelated file actions. In the Save review, label each file subject to Git conversion that needs a local Recovery copy. Describe where its original bytes will be kept before requesting approval.

Settings groups are General (appearance, text, reopening), Git (executable, resolved version, identity source, signing, fetch policy), Tools (editor, merge app), Privacy (trusted paths, draft persistence, recovery storage, clear history). Defaults are System appearance, manual fetch, no telemetry, configured Git identity/signing, restoration only for trusted paths. Distinguish repository and global settings. Require scope and before/after preview for any config write.

## Keyboard, accessibility and exception states

| Shortcut or input | Scope and effect |
|---|---|
| ⌘O / ⇧⌘O / ⌘, | Open folder / library / Settings |
| ⌘1, ⌘2, ⌘3, ⌘4 | Changes, History, Worktrees, Activity |
| ⌘K / ⌘F / ⌘R | Search available commands / find in focused view / refresh local state |
| ⌘[ and ⌘] | Navigation back and forward outside text fields |
| Tab / ⇧Tab / F6 | Move focus, reverse, cycle major panes with keyboard navigation enabled |
| Space / Return | Stage toggle in a file list / inspect selected object. Return does not switch refs |
| ⌥↑ / ⌥↓ | Previous / next hunk or conflict when browsing |
| ⌘L | Collapse or expand the focused hunk in Changes |
| ⌥⌘I | Describe the main diff line at the caret, including file, side, coordinates and any marks |
| ⇧ with arrows / Space in gutter | Extend line range / toggle current changed line |
| ⇧⌘R / ⌘Return | Review staged / commit only in composer or Review with eligible state |
| ⌘Z / ⇧⌘Z | Text undo/redo with editing focus. Git recovery uses a named command |
| Escape | Dismiss top presentation, clear transient selection, then return to the caller |

Menus and palette share command IDs, names, shortcuts, predicates, disabled explanations and confirmation policy. Menu groups are Arbor, File, Edit, View, Repository, Branch, Commit, Window and Help. Keep OS-reserved shortcuts and text editing intact. Respect marked text. Keyboard and pointer paths must be equivalent. VoiceOver order follows toolbar, source list, task list, detail, composer, status. Expose a readable summary and actions per row, old/new numbers and addition/deletion per diff line, and parents per graph node. Group progress updates and announce completion once. A custom graph must have an equivalent navigable table.

| Condition | Feedback | Next action |
|---|---|---|
| Initial scan exceeds 150 ms | Stable window, labeled progress, counts unknown | Cancel read or switch window |
| Clean, staged-only or filter empty | “Working tree clean”, “Ready to commit” or “No paths match” respectively | History, review or clear filter |
| Missing Git, unsupported feature or missing object | Exact capability, selected executable or absent object | Choose Git, inspect available data, or explicitly fetch |
| External edit or lock | Keep last good content with stale label. Disable affected actions | Refresh and retry after lock owner finishes |
| Hook, signing or auth failure | Identify failing step without secrets. Keep drafts | View scrubbed details, fix setup, retry intentionally |
| Offline, canceled transfer or late result | Local views remain usable. Mark remote state stale or unknown | Verify when connected |
| Detached HEAD, in-progress external operation or busy worktree | Persistent contextual banner | Create branch, resume compatible operation or open owning checkout |
| Heavy/binary file or unsupported encoding | Size, mode, path, reason and safe actions | Inspect metadata, open externally, whole-file action if safe |
| Recovery unavailable or disk full | Explain missing protection before any destructive step | Free space, save copy or cancel |

Use plain verbs with the affected object. Destructive sheets default to Cancel. Provide a path out of every state without deleting locks, relaxing trust or clearing a draft.
