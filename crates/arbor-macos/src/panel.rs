//! Shared native list and inspector for local records and planned operations.
use super::*;
use arbor_app::{
    Slot,
    operations::{Action, ActivityLog},
};
use arbor_domain::{Head, Oid, Operation, display_bytes, rebase::Series};
use objc2_foundation::NSDate;

const SCOPE: isize = 120;
const LOG: isize = 121;
const BRANCH_FROM: isize = 122;
const SAVE_COPY: isize = 123;
const RESTORE_STASH: isize = 176;
const UNDO_ENTRY: isize = 124;
pub const MOVE_UP: isize = 125;
pub const MOVE_DOWN: isize = 126;
pub const EDIT_STEP: isize = 127;
pub const START: isize = 128;
pub const RESTORE: isize = 129;

pub enum Mode {
    Paths(FilePicker),
    Trace(arbor_domain::history::TracePage, Vec<Oid>),
    Journal(ActivityLog, bool),
    /// With what is known about the remotes, if there are any.
    Replay(Series, Option<arbor_app::operations::RemoteEvidence>),
    Results(arbor_app::replay::Replay, bool),
    Modules {
        parent: Arc<Snapshot>,
        paths: Vec<arbor_domain::RepoPath>,
        open: Option<PathBuf>,
    },
    Worktrees(Vec<arbor_app::operations::Tree>),
    Stashes(Vec<arbor_app::operations::Stash>, bool),
}

pub struct Panel {
    pub mode: Mode,
    pub list: List,
    pub heading: Retained<NSTextField>,
    pub info: Retained<NSTextField>,
    pub detail: Retained<NSTextView>,
    pub controls: Vec<Retained<NSButton>>,
    pub footer: Retained<NSTextField>,
    pub selected: isize,
    pub stale: bool,
    /// Requested worktree scope while refreshing status, then the journal.
    pub(super) refreshing_activity: Option<bool>,
    /// The footer to put back after a refresh that found no change.
    pub(super) note: Option<Retained<NSString>>,
}

fn eligible(s: &Snapshot, log: &ActivityLog) -> Option<i64> {
    let entry = log.entries.iter().find(|e| !e.sibling)?;
    let Head::Attached(name, tip) = s.status.head.as_ref()? else {
        return None;
    };
    (entry.title == "Commit"
        && !entry.unfinished
        && entry.phase == "Applied"
        && entry.branch.as_ref() == Some(name)
        && entry.after.as_ref() == Some(tip)
        && entry.before.is_some()
        && entry.before == log.undo_parent)
        .then_some(entry.id)
}

fn unresolved_here(entry: &arbor_app::operations::Entry) -> bool {
    !entry.sibling
        && entry.sent.is_none()
        && matches!(entry.phase.as_str(), "Uncertain" | "Interrupted")
}

fn index_change(entry: &arbor_app::operations::Entry) -> bool {
    matches!(
        entry.title.as_str(),
        "Stage changes" | "Unstage changes" | "Update selected index entries" | "Resolve conflict"
    )
}

fn checkout_check(s: &Snapshot, entry: &arbor_app::operations::Entry, stale: bool) -> String {
    if stale {
        return "\n\nCheckout check unavailable\nRefresh and reopen Activity to check this worktree.".into();
    }
    let head = s.status.head.as_ref();
    let tip = head.and_then(Head::oid);
    let branch = head.map_or_else(|| "Unknown branch".into(), Head::label);
    let state = match s.operation {
        Operation::Idle => "No operation in progress",
        Operation::Merge => "Merge in progress",
        Operation::Rebase => "Rebase in progress",
        Operation::CherryPick => "Cherry-pick in progress",
        Operation::Revert => "Revert in progress",
        Operation::Bisect => "Bisect in progress",
        Operation::Apply => "Apply in progress",
        Operation::Unmerged => "Unmerged index",
        Operation::MissingIndex => "Missing Git index · Read-only",
        Operation::Unknown => "Unknown Git state",
    };
    let count = |side| s.status.changes.iter().filter(|c| c.side == side).count();
    let relation = match (tip, entry.before.as_ref(), entry.after.as_ref()) {
        (Some(now), _, Some(after)) if now == after => "HEAD matches the recorded observation.",
        (Some(_), _, Some(_)) => "HEAD differs from the recorded observation.",
        (Some(now), Some(before), None) if now == before => "HEAD matches the original tip.",
        (Some(_), Some(_), None) => "HEAD differs from the original tip.",
        _ => "No comparable HEAD was recorded.",
    };
    let guidance = if entry.title == "Resolve conflict" {
        "Arbor saves the working file and index separately. Inspect Changes for conflicts and staged edits. Check Recovery for a file backup before retrying."
    } else if index_change(entry) {
        "Staging leaves HEAD unchanged. These counts cannot confirm which edits were staged. Compare Staged and Unstaged in Changes, then use Review Staged to check the entire index."
    } else {
        "This check cannot establish which changes the action made. Check the reflog and files before retrying."
    };
    format!(
        "\n\nCheckout at last check    ·    {branch}\n{}\n{relation}\n\n{state}\n{} staged    ·    {} unstaged    ·    {} conflicts\n\n{guidance}",
        tip.map_or("No commit", Oid::full),
        count(arbor_domain::Side::Staged),
        count(arbor_domain::Side::Unstaged),
        count(arbor_domain::Side::Conflict)
    )
}

pub fn timestamp(seconds: i64) -> String {
    NSDate::dateWithTimeIntervalSince1970(seconds as f64)
        .description()
        .to_string()
}

fn approve_undo(parent: &Oid) -> bool {
    ask(
        "Undo last commit?",
        &format!(
            "Move this local branch to {} and leave changes staged. Arbor can check only local evidence of publication. The recovery ref may be exported by mirror pushes.",
            parent.short()
        ),
        &["Cancel", "Undo Commit"],
    ) == 1
}

