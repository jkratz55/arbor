# 01 · Desktop Git clients and the opportunity for Arbor

Research snapshot · 27 December 2026 UTC · [Guide](README.md)

## Decision brief

Build the daily Git loop around a precise answer to **“What will my next commit contain?”** Keep History one switch away. Offer a single review of the staged snapshot, explain a risky action before execution, and show what can still be recovered afterward. Preserve the same working tree, index and refs a terminal or IDE sees.

A native client alone would have a weak claim to differentiation. Gitfox already advertises AppKit, Fork offers an extensive desktop workflow for a one-time purchase, and Sourcetree is free. Tower sets a high bar for recovery and GitKraken for graph navigation. Our hypothesis is that a developer who alternates between a terminal, editor and GUI will choose Arbor for the combination of a precise index, fast inspection and credible recovery. Test this before funding a hosted collaboration product.

### Method and limits

Compared nine desktop products selected for mainstream workflow coverage, advanced Git operations or a distinctive interaction model. Used vendor feature catalogs, illustrated manuals, release histories, pricing pages and public issue discussions. Links next to each profile are the evidence for its column in the inventory below. This is a desk study. Layout descriptions use published walkthroughs and screenshot descriptions. No timed trials, installed-client comparisons, user interviews, market-share estimates or code audits were performed. The trade-offs and proposals are design judgments.

The unit of comparison is a **user task**. A check for PR management, for example, does not imply equal inline review, checks or merge permissions on every host. The inventory covers documented feature families and significant variants. A blank in the documentation leaves a capability open. Platform, edition and build differences matter. Some older help pages still describe earlier layouts. Recheck commercial terms before any purchasing decision.

## Positioning and interaction models

| Client | Desktop / access model | Main unit of work | Strongest benchmark for Arbor |
|---|---|---|---|
| Tower | Mac, Windows · annual Basic, Pro, Enterprise · trial then read-only | Selected sidebar object | Recovery, conflict preview and branch lifecycle |
| Sourcetree | Mac, Windows · free · Windows enterprise deployment | File Status or Log / History | Explicit staging areas and familiar Git operations |
| GitKraken Desktop | Mac, Windows, Linux · free Community for public work, paid private remotes | Graph node including work in progress | Topology, integrated PRs, worktrees |
| Fork | Mac, Windows · evaluation and one-time license | Repository tab plus selected change or commit | Dense expert workflows and keyboard access |
| GitHub Desktop | Mac, Windows officially · free, open source | Change inclusion and publishing | First successful commit, contextual next action |
| SmartGit | Mac, Windows, Linux · qualifying free noncommercial license and paid options | Configurable window and workflow | Three-way resolution, history scope |
| GitButler | Mac, Windows, Linux · Desktop page advertises open beta | Change assigned to a branch or stack | Parallel tasks and snapshot history |
| GitUp | Mac · public source project | Live graph itself | Direct manipulation and recovery |
| Gitfox | Mac · trial, per-user license | Selected comparison | Native diff, blame and keyboard affordances |