impl Panel {
    pub fn mount(
        v: &NSView,
        mode: Mode,
        title: &str,
        summary: &str,
        labels: &[(&str, isize)],
    ) -> Self {
        let size = v.bounds().size;
        let (w, h) = (size.width, size.height);
        fill(v, &NSColor::windowBackgroundColor());
        let back = button(v, " Back", rect(87., h - 46., 83., 32.), TOP, BACK);
        symbol(&back, "chevron.backward");
        let journal = matches!(mode, Mode::Journal(..));
        let trailing = if journal { 142. } else { 22. };
        label(
            v,
            title,
            rect(184., h - 45., w - 184. - trailing, 28.),
            WIDE | TOP,
            17.,
            true,
        );
        if journal {
            let refresh = button(
                v,
                " Refresh",
                rect(w - 132., h - 46., 112., 32.),
                TOP | RIGHT,
                REFRESH,
            );
            symbol(&refresh, "arrow.clockwise");
            refresh.setToolTip(Some(ns_string!("Refresh Activity (⌘R)")));
        }
        let bar = view(rect(0., h - 107., w, 48.));
        place(v, &bar, bar.frame(), WIDE | TOP);
        fill(
            &bar,
            &NSColor::systemTealColor().colorWithAlphaComponent(0.10),
        );
        if let Mode::Paths(picker) = &mode {
            place(
                &bar,
                &picker.filter,
                rect(18., 9., (w * 0.42).floor() - 30., 30.),
                TOP,
            );
            label(
                &bar,
                summary,
                rect(
                    (w * 0.42).floor() + 14.,
                    12.,
                    w - (w * 0.42).floor() - 34.,
                    23.,
                ),
                WIDE,
                13.,
                true,
            );
        } else {
            label(&bar, summary, rect(22., 12., w - 44., 23.), WIDE, 13., true);
        }
        let split =
            NSSplitView::initWithFrame(NSSplitView::alloc(mt()), rect(0., 103., w, h - 210.));
        split.setVertical(true);
        split.setDividerStyle(NSSplitViewDividerStyle::Thin);
        place(v, &split, split.frame(), WIDE | TALL);
        let left = (w * 0.42).floor();
        let right = w - left - 1.;
        let height = split.bounds().size.height;
        let a = view(rect(0., 0., left, height));
        let b = view(rect(left + 1., 0., right, height));
        split.addSubview(&a);
        split.addSubview(&b);
        let list = List::new(&a, a.bounds(), WIDE | TALL, title);
        list.table.setRowHeight(54.);
        let heading = label(
            &b,
            "",
            rect(18., height - 42., right - 36., 26.),
            TOP | WIDE,
            16.,
            true,
        );
        let info = label(
            &b,
            "",
            rect(18., height - 66., right - 36., 22.),
            TOP | WIDE,
            13.,
            false,
        );
        info.setTextColor(Some(&NSColor::secondaryLabelColor()));
        let detail = patch_editor(&b, rect(0., 0., right, height - 77.), WIDE | TALL, title);
        detail.setUsesFindBar(true);
        let mut controls = Vec::new();
        for (i, (text, tag)) in labels.iter().enumerate() {
            let last = i + 1 == labels.len();
            let x = if last {
                w - 184.
            } else {
                16. + i as f64 * 164.
            };
            let btn = button(
                v,
                text,
                rect(x, 53., if last { 166. } else { 161. }, 34.),
                if last { RIGHT } else { FIXED },
                *tag,
            );
            controls.push(btn);
        }
        let footer = label(v, "", rect(22., 13., w - 44., 25.), WIDE, 13., false);
        Self {
            mode,
            list,
            heading,
            info,
            detail,
            controls,
            footer,
            selected: -2,
            stale: false,
            refreshing_activity: None,
            note: None,
        }
    }
    fn rows(&mut self) {
        let Mode::Journal(log, refs) = &self.mode else {
            return;
        };
        self.controls[0].setTitle(&ns(if *refs {
            "Arbor Operations"
        } else {
            "HEAD Reflog"
        }));
        self.controls[1].setEnabled(!*refs);
        self.controls[1].setTitle(&ns(if log.siblings {
            "This Worktree"
        } else {
            "All Worktrees"
        }));
        let rows = if *refs {
            log.reflog
                .iter()
                .enumerate()
                .map(|(i, (id, label))| rows::Row::Record {
                    title: label.clone(),
                    subtitle: id.short().into(),
                    badge: format!("HEAD@{{{i}}}"),
                    warning: false,
                })
                .collect()
        } else {
            log.entries
                .iter()
                .map(|e| {
                    let where_ = if e.sibling { "Sibling  ·  " } else { "" };
                    rows::Row::Record {
                        title: format!("#{}     {where_}{}", e.id, e.title),
                        subtitle: format!(
                            "{}    ·    {}",
                            timestamp(e.created),
                            e.branch
                                .as_deref()
                                .map(display_bytes)
                                .unwrap_or_else(|| "No branch".into())
                        ),
                        badge: e.phase.clone(),
                        warning: !e.unfinished
                            && !matches!(e.phase.as_str(), "Applied" | "Fetched"),
                    }
                })
                .collect()
        };
        self.list.rows(rows);
        self.list.select(0);
        self.selected = -2;
    }
    pub fn update(&mut self, s: &Snapshot) {
        if self.refreshing_activity.is_some() {
            return;
        }
        let index = self.list.table.selectedRow();
        if self.selected == index {
            return;
        }
        self.selected = index;
        let i = index as usize;
        let Mode::Journal(log, refs) = &self.mode else {
            if matches!(self.mode, Mode::Paths(..)) {
                self.path_selection();
                return;
            }
            if matches!(self.mode, Mode::Trace(..)) {
                self.trace_selection(s);
                return;
            }
            if matches!(self.mode, Mode::Results(..)) {
                self.update_result(s);
                return;
            }
            if matches!(
                self.mode,
                Mode::Modules { .. } | Mode::Worktrees(..) | Mode::Stashes(..)
            ) {
                self.inventory_selection(s);
                return;
            }
            self.replay_selection(i);
            return;
        };
        self.controls[2].setEnabled(false);
        self.controls[3].setTag(BRANCH_FROM);
        self.controls[3].setTitle(ns_string!("Create Branch…"));
        self.controls[3].setEnabled(false);
        self.controls[4].setTag(UNDO_ENTRY);
        self.controls[4].setTitle(ns_string!("Undo Commit…"));
        self.controls[4].setEnabled(false);
        let active = s.operation == Operation::Idle && !s.repo.bare && !self.stale;
        if *refs && let Some((oid, message)) = log.reflog.get(i) {
            self.heading
                .setStringValue(&ns(&format!("HEAD@{{{i}}}     ·     {}", oid.short())));
            self.info.setStringValue(ns_string!(
                "Local Git reflog across all tools for this checkout"
            ));
            self.detail
                .setString(&ns(&format!("{message}\n\nCommit\n{}", oid.full())));
            self.controls[3].setEnabled(active);
            self.footer.setStringValue(ns_string!(
                "Creating a branch leaves HEAD, the working files and the index unchanged."
            ));
        } else if !*refs && let Some(e) = log.entries.get(i) {
            let side = if e.sibling {
                "Sibling worktree"
            } else {
                "This worktree"
            };
            self.heading
                .setStringValue(&ns(&format!("{}    ·    {}", e.title, e.phase)));
            self.info.setStringValue(&ns(&format!(
                "#{}    /    {side}    /    {}",
                e.id,
                timestamp(e.created)
            )));
            let id = |o: &Option<Oid>| o.as_ref().map_or("—", Oid::full).to_owned();
            let branch = e
                .branch
                .as_deref()
                .map(display_bytes)
                .unwrap_or_else(|| "No attached branch".to_string());
            let mut text = format!(
                "Branch    {branch}\n\nHEAD before\n{}\n\nHEAD observed after\n{}",
                id(&e.before),
                id(&e.after)
            );
            if unresolved_here(e) {
                text.push_str(&checkout_check(s, e, self.stale));
            }
            if let Some(id) = &e.dropped_stash {
                text.push_str(&format!("\n\nSaved stash\n{}\n\nRestore returns this object to Stashes without applying its changes.",id.full()));
            }
            if let Some(sent) = &e.sent {
                publication::append_record(&mut text, sent);
            }
            if !e.protections.is_empty() {
                text.push_str("\n\nRecovery  ·  local expiry times\n");
                for (path, expiry) in &e.protections {
                    text.push_str(&format!("\n{path}\nExpires   {expiry}\n"))
                }
            }
            if let Some(plan) = &e.replay {
                text.push_str(&replay_result::ledger(plan))
            }
            if e.unfinished {
                text.push_str("\n\nWaiting for an outcome\nGit may still be running, even if the initiating window closed. Wait for it to finish before making changes. Refresh Activity to check the result.");
                self.detail.setString(&ns(&text));
                self.footer.setStringValue(ns_string!(
                    "Operation in progress or awaiting verification. Press ⌘R to check again."
                ));
                return;
            }
            self.detail.setString(&ns(&text));
            let undo = active && eligible(s, log) == Some(e.id);
            self.controls[2].setEnabled(!e.sibling && !e.copies.is_empty());
            if e.title == "Drop stash" {
                self.controls[3].setTag(RESTORE_STASH);
                self.controls[3].setTitle(ns_string!("Restore Stash…"));
                self.controls[3].setEnabled(active && !e.sibling && e.dropped_stash.is_some());
            } else {
                self.controls[3].setEnabled(active && e.before.is_some() && !e.sibling);
            }
            if let Some(sent) = &e.sent {
                self.controls[4].setTag(VERIFY_REMOTE);
                self.controls[4].setTitle(ns_string!("Verify Remote…"));
                self.controls[4].setEnabled(
                    sent.bound
                        && !self.stale
                        && matches!(
                            e.phase.as_str(),
                            "Applied" | "Uncertain" | "Interrupted" | "Failed" | "Canceled"
                        ),
                );
            } else if e.replay.as_ref().is_some_and(replay_result::available) && !e.sibling {
                self.controls[4].setTag(SHOW_REPLAY);
                self.controls[4].setTitle(ns_string!("Rebase Results"));
                self.controls[4].setEnabled(true);
            } else if unresolved_here(e) && index_change(e) {
                self.controls[4].setTag(CHANGES);
                self.controls[4].setTitle(ns_string!("Inspect Changes"));
                self.controls[4].setEnabled(!self.stale && !s.repo.bare);
            } else if unresolved_here(e) {
                self.controls[4].setTag(REVEAL);
                self.controls[4].setTitle(ns_string!("Inspect HEAD"));
                self.controls[4].setEnabled(
                    !self.stale && s.status.head.as_ref().and_then(Head::oid).is_some(),
                );
            } else {
                self.controls[4].setEnabled(undo);
            }
            self.footer.setStringValue(&ns(if let Some(sent)=&e.sent {
                if self.stale {"Refresh Activity before checking this remote."}
                else if !sent.bound {"Older receipt without a saved endpoint. Use Verify Remote Ref after leaving Activity."}
                else if sent.observation.is_some(){"The last check describes the remote at that time. Check again before relying on it."}
                else {"Verify Remote checks the exact destination without sending another update."}
            }else if e.sibling{"Open the corresponding worktree to recover its files or create a branch."}
                else if self.stale{"Repository changed. Refresh Activity before recovery."}
                else if unresolved_here(e) && index_change(e) {"Arbor has not retried this action. Check which edits are staged before retrying or committing."}
                else if matches!(e.phase.as_str(),"Uncertain"|"Interrupted"){"Inspect the checkout and remote before retrying. Arbor has not retried this operation."}
                else if e.dropped_stash.is_some(){"Restore adds the original entry to the shared stash list. Apply it separately in Stashes."}
                else if e.title=="Drop stash"{"No saved stash protection is available for this operation."}
                else if e.replay.as_ref().is_some_and(replay_result::available){"Open Rebase Results to compare both patches or branch at the original tip."}
                else if undo{"Undo moves only this branch. The changes stay staged."}
                else{"Undo requires the latest verified local commit, unchanged branch, no staged changes and no publication risk."}));
        } else {
            self.heading.setStringValue(ns_string!("No entries"));
            self.info
                .setStringValue(ns_string!("Choose another source to browse local history."));
            self.detail.setString(ns_string!(""));
            self.footer.setStringValue(ns_string!(
                "Operations performed here will appear in Activity."
            ));
        }
        self.detail.scrollRangeToVisible(NSRange::new(0, 0));
    }
}
fn series_ids(p: &Panel) -> Vec<(arbor_domain::Oid, arbor_domain::rebase::Verb)> {
    let Mode::Replay(series, _) = &p.mode else {
        unreachable!()
    };
    let step = |s: &arbor_domain::rebase::Step| (s.id.clone(), s.verb);
    series.steps.iter().map(step).collect()
}

impl Window {
    pub fn start_panel(&mut self) {
        self.dismiss();
        self.save_message();
        self.work.compose.retire_fields();
        for slot in [
            Slot::Detail,
            Slot::CommitInfo,
            Slot::History,
            Slot::Status,
            Slot::Activity,
            Slot::Inventory,
            Slot::Library,
        ] {
            self.session.invalidate(slot)
        }
    }
    pub fn end_panel(&mut self) {
        self.panel = None;
        self.session.invalidate(Slot::Inventory);
        self.session.invalidate(Slot::Detail);
        self.session.invalidate(Slot::CommitInfo);
        self.session.invalidate(Slot::Activity);
        self.session.invalidate(Slot::Status);
        if let Some(s) = self.snapshot.clone() {
            self.show_changes(s)
        }
    }
    pub fn activity(&mut self, log: ActivityLog) {
        if self.session.pending(Slot::Write) || self.session.pending(Slot::Setup) {
            return;
        }
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        let stale = log.checked.as_ref() != Some(&s);
        if std::mem::take(&mut self.work.compose.undo) {
            if let Some(operation) = eligible(&s, &log).filter(|_| !stale) {
                if approve_undo(log.undo_parent.as_ref().unwrap()) {
                    self.submit(Action::Undo { operation })
                }
            } else {
                ask(
                    "Undo unavailable",
                    "The latest local commit must be verified, unpublished, and on the same branch with no staged changes. Use Activity to recover a previous tip.",
                    &["OK"],
                );
            }
            return;
        }
        // Keep the selected operation when newer rows arrive. A reflog
        // index alone is unstable as soon as another tool updates HEAD.
        let mut refs = false;
        let mut selection = Some(0);
        if let Some(previous) = &self.panel
            && let Mode::Journal(old, was_refs) = &previous.mode
            && previous.refreshing_activity.is_some()
        {
            let row = previous.list.table.selectedRow() as usize;
            refs = *was_refs;
            if refs {
                if let Some(item) = old.reflog.get(row) {
                    let mut hits = log.reflog.iter().enumerate().filter(|(_, v)| *v == item);
                    // Identical entries have no unique identity. Avoid
                    // silently acting on a different reflog position.
                    selection = hits
                        .next()
                        .map(|(i, _)| i)
                        .filter(|_| hits.next().is_none());
                }
            } else if let Some(item) = old.entries.get(row)
                && old.siblings == log.siblings
            {
                selection = log.entries.iter().position(|e| e.id == item.id);
            }
        }
        self.start_panel();
        let name = folder_name(&s.repo);
        let scope = if log.siblings {
            "All worktrees"
        } else {
            "This worktree"
        };
        let operations = log.entries.len();
        let entries = log.reflog.len();
        let op = if operations == 1 {
            "operation"
        } else {
            "operations"
        };
        let entry = if entries == 1 { "entry" } else { "entries" };
        let reflog = if log.reflog_missing {
            "HEAD reflog unavailable. Refresh to try again".to_owned()
        } else {
            format!("{entries} HEAD reflog {entry} in this checkout")
        };
        let summary = format!("{scope}    /    {operations} Arbor {op}    /    {reflog}");
        let mut p = Panel::mount(
            &self.canvas(),
            Mode::Journal(log, refs),
            &format!("{name}    /    Activity"),
            &summary,
            &[
                ("HEAD Reflog", LOG),
                ("All Worktrees", SCOPE),
                ("Save Copy…", SAVE_COPY),
                ("Create Branch…", BRANCH_FROM),
                ("Undo Commit…", UNDO_ENTRY),
            ],
        );
        p.stale = stale;
        p.rows();
        if let Some(row) = selection {
            p.list.select(row);
        } else {
            // SAFETY: nil is an allowed sender for deselectAll:.
            unsafe { p.list.table.deselectAll(None) };
        }
        p.update(&s);
        if selection.is_none() {
            p.heading.setStringValue(ns_string!("Select an entry"));
            p.footer.setStringValue(ns_string!(
                "The previous selection could not be identified. Choose an entry to inspect."
            ));
        }
        self.window.makeFirstResponder(Some(&p.list.table));
        self.status = p.footer.clone();
        self.panel = Some(p)
    }
    pub fn panel_tick(&mut self) {
        if let (Some(p), Some(s)) = (&mut self.panel, &self.snapshot) {
            p.filter_paths(&mut self.session);
            let previous = p.selected;
            p.update(s);
            if previous != p.selected {
                p.load_inventory(&mut self.session, s);
            }
            if p.refreshing_activity.is_none()
                && !p.stale
                && !self.session.pending(Slot::Status)
                && self.session.changed()
            {
                self.session.request(Query::Status(s.repo.clone()))
            }
        }
    }
    pub fn panel_command(&mut self, tag: isize) {
        if self.session.pending(Slot::Export) || self.session.pending(Slot::Write) {
            return;
        }
        if matches!(tag, BACK | DISMISS | CHANGES | HISTORY) {
            if !self.leaves_plan() {
                return;
            }
            self.end_panel();
            if matches!(tag, CHANGES | HISTORY) {
                self.workspace_command(tag)
            }
            self.refresh();
            return;
        }
        let (Some(p), Some(s)) = (&mut self.panel, self.snapshot.clone()) else {
            return;
        };
        if matches!(p.mode, Mode::Paths(..)) {
            self.path_command(tag);
            return;
        }
        if matches!(p.mode, Mode::Trace(..)) {
            self.trace_command(tag);
            return;
        }
        if matches!(p.mode, Mode::Results(..)) {
            self.result_command(tag);
            return;
        }
        if matches!(
            p.mode,
            Mode::Modules { .. } | Mode::Worktrees(..) | Mode::Stashes(..)
        ) {
            self.inventory_panel_command(tag);
            return;
        }
        if p.refreshing_activity.is_some() {
            return;
        }
        p.update(&s);
        let Mode::Journal(log, refs) = &mut p.mode else {
            self.replay_command(tag);
            return;
        };
        let i = p.selected as usize;
        if let Some(btn) = p.controls.iter().find(|b| b.tag() == tag)
            && !btn.isEnabled()
        {
            return;
        }
        match tag {
            LOG => {
                *refs = !*refs;
                p.rows();
                p.update(&s)
            }
            REFRESH | SCOPE => {
                if self.session.pending(Slot::Inventory) || self.session.pending(Slot::Detail) {
                    return;
                }
                self.session.invalidate(Slot::Activity);
                p.refreshing_activity = Some(log.siblings ^ (tag == SCOPE));
                for button in &p.controls {
                    button.setEnabled(false);
                }
                p.footer
                    .setStringValue(ns_string!("Checking the checkout and Activity…"));
                self.session.request(Query::Status(s.repo.clone()));
            }
            REVEAL if !*refs && !p.stale && p.selected == p.list.table.selectedRow() => {
                if log.entries.get(i).is_some_and(unresolved_here)
                    && p.controls[4].tag() == REVEAL
                    && let Some(id) = s.status.head.as_ref().and_then(Head::oid).cloned()
                {
                    self.reveal(id);
                }
            }
            VERIFY_REMOTE if !*refs && !p.stale => {
                if let Some(e) = log.entries.get(i)
                    && let Some(sent) = &e.sent
                    && sent.bound
                    && !self.session.pending(Slot::Inventory)
                {
                    p.footer.setStringValue(ns_string!(
                        "Checking the saved destination against local remote settings…"
                    ));
                    self.session
                        .request(Query::PublicationTarget(s, e.id, Box::new(sent.clone())));
                }
            }
            SAVE_COPY => {
                let Some(e) = log.entries.get(i).filter(|e| !e.sibling && !*refs) else {
                    return;
                };
                let names = e
                    .copies
                    .iter()
                    .map(|(_, path)| path.display())
                    .collect::<Vec<_>>();
                let Some(index) = choose(
                    "Save Copy",
                    "Choose a protected file. Select a new output path.",
                    &names,
                    "Continue",
                ) else {
                    return;
                };
                let panel = NSSavePanel::savePanel(mt());
                if panel.runModal() == 1
                    && let Some(path) = panel.URL().and_then(|u| u.path())
                {
                    self.session.request(Query::Export(
                        s.repo.clone(),
                        e.copies[index].0,
                        PathBuf::from(path.to_string()),
                    ))
                }
            }
            RESTORE_STASH if !*refs && !p.stale && s.operation == Operation::Idle => {
                if let Some(e) = log.entries.get(i).filter(|e| !e.sibling)
                    && let Some(saved) = e.dropped_stash.clone()
                {
                    let id = e.id;
                    self.restore_stash(id, saved)
                }
            }
            BRANCH_FROM => {
                let tip = if *refs {
                    log.reflog.get(i).map(|(id, _)| id.clone())
                } else {
                    log.entries
                        .get(i)
                        .filter(|e| !e.sibling && e.title != "Drop stash")
                        .and_then(|e| e.before.clone())
                };
                if let Some(id) = tip
                    && let Some(name) = prompt(
                        "Create recovery branch",
                        &format!(
                            "Create at {} without switching or changing files.",
                            id.full()
                        ),
                        "Branch name",
                        "Create",
                    )
                {
                    self.end_panel();
                    self.submit(Action::Branch {
                        name,
                        start: Some(id),
                        switch: false,
                    });
                }
            }
            SHOW_REPLAY if !*refs => {
                if let Some(plan) = log
                    .entries
                    .get(i)
                    .filter(|e| !e.sibling)
                    .and_then(|e| e.replay.clone())
                {
                    self.replay_result(plan);
                }
            }
            UNDO_ENTRY => {
                if let Some(operation) = eligible(&s, log)
                    && approve_undo(log.undo_parent.as_ref().unwrap())
                {
                    self.end_panel();
                    self.submit(Action::Undo { operation })
                }
            }
            _ => {}
        }
    }
}