Commercial models are more stable comparison points than converted prices. For example, Fork’s landing and checkout pages display slightly different dollar amounts. GitButler’s [licensing explainer](https://docs.gitbutler.com/community/open-source) uses Fair Source while its [site](https://gitbutler.com/) uses open-source language. No licensing conclusion or recommendation to reuse their code follows from this survey.

### T · Tower

- **Interaction.** Services manages accounts. Repositories organizes local bookmarks. Inside a repository the sidebar routes to work, history and reviews, with back/forward navigation and remote activity feedback. Working Copy places the editor above a file list, with two status positions for index and disk. A ruler selects lines in the diff. [Interface guide](https://www.git-tower.com/help/guides/first-steps/tower-overview/mac) · [Working Copy with annotated screenshot](https://www.git-tower.com/help/guides/working-copy/overview/mac)
- **Depth.** Partial stashes and snapshots, profiles, SSH/GPG, LFS, git-svn, worktrees, submodules, reflog, file history, blame, comparisons, drag operations, workflows and branch cleanup. Pro includes stacks and Graphite features. PRs separate conversation, commits and aggregate changes. Azure DevOps comments have a documented restriction. [Feature catalog](https://www.git-tower.com/features/all-features) · [PR detail](https://www.git-tower.com/help/guides/pull-requests/working-with-prs/mac) · [Plans](https://www.git-tower.com/pricing)
- **Risk and transfer.** Conflict forecasts, a guided resolution path and broad undo give people a reason to try advanced operations. Two adjacent status glyphs still demand interpretation. Give both states names, keep back navigation separate from undo, and disclose recovery scope. [Conflicts](https://www.git-tower.com/help/guides/branches-and-tags/merge-conflicts/mac) · [Undo examples](https://www.git-tower.com/help/guides/faq-and-tips/undoing-things/mac)

### S · Sourcetree

- **Interaction.** File Status moves items between staged and unstaged lists. History distinguishes browsing a ref from checking it out. Its graph can narrow to the current branch, change ordering and show remote refs. Selecting a commit reveals parents, metadata, paths and patch. [File Status](https://support.atlassian.com/sourcetree/kb/viewing-file-status-of-a-repository/) · [Annotated History](https://support.atlassian.com/sourcetree/kb/viewing-log-history-of-a-repository/)
- **Depth.** Hunk and line actions, stash, cherry-pick, local search, interactive rebase, Git-flow, LFS, submodules, remote browsing, Bitbucket, Git and Mercurial. Choice of embedded or system Git. Central deployment on Windows. [Product and screenshots](https://www.sourcetreeapp.com/) · [Git choice](https://support.atlassian.com/sourcetree/kb/using-embedded-git-or-system-git-in-sourcetree/) · [Deployment](https://www.sourcetreeapp.com/enterprise/)
- **Risk and transfer.** Moving rows can disorient keyboard users. Anchor by path and preserve scroll through refresh. The Windows 3.4.33 notes include fixes for lost selection after fetch, tracking destinations and repository trust. Atlassian also flags untracked floods and repeated filesystem refresh. These make good regression cases. [Windows release history](https://product-downloads.atlassian.com/software/sourcetree/windows/ga/ReleaseNotes_3.4.33.html) · [Performance troubleshooting](https://support.atlassian.com/sourcetree/kb/troubleshooting-performance-problems-in-sourcetree/)

### K · GitKraken Desktop

- **Interaction.** Refs or agents occupy the left panel. The central graph includes a work-in-progress node. The commit panel changes from details to staging and composition on that node. Toolbar variants expose pull policies, undo/redo, stash and pop. The command palette and collapsible panes help at high density. The built-in merge output editor requires a paid license. [Merge editor](https://help.gitkraken.com/gitkraken-desktop/branching-and-merging/) [Interface diagram and controls](https://help.gitkraken.com/gitkraken-desktop/interface/) · [Staging](https://help.gitkraken.com/gitkraken-desktop/staging/)
- **Depth.** Inline, hunk and split diffs, word highlighting, minimap, external tools, blame, interactive rebase, worktrees, agent sessions, PRs, issues and cross-repository Launchpad. The [extensions catalog](https://help.gitkraken.com/gitkraken-desktop/desktop-git-workflows-and-extensions/) also covers Gitflow, GPG and SSH signing, LFS and GitHub Actions. [Submodule handling](https://help.gitkraken.com/gitkraken-desktop/submodules/) is separate. PR creation spans GitHub, GitLab, Bitbucket and Azure DevOps. Review surfaces vary, including browser handoff. [Diff tools](https://help.gitkraken.com/gitkraken-desktop/diff/) · [Rebase](https://help.gitkraken.com/gitkraken-desktop/interactive-rebase/) · [Worktrees](https://help.gitkraken.com/gitkraken-desktop/worktrees/) · [PR matrix](https://help.gitkraken.com/gitkraken-desktop/pull-requests/) · [Launchpad](https://help.gitkraken.com/gitkraken-desktop/gitkraken-launchpad/)
- **Risk and transfer.** Always seeing topology gives context but consumes width while reviewing code. Keep a graph-centric History and let Changes use that width for text. Undo depends on the last supported action and remote effects can persist. Surface those conditions before acting. [Undo limits](https://help.gitkraken.com/gitkraken-desktop/undo-and-redo/) · [Merges](https://help.gitkraken.com/gitkraken-desktop/branching-and-merging/) · [Platforms](https://help.gitkraken.com/gitkraken-desktop/faq/) · [Plans](https://www.gitkraken.com/pricing)

### F · Fork

- **Interaction.** Commit list, local changes, side-by-side inspection, repository manager and statistics give each task a focused surface. Quick Launch provides a keyboard path into the toolset. Tabs and worktree labels are particularly relevant when folders share names. [Mac and Windows gallery](https://git-fork.com/) · [Quick Launch](https://www.git-fork.com/blog/posts/quick-launch/) · [License](https://git-fork.com/buy)
- **Depth.** Merge helper and resolver, visual rebase, image comparison, GitHub notifications, partial staging, lost commits, custom commands, Git-flow, LFS locks, file history, submodules and worktrees. Mac 2.73 adds a vertical commit list, SHA-256 repository support and fetch coalescing across tabs. Keep platform-specific examples qualified. [Mac release history](https://git-fork.com/releasenotes) · [Windows release history](https://git-fork.com/releasenoteswin)
- **Risk and transfer.** Expert commands are hard to find when confined to menus. Make palette and menu entries share capability checks. Test multi-window fetch and linked worktrees early.

### D · GitHub Desktop

- **Interaction.** Repository, branch and next remote action lead the window. Changes and History use the same sidebar slot. Inclusion checkboxes and a bottom composer support a short first-run flow. A tutorial repository and editor handoff reduce the need for setup knowledge. A [worktree picker](https://docs.github.com/en/desktop/making-changes-in-a-branch/managing-worktrees-in-github-desktop) appears after adding a linked checkout. [Illustrated onboarding](https://docs.github.com/en/desktop/overview/creating-your-first-repository-using-github-desktop) · [Commit and review](https://docs.github.com/en/desktop/making-changes-in-a-branch/committing-and-reviewing-changes-to-your-project-in-github-desktop)
- **Depth.** Diff review, publishing, co-authors, ruleset warnings, PR handoff, drag cherry-pick, squash, reorder, amend, revert, constrained reset and undo. Its documented stash flow holds one set at a time. The app also offers [pull with rebase](https://docs.github.com/en/desktop/working-with-your-remote-repository-on-github-or-github-enterprise/syncing-your-branch-in-github-desktop), [LFS after CLI setup](https://docs.github.com/en/desktop/configuring-and-customizing-github-desktop/about-git-large-file-storage-and-github-desktop) and image comparison discussed in [this issue](https://github.com/desktop/desktop/issues/19385). The project describes its Electron implementation. Borrow interaction lessons only. [Product](https://desktop.github.com/) · [History tools](https://docs.github.com/en/desktop/managing-commits/options-for-managing-commits-in-github-desktop) · [Stash limit](https://docs.github.com/en/desktop/making-changes-in-a-branch/stashing-changes-in-github-desktop) · [Platform and stack](https://github.com/desktop/desktop) · [Getting started](https://docs.github.com/en/desktop/overview/getting-started-with-github-desktop)
- **Risk and transfer.** People may equate a checked file with a staged blob. Public requests for [index interoperability](https://github.com/desktop/desktop/issues/12668) and [one combined preview](https://github.com/desktop/desktop/issues/18184) describe concrete tasks. These are qualitative reports, with no inference about current bugs or prevalence. Adopt an optional staged review that stays valid only while the index matches.

### M · SmartGit

- **Interaction.** Standard offers Local Files and History layouts with recent vs all refs, graph controls and search. Log and Working Tree are alternative windows. The [Index Editor](https://docs.smartgit.dev/latest/manual/gui/stage-unstage-index-editor) exposes three versions for partial staging, with a mixed path in both groups. [Worktree badges](https://docs.smartgit.dev/latest/manual/gui/repository/worktrees) identify branches checked out elsewhere. The conflict solver brackets an editable result with the two input versions and permits base inspection. [Standard window](https://docs.smartgit.dev/latest/manual/gui/standard-window) · [Conflict solver](https://docs.smartgit.dev/latest/manual/gui/branch/conflict-solver)
- **Depth and transfer.** Splitting, squashing, reordering, feature and Git-flow strategies, GitHub/GitLab reviews, LFS and external tools. Offer graph scope choices and explicit three-way resolution, but avoid forcing new users to choose a window model before opening a repository. [Feature tour](https://www.smartgit.dev/features/) · [Downloads](https://www.smartgit.dev/download/) · [Licensing](https://www.smartgit.dev/pricing/)

### B · GitButler

- **Interaction.** Pick a target, distribute changes among parallel or stacked branches in one working directory, apply or remove stacks, drag changes between commits and update from upstream. A special workspace branch represents combined work. [Desktop model](https://docs.gitbutler.com/overview) · [Illustrated tutorial](https://docs.gitbutler.com/guide) · [PR stacks](https://docs.gitbutler.com/features/branch-management/stacked-branches)
- **Depth and transfer.** Operations history records project snapshots in the object database, including uncommitted and conflict state. This is useful for splitting interleaved tasks, with a new model to learn. Start with conventional Git worktrees and a smaller recovery promise. Keep assignment and agent orchestration out of the initial critical path. [Operations history](https://docs.gitbutler.com/features/timeline) · [Desktop offer](https://gitbutler.com/client) · [Platforms](https://gitbutler.com/downloads)

### U · GitUp and X · Gitfox

- **GitUp.** A live repository map, quick inspection, keyboard operations, splitting, fixup, reordering, cherry-pick, search through diff content, snapshots, reflog and undo/redo turn history into a manipulable surface. Graph actions deserve a keyboard equivalent and a preview of the resulting topology. Vendor speed claims need independent tests. [Live map tour](https://gitup.co/) · [Project](https://github.com/git-up/GitUp)
- **Gitfox.** Swift/AppKit, multiple diff layouts, word highlighting, whitespace options, blame jump, image comparison, selected-line staging, quick actions, hunk resolution, snapshots, signing, identity switching, bisect, LFS, issue insertion, AI messages, service accounts and external tools. This raises the native quality bar. Combine text selection, contextual commands and standard menu behavior in the first prototype. [Native design, features and licensing](https://www.gitfox.app/)

## Feature inventory by workflow

**Column key** · T Tower · S Sourcetree · K GitKraken Desktop · F Fork · D GitHub Desktop · M SmartGit · B GitButler · U GitUp · X Gitfox

Each cell reports a documented example, sometimes a narrower subset of the row. **·** means unverified in this study. **Later** means beyond the proposed first public release. The last column is a product decision. The profiles supply direct sources. There is no implied parity across paid tiers or operating systems.

| Capability | T | S | K | F | D | M | B | U | X | Arbor |
|---|---|---|---|---|---|---|---|---|---|---|
| Find and open | folders | bookmarks | workspaces | manager | picker | tabs | projects | · | accounts | recent, pin, search |
| Initialize or clone | both | clone | clone | clone | both | clone | import | · | clone | both |
| Branch navigation | pins | sidebar | left tree | tabs | picker | recent | lanes | map | quick actions | browse, switch separately |
| Remote state | ahead/behind | counts | graph | counts | next action | graph | target | map | notifications | counts and age |
| Commit scope | paired status | two lists | WIP | lists | include | index | assign | · | staging | two lists + review |
| Partial changes | line | line | line | line | selection | hunk/editor | move changes | split commit | line | file, hunk, line |
| Ignore or discard | discard | discard | both | reset | discard | · | · | · | · | discard with backup, ignore later |
| Rich patch | syntax | patch | word/split | split | split | compare | patch | inspect | word/split | unified and split |
| Image comparison | · | · | · | yes | images | · | · | · | yes | later |
| External comparison or editor | diff | merge | diff | tools | editor | merge | · | · | both | editor and merge |
| Author assistance | profiles | · | co-author | · | co-author | spellcheck | AI | · | profiles | resolved identity |
| Commit signing | SSH/GPG | · | SSH/GPG | GPG | rules | · | · | · | SSH/GPG | configured Git |
| Hooks | skip option | · | hooks | · | · | · | · | · | · | honor, show failure |
| Stash | partial | yes | pop | patch | one set | view | per branch | · | selected | list, save, apply |
| Multiple work areas | worktrees | · | worktrees | worktrees | worktrees | worktrees | parallel | · | · | linked worktrees |
| Graph / log | layouts | scopes | WIP graph | layouts | list | compact | stacks | map | graph | virtualized graph |
| Search | log | log/files | palette | launch | · | author/SHA | · | diff | content | refs, message, author, path, ID |
| File evolution | blame | · | blame | blame | history | · | · | · | blame | history and blame |
| Compare revisions | branches | commits | refs | diff | branch | commits | upstream | map | refs | direct or merge base |
| Merge conflict | wizard | merge tool | editor | resolver | guidance | 3-way | per commit | · | hunk | named sides + result |
| Rewrite | interactive | interactive | interactive | interactive | reorder | split | drag | edit/split | interactive | linear interactive |
| Transfer or reverse | pick/revert | pick | pick | both | both | · | move | pick | · | pick, revert |
| Recovery | undo/reflog | · | conditional | reflog | undo rules | reflog | snapshots | snapshots | snapshots | guarded local only |
| Integration strategy | sync/lease | pull | policy menu | fetch | publish | flow | stack update | merge | fetch | separate fetch, pull, push |
| Managed workflows | Graphite | Git-flow | Gitflow, PR stacks | Git-flow | · | feature flow | stacks | · | Git-flow | later |
| Large assets | LFS | LFS | LFS | LFS locks | LFS | LFS | · | · | LFS | detect, delegate |
| Nested repositories | manage | submodules | manage | status | · | [manage](https://docs.smartgit.dev/latest/manual/gui/repository/submodules) | · | · | · | inspect, open |
| Hosted collaboration | PRs | Bitbucket | PRs/issues | GitHub | GitHub | GH/GL | PR stacks | · | issues | later |
| Automation | CLI skill | custom actions | agents | scripts | editor | agents | agents | keys | AI, CLI | later |
| Enterprise | SSO | MSI | on-prem | · | rulesets | licensing | · | · | teams | later |

Additional task evidence · [GitKraken hooks](https://help.gitkraken.com/gitkraken-desktop/githooks/) · [LFS](https://help.gitkraken.com/gitkraken-desktop/git-lfs/) · [repositories](https://help.gitkraken.com/gitkraken-desktop/desktop-working-with-repositories/) · [GitHub history](https://docs.github.com/en/desktop/making-changes-in-a-branch/viewing-the-branch-history-in-github-desktop) · [Sourcetree branch management](https://support.atlassian.com/sourcetree/kb/branch-management/) · [Sourcetree Git settings](https://support.atlassian.com/sourcetree/kb/using-embedded-git-or-system-git-in-sourcetree/)

## Findings translated to design decisions

| ID | Evidence and tension | Decision | What could disprove it |
|---|---|---|---|
| R1 | T/S/K/M expose staging. D shows easy inclusion but people report cross-tool ambiguity. | A path may appear twice. Review reads the complete index, including filtered-out rows. | People still predict the wrong contents in a mixed file. |
| R2 | K/U keep ancestry central. T/D devote space to current work. | Separate Changes and History, keep location, navigation stack and selection. | People lose the branch or cannot return to their diff. |
| R3 | T/K/B/U vary greatly in what undo covers. | Show an operation receipt with a specific safe next action. Distinguish local recovery from remote effects. | Users expect to undo a push, or cannot recover an amended tip. |
| R4 | M/F/T offer conflict tools. Git changes side semantics across operations. | Label revisions by source and action, show base and result, require explicit staging. | A rebase participant keeps the wrong side. |
| R5 | F/K/T/D/M support worktrees. B changes the workspace model. | Standard worktrees, shared refs, isolated drafts and one mutation queue per shared repository. | Switching tasks still requires stashing or loses a draft. |
| R6 | S reports refresh and trust problems. F has addressed duplicate fetch. | Gate Git execution, debounce events, match responses to generations, retain selection. | Editor churn causes flicker, wrong selection or unexpected Git execution. |
| R7 | X/F make expertise accessible through shortcuts. D reduces setup. | One menu and palette command registry, direct Open and Clone, no Arbor account. | A new user cannot commit or an expert must use a mouse. |
| R8 | K/T/M have extensive provider features with per-host differences. | Start with Git transports. Validate demand before adding provider credentials or collaboration. | Users leave primarily because they cannot review PRs inside Arbor. |

## Validation before broadening scope

Recruit eight developers for a formative test, split between daily terminal/IDE switchers and GUI-first developers. Record prior client, repo size and assistive technology. Use the same synthetic repository in Arbor and each participant’s usual client. Alternate tool order and equivalent task variants. Ask participants to predict consequences before clicking. Collect time, wrong predictions, help requests, canceled actions and post-task confidence. Avoid gathering their code.

1. Stage just the retry fix while leaving a logging edit in the same path. Stage another path in a terminal. Identify every change that will ship, then commit.
2. Follow a merge to its second parent, inspect a file, return to the original draft and identify the active upstream.
3. Resolve a rebase where the target and replayed commit touch the same line. Explain the result and show how to stop.
4. Find a pre-amend commit after an intervening terminal commit. Recover it without changing the current branch. Explain why the last push is still remote.
5. Switch to a sibling worktree, encounter a rejected push and choose the next safe action.

Advance to the next iteration if at least seven of eight complete tasks 1 and 2 unaided, all eight predict commit membership and remote effects correctly before execution, and nobody loses edits. Any wrong-side resolution or unexpected write gets a design review and a repeat test. Treat feedback from this sample as directional. It cannot establish a market-wide preference.