impl Window {
    pub fn probe_panel(&mut self) {
        if self.session.pending(Slot::Activity)
            || self
                .panel
                .as_ref()
                .is_some_and(|p| p.refreshing_activity.is_some())
            || self.session.pending(Slot::Inventory)
            || self.session.pending(Slot::Detail)
            || self.session.pending(Slot::CommitInfo)
        {
            return;
        }
        self.ticks += 1;
        match self.ticks {
            350 => {
                let p = self.panel.as_ref().unwrap();
                let Mode::Journal(log, false) = &p.mode else {
                    panic!()
                };
                assert_eq!(log.entries[0].phase, "Uncertain");
                assert_eq!(log.entries[0].title, "Resolve conflict");
                assert!(
                    p.detail
                        .string()
                        .to_string()
                        .contains("working file and index")
                );
                assert!(p.controls[4].isEnabled() && p.controls[4].tag() == CHANGES);
                self.capture(&format!(
                    "resolve-activity-{}",
                    std::env::var("ARBOR_RESOLUTION_EXIT").unwrap()
                ));
                self.command(CHANGES);
                assert!(
                    self.panel.is_none()
                        && !self.work.history
                        && !self.session.pending(Slot::Write)
                );
                eprintln!("Verified Inspect Changes on the uncertain resolution without retrying.");
                self.stop_probe();
            }
            515 => {
                let p = self.panel.as_ref().unwrap();
                let Mode::Journal(log, false) = &p.mode else {
                    panic!()
                };
                assert_eq!(log.entries[0].phase, "Uncertain");
                assert!(
                    p.detail
                        .string()
                        .to_string()
                        .contains("HEAD matches the recorded observation")
                );
                assert!(p.controls[4].isEnabled() && p.controls[4].tag() == REVEAL);
                if !std::env::args_os()
                    .nth(1)
                    .is_some_and(|s| s == "--signature-probe")
                {
                    self.capture("activity-uncertain");
                }
                self.command(REVEAL);
                assert!(self.panel.is_none() && self.work.history);
                let tip = self
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .status
                    .head
                    .as_ref()
                    .unwrap()
                    .oid()
                    .unwrap();
                assert_eq!(self.work.selected_commit.as_ref(), Some(tip));
                assert_eq!(
                    self.work.scope,
                    arbor_domain::history::Scope::Pinned(tip.clone())
                );
                eprintln!(
                    "Uncertain receipt, fresh checkout check and pinned HEAD navigation passed."
                );
                self.stop_probe();
            }
            218 => {
                let p = self.panel.as_ref().unwrap();
                assert!(matches!(p.mode, Mode::Journal(_, false)));
                assert!(p.controls[4].isEnabled());
                self.capture("activity");
                p.list.select(1);
            }
            219 => {
                self.command(REFRESH);
                assert!(self.session.pending(Slot::Status));
            }
            220 => {
                let p = self.panel.as_ref().unwrap();
                assert_eq!(p.selected, 1);
                assert!(p.controls[2].isEnabled());
                assert!(p.detail.string().to_string().contains("Expires"));
                self.capture("activity-copy");
                self.command(LOG)
            }
            221 => {
                self.command(REFRESH);
                assert!(self.session.pending(Slot::Status));
            }
            222 => {
                let p = self.panel.as_ref().unwrap();
                assert!(matches!(p.mode, Mode::Journal(_, true)));
                assert!(p.detail.string().to_string().contains("Commit"));
                self.capture("reflog");
                self.command(BACK)
            }
            405 => {
                self.capture("rebase");
                self.command(MOVE_DOWN);
                let p = self.panel.as_mut().unwrap();
                let Mode::Replay(series, _) = &mut p.mode else {
                    unreachable!()
                };
                assert_eq!(series.original[0], series.steps[1].id);
                series.steps[0].verb = arbor_domain::rebase::Verb::Fixup;
                p.rebuild_plan(0);
                // Another tool holds a lock for one refresh. Keep this plan.
                let edited = series_ids(self.panel.as_ref().unwrap());
                self.status_failed(&anyhow::anyhow!("index.lock exists."));
                let back = |w: &Self| w.panel.as_ref().unwrap().list.table.isEnabled();
                assert!(self.stale_banner.is_some() && !back(self));
                let state = self.snapshot.clone().unwrap();
                self.handle(Answer::Status(state));
                assert!(self.stale_banner.is_none() && back(self));
                let p = self.panel.as_ref().unwrap();
                assert!(!p.stale && series_ids(p) == edited);
            }
            409 => {
                assert!(!self.panel.as_ref().unwrap().controls[4].isEnabled());
                self.capture("rebase-invalid");
                self.command(MOVE_DOWN);
                self.window.setContentSize(NSSize::new(900., 600.));
            }
            415 => {
                assert!(self.panel.as_ref().unwrap().controls[4].isEnabled());
                self.capture("rebase-compact");
                self.command(BACK);
                eprintln!("Rebase order and row validation passed.");
            }
            420 => {
                let p = self.panel.as_ref().unwrap();
                assert!(p.detail.string().to_string().contains("0 changed paths"));
                #[cfg(debug_assertions)]
                {
                    let Mode::Worktrees(trees) = &p.mode else {
                        panic!()
                    };
                    self.probe_tree_starts(trees);
                }
                self.capture("worktrees");
                p.list.select(1);
            }
            422 => {
                let p = self.panel.as_ref().unwrap();
                assert!(p.detail.string().to_string().contains("Status unknown"));
                assert!(!p.controls[3].isEnabled());
                p.list.select(3);
            }
            425 => {
                let p = self.panel.as_ref().unwrap();
                assert!(p.detail.string().to_string().contains("0 changed paths"));
                assert!(
                    p.footer
                        .stringValue()
                        .to_string()
                        .contains("private Git files")
                );
                assert!(!p.controls[3].isEnabled());
                self.capture("worktree-private");
                p.list.select(2);
            }
            427 => {
                let p = self.panel.as_ref().unwrap();
                assert!(
                    p.detail
                        .string()
                        .to_string()
                        .contains("Review on external drive")
                );
                assert!(!p.controls[3].isEnabled());
                self.capture("worktree-locked");
                eprintln!(
                    "Worktrees, lock reason, current counts and untrusted sibling isolation OK."
                );
                self.command(BACK);
            }
            430 => {
                let p = self.panel.as_ref().unwrap();
                assert!(p.detail.string().to_string().contains("deferred retry"));
                self.capture("stashes");
                self.command(UNTRACKED);
            }
            465 => {
                let p = self.panel.as_ref().unwrap();
                assert!(matches!(p.mode, Mode::Results(..)));
                let patch = p.detail.string().to_string();
                assert!(
                    patch.contains("retry.rs") && patch.contains("logging.rs"),
                    "{patch}"
                );
                self.capture("rebase-results");
                p.list.select(1);
            }
            468 => self.command(BEFORE),
            470 => {
                let p = self.panel.as_ref().unwrap();
                let patch = p.detail.string().to_string();
                assert!(
                    patch.contains("logging.rs") && !patch.contains("retry.rs"),
                    "{patch}"
                );
                self.capture("rebase-original");
                p.list.select(3);
            }
            474 => {
                let p = self.panel.as_ref().unwrap();
                assert!(!p.controls[1].isEnabled());
                assert!(p.detail.string().to_string().contains("README.md"));
                self.command(ACTIVITY);
            }
            478 => {
                let p = self.panel.as_ref().unwrap();
                assert_eq!(p.controls[4].tag(), SHOW_REPLAY);
                assert!(p.detail.string().to_string().contains("fixup"));
                self.capture("rebase-activity");
                self.command(SHOW_REPLAY);
            }
            482 => {
                assert!(matches!(
                    self.panel.as_ref().unwrap().mode,
                    Mode::Results(..)
                ));
                eprintln!(
                    "Verified real rebase, folded and omitted patches, and return from Activity."
                );
                self.command(BACK);
                let id = self
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .status
                    .head
                    .as_ref()
                    .unwrap()
                    .oid()
                    .unwrap()
                    .clone();
                self.session
                    .request(Query::Files(self.checkout.clone().unwrap(), id, false));
            }
            483 => {
                self.ticks = 550;
                let p = self.panel.as_ref().unwrap();
                assert!(matches!(p.mode, Mode::Paths(..)));
                assert_eq!(p.list.table.numberOfRows(), 200);
                self.command(LATER);
                self.command(LATER);
                let p = self.panel.as_ref().unwrap();
                assert!(!p.controls[1].isEnabled());
                assert!(p.footer.stringValue().to_string().contains("401"));
                let Mode::Paths(data) = &p.mode else { panic!() };
                data.filter.setStringValue(ns_string!("missing-path"));
            }
            551 => {
                let p = self.panel.as_ref().unwrap();
                assert_eq!(p.list.table.numberOfRows(), 0);
                assert!(!p.controls[2].isEnabled());
                let Mode::Paths(data) = &p.mode else { panic!() };
                data.filter.setStringValue(ns_string!("CLIENT.RS"));
            }
            552 => {
                let p = self.panel.as_ref().unwrap();
                assert_eq!(p.list.table.numberOfRows(), 1);
                assert!(p.detail.string().to_string().contains("client.rs"));
                assert!(p.controls[2].isEnabled());
                self.capture("history-paths");
                self.ticks = 484;
                self.command(INSPECT_FILE);
                eprintln!(
                    "Verified third page, no matches and case-insensitive lookup at the pinned commit."
                );
            }
            485 => {
                let p = self.panel.as_ref().unwrap();
                assert!(
                    p.detail
                        .string()
                        .to_string()
                        .contains("Define retry intervals")
                );
                self.capture("file-history");
                self.command(SWITCH_TRACE);
            }
            488 => self.command(NEXT_PAGE),
            490 => self.panel.as_ref().unwrap().list.select(32),
            494 => {
                let p = self.panel.as_ref().unwrap();
                assert!(p.heading.stringValue().to_string().contains("Line 233 "));
                assert!(p.list.table.visibleRect().origin.y > 0.);
                self.capture("blame");
                self.command(TRACE_PARENT)
            }
            497 => {
                let p = self.panel.as_ref().unwrap();
                assert_eq!(p.selected, 32);
                assert!(p.list.table.visibleRect().origin.y > 0.);
                assert!(p.heading.stringValue().to_string().contains("Line 233 "));
                self.command(REVEAL)
            }
            501 => {
                let p = self.panel.as_ref().unwrap();
                assert_eq!(p.selected, 32);
                eprintln!(
                    "Verified file history, paged attribution and Back after jumping to the parent and commit."
                );
                self.command(BACK);
                self.work.scope = Scope::All;
                self.work.query = "author:Sam".into();
                self.work.selected_commit = None;
                self.work.history = true;
                self.show_changes(self.snapshot.clone().unwrap());
            }
            435 => {
                let p = self.panel.as_ref().unwrap();
                assert!(p.detail.string().to_string().contains("untracked draft"));
                self.capture("stash-untracked");
                self.command(BACK);
                eprintln!("Separate tracked and untracked stash previews OK.");
            }
            _ => {}
        }
    }
}

#[cfg(debug_assertions)]
impl Window {
    pub fn stash_probe(&mut self) {
        assert!(
            self.probe_start.elapsed().as_secs() < 35,
            "Timed out at stash recovery step {}",
            self.ticks
        );
        if self.snapshot.is_none() {
            return;
        }
        if self.panel.is_some() {
            self.panel_tick();
        } else if self.ticks == 564 {
            self.selection_changed();
        }
        if [
            Slot::Status,
            Slot::Activity,
            Slot::Detail,
            Slot::Inventory,
            Slot::Draft,
            Slot::Write,
        ]
        .iter()
        .any(|slot| self.session.pending(*slot))
        {
            return;
        }
        let state = self.snapshot.as_ref().unwrap();
        match self.ticks {
            0 => {
                assert_eq!(state.status.stashes, 1);
                self.inventory(STASHES);
                self.ticks = 551;
            }
            551 => {
                let panel = self.panel.as_ref().unwrap();
                let Mode::Stashes(items, _) = &panel.mode else {
                    panic!()
                };
                assert_eq!(items[0].parents.len(), 3);
                let stash = items[0].clone();
                self.end_panel();
                self.submit(Action::Stash(arbor_app::operations::StashAction::Drop(
                    stash,
                )));
                self.ticks = 552;
            }
            552 => {
                assert_eq!(state.status.stashes, 0);
                self.command(ACTIVITY);
                self.ticks = 553;
            }
            553 => {
                let p = self.panel.as_ref().unwrap();
                assert_eq!(p.controls[3].tag(), RESTORE_STASH);
                assert!(
                    p.controls[3].isEnabled()
                        && p.detail.string().to_string().contains("Saved stash")
                );
                self.capture("stash-recovery");
                self.command(LOG);
                assert_eq!(self.panel.as_ref().unwrap().controls[3].tag(), BRANCH_FROM);
                self.command(LOG);
                self.ticks = 554;
                self.command(RESTORE_STASH);
                assert!(self.session.pending(Slot::Write));
            }
            554 => {
                assert_eq!(state.status.stashes, 1);
                self.inventory(STASHES);
                self.ticks = 555;
            }
            555 => {
                let panel = self.panel.as_ref().unwrap();
                assert!(
                    panel
                        .heading
                        .stringValue()
                        .to_string()
                        .contains("Recovered stash")
                );
                self.command(UNTRACKED);
                self.ticks = 556;
            }
            556 => {
                let p = self.panel.as_ref().unwrap();
                assert!(p.detail.string().to_string().contains("trace.json"));
                assert!(!p.controls[3].isEnabled());
                self.capture("stash-restored");
                eprintln!(
                    "Verified drop, Activity, native restore confirmation and untracked preview with dirty Apply disabled."
                );
                let s = state.clone();
                self.end_panel();
                self.ticks = 557;
                self.session.request(Query::StashPreview(
                    s,
                    "Keep the request notes".into(),
                    true,
                ));
            }
            557 => {
                assert_eq!(state.status.stashes, 2);
                assert!(state.status.changes.is_empty());
                eprintln!("Verified native stash path preview and Save Stash.");
                std::fs::write(
                    state
                        .repo
                        .root
                        .canonical
                        .parent()
                        .unwrap()
                        .join("hide-change"),
                    [],
                )
                .unwrap();
                self.ticks = 563;
            }
            563 => {
                if state
                    .repo
                    .root
                    .canonical
                    .parent()
                    .unwrap()
                    .join("change-hidden")
                    .exists()
                {
                    self.ticks = 567;
                    self.refresh();
                }
            }
            567 => {
                assert!(state.status.changes.is_empty() && state.features.assumed.is_some());
                assert!(
                    self.detail
                        .as_ref()
                        .unwrap()
                        .string()
                        .to_string()
                        .contains("config/local.toml")
                );
                assert_eq!(
                    self.work.title.as_ref().unwrap().stringValue().to_string(),
                    "Git may hide local edits"
                );
                self.capture("stash-hidden-clean");
                self.inventory(STASHES);
                self.ticks = 558;
            }
            558 => {
                let p = self.panel.as_ref().unwrap();
                assert_eq!(p.selected, 0);
                assert!(p.controls[3].isEnabled());
                self.command(inventory::APPLY_STASH);
                assert!(self.session.pending(Slot::Inventory));
                self.panel.as_ref().unwrap().list.select(1);
                self.panel_tick();
                self.ticks = 559;
            }
            559 => {
                let p = self.panel.as_ref().unwrap();
                assert_eq!(p.selected, 1);
                assert!(p.controls[3].isEnabled());
                self.ticks = 560;
                self.command(inventory::APPLY_STASH);
            }
            560 => {
                assert!(
                    self.status
                        .stringValue()
                        .to_string()
                        .starts_with("Cancelled")
                );
                assert!(state.status.changes.is_empty() && state.status.stashes == 2);
                self.panel.as_ref().unwrap().list.select(0);
                self.panel_tick();
                self.ticks = 561;
            }
            561 => {
                assert!(self.panel.as_ref().unwrap().controls[3].isEnabled());
                self.ticks = 562;
                self.command(inventory::APPLY_STASH);
            }
            562 => {
                assert!(self.panel.is_none() && state.status.stashes == 2);
                assert_eq!(state.status.changes.len(), 3);
                eprintln!(
                    "Changed stash selection during review, cancelled a predicted conflict and applied a clean stash with Restore Index Too."
                );
                self.ticks = 564;
            }
            564 => {
                assert_eq!(
                    self.command_issue(SAVE_STASH),
                    Some(arbor_domain::Features::ASSUMED)
                );
                assert!(state.features.assumed.is_some());
                assert_eq!(state.status.changes.len(), 3);
                let button = self
                    .window
                    .contentView()
                    .unwrap()
                    .viewWithTag(SAVE_STASH)
                    .unwrap()
                    .downcast::<NSButton>()
                    .unwrap();
                assert!(!button.isEnabled());
                assert_eq!(
                    button.toolTip().unwrap().to_string(),
                    arbor_domain::Features::ASSUMED
                );
                assert!(
                    self.status
                        .stringValue()
                        .to_string()
                        .contains("Git may hide local edits")
                );
                assert!(self.work.patch.is_some());
                self.capture("stash-hidden-changes");
                self.inventory(STASHES);
                self.ticks = 565;
            }
            565 => {
                let panel = self.panel.as_ref().unwrap();
                assert!(!panel.controls[4].isEnabled() && !self.allowed(SAVE_STASH));
                assert!(
                    panel
                        .footer
                        .stringValue()
                        .to_string()
                        .contains("config/local.toml")
                );
                assert_eq!(
                    panel.controls[4].toolTip().unwrap().to_string(),
                    arbor_domain::Features::ASSUMED
                );
                assert!(panel.controls[2].isEnabled());
                self.capture("stash-hidden");
                self.ticks = 566;
                self.stop_probe();
            }
            566 => {}
            _ => panic!("Unexpected stash recovery state"),
        }
    }
}
