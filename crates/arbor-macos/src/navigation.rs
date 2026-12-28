use super::*;
use arbor_app::Slot;
use arbor_domain::{Change, Head, Oid, Operation, Side};
pub const PALETTE: isize = 82;
pub const EXECUTE: isize = 83;
pub const DISMISS: isize = 84;
pub const BACK: isize = 85;
pub const FORWARD: isize = 86;
pub const FIND: isize = 87;
pub const SHOW_FOLDER: isize = 88;
pub const OTHER_SIDE: isize = 89;

/// Remember a stable row and the distance into it, including a partially
/// visible group heading above the first file. Never retain tables or rows.
#[derive(Clone, PartialEq)]
pub(super) struct Viewport<K> {
    pub key: K,
    x: f64,
    offset: f64,
}

impl<K> Viewport<K> {
    fn capture(table: &NSTableView, key: impl Fn(usize) -> Option<K>) -> Option<Self> {
        let visible = table.visibleRect();
        let rows = table.rowsInRect(visible);
        if rows.length == 0 {
            return None;
        }
        let mut index = rows.location;
        let key = key(index).or_else(|| {
            index += 1;
            key(index)
        })?;
        Some(Self {
            key,
            x: visible.origin.x,
            offset: visible.origin.y - table.rectOfRow(index as isize).origin.y,
        })
    }
    pub(super) fn apply(&self, table: &NSTableView, index: usize) {
        let y = table.rectOfRow(index as isize).origin.y + self.offset;
        table.scrollPoint(NSPoint::new(self.x, y.max(0.)));
    }
}

#[derive(Clone, PartialEq)]
pub struct HistoryAnchor {
    pub id: Oid,
    /// None means Reveal in Graph. A missing viewport alone must not widen scope.
    pub inspected: Option<usize>,
    pub parent: usize,
    pub(super) origin: Option<Viewport<Oid>>,
}

#[derive(Clone, PartialEq)]
pub(super) struct ReviewBasis {
    index: [u8; 32],
    staged_paths: [u8; 32],
    head: Option<Head>,
    identity: Option<arbor_domain::Identity>,
}
impl ReviewBasis {
    pub(super) fn capture(s: &Snapshot) -> Self {
        Self {
            index: s.index,
            staged_paths: s.staged_paths,
            head: s.status.head.clone(),
            identity: s.identity.clone(),
        }
    }

    pub(super) fn change(&self, s: &Snapshot) -> Option<&'static str> {
        if s.operation == Operation::MissingIndex {
            Some(Operation::MISSING_INDEX_REASON)
        } else if self.index != s.index
            || self.staged_paths != s.staged_paths
            || self.head != s.status.head
        {
            Some("The index or HEAD changed. Review staged files again.")
        } else if self.identity != s.identity {
            Some("Identity or signing changed. Check Git Settings and review again.")
        } else {
            None
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Location {
    anchor: Option<HistoryAnchor>,
    trace: Option<TraceLocation>,
    history: bool,
    review: Option<ReviewBasis>,
    filter: String,
    scope: Scope,
    commit: Option<Oid>,
    change: Option<Change>,
    files: Option<Viewport<(Side, arbor_domain::RepoPath)>>,
    focus: Option<Pane>,
    diff: Option<diff::Anchor>,
}
impl Window {
    pub(super) fn history_anchor(&self) -> Option<HistoryAnchor> {
        let w = &self.work;
        if !w.history || self.panel.is_some() {
            return None;
        }
        if let Some(target) = &w.restore_history {
            return Some(target.clone());
        }
        let table = &self.files.as_ref()?.table;
        let commit = |i: usize| {
            w.history_data
                .get(*w.filtered.get(i)?)
                .map(|c| c.id.clone())
        };
        let row = commit(table.selectedRow() as usize);
        // A write retires the snapshot before its replacement arrives. Pick
        // and Revert have already selected the receipt's new commit, but the
        // old list still displays the source in the previous branch scope.
        if self.snapshot.is_none() && row != w.selected_commit {
            return None;
        }
        let id = row
            .or_else(|| w.selected_commit.clone())
            .or_else(|| w.unavailable_commit.clone())?;
        Some(HistoryAnchor {
            parent: if Some(&id) == w.selected_commit.as_ref() {
                w.parent
            } else {
                0
            },
            id,
            inspected: Some(w.cursor),
            origin: Viewport::capture(table, commit),
        })
    }

    fn location(&mut self) -> Location {
        // Include typing that has not reached the next sampling tick yet.
        if self.panel.is_none() && !self.composing() {
            self.sample_message(false);
        }
        let w = &self.work;
        let table = self
            .files
            .as_ref()
            .filter(|_| !w.history && self.panel.is_none())
            .map(|f| &*f.table);
        let selected = table.and_then(|t| w.rows.get(t.selectedRow() as usize)?.clone());
        let view = self.panel.is_none();
        Location {
            trace: self.panel.as_ref().and_then(Panel::trace_location),
            anchor: self.history_anchor(),
            history: w.history,
            review: self
                .snapshot
                .as_ref()
                .filter(|_| w.review)
                .map(|s| ReviewBasis::capture(s)),
            filter: w
                .filter
                .as_ref()
                .filter(|_| view && !w.review)
                .map_or_else(|| w.query.clone(), |field| field.stringValue().to_string()),
            scope: w.scope.clone(),
            commit: w.selected_commit.clone(),
            change: if table.is_some() {
                selected
            } else {
                w.current.clone()
            },
            files: table.and_then(|t| {
                Viewport::capture(t, |i| {
                    w.rows.get(i)?.as_ref().map(|c| (c.side, c.path.clone()))
                })
            }),
            focus: view.then(|| self.active_pane()).flatten(),
            diff: view.then(|| self.diff_position(false)).flatten(),
        }
    }

    fn restore_location(&mut self, target: Location, s: Arc<Snapshot>) {
        let change = target.review.as_ref().and_then(|basis| basis.change(&s));
        let review = target.review.is_some()
            && change.is_none()
            && s.status.changes.iter().any(|c| c.side == Side::Staged);
        let expired = target.review.is_some() && !review;
        let w = &mut self.work;
        w.history = target.history;
        w.review = review;
        w.query = target.filter;
        w.scope = target.scope;
        w.current = target.change.clone();
        w.selected_commit = target.commit;
        w.anchor = None;
        if expired {
            w.review_required |= s.status.changes.iter().any(|c| c.side == Side::Staged);
        }
        self.show_changes(s);
        if self.files.is_none() {
            return;
        }
        self.work.restore_history = target.anchor;
        if let Some(position) = target.trace {
            self.load_trace(position.request.clone());
            self.work.trace_restore = Some(position);
            return;
        }
        let mut missing = false;
        if !self.work.history
            && let Some(list) = &self.files
        {
            if let Some(c) = target.change {
                if let Some(i) = self.work.rows.iter().position(|r| {
                    r.as_ref()
                        .is_some_and(|v| v.side == c.side && v.path == c.path)
                }) {
                    // Review can point at an excluded edit with the same path.
                    if review {
                        list.select(i);
                    }
                } else {
                    missing = true;
                }
            }
            self.selection_changed();
            if !expired
                && !missing
                && let Some(port) = target.files
                && let Some(list) = &self.files
                && let Some(i) = self.work.rows.iter().position(|r| {
                    r.as_ref()
                        .is_some_and(|v| v.side == port.key.0 && v.path == port.key.1)
                })
            {
                port.apply(&list.table, i);
            }
        }
        if expired || missing {
            let notice = if expired && self.work.review_required {
                change.unwrap_or("Review the staged files again.")
            } else if expired {
                "Nothing is staged. Showing Changes."
            } else {
                "The previous file is no longer in this list. Check the current selection."
            };
            self.status.setStringValue(&ns(notice));
            self.restore_pane(Some(Pane::Rows));
        } else {
            self.work.anchor = target.diff;
            self.restore_pane(target.focus);
        }
    }
    /// Redraw for a newer snapshot without moving the reader or the keyboard.
    /// Builds and editors can change the checkout every second.
    pub(super) fn show_update(&mut self, s: Arc<Snapshot>) {
        // After a commit the list, not the emptied summary, takes the keyboard.
        let focus = (!self.work.focus_edits)
            .then(|| self.active_pane())
            .flatten();
        let files = self
            .files
            .as_ref()
            .filter(|_| !self.work.history)
            .and_then(|list| {
                Viewport::capture(&list.table, |i| {
                    let change = self.work.rows.get(i)?.as_ref()?;
                    Some((change.side, change.path.clone()))
                })
            });
        let place = self.refresh_anchor();
        self.show_changes(s);
        if !self.work.history {
            self.selection_changed();
            if let Some(port) = files
                && let Some(list) = &self.files
                && let Some(i) = self.work.rows.iter().position(|row| {
                    row.as_ref()
                        .is_some_and(|c| (c.side, &c.path) == (port.key.0, &port.key.1))
                })
            {
                port.apply(&list.table, i);
            }
        }
        // Used only if the same comparison loads again with the same bytes.
        // With no diff on screen yet, keep the position that is still waiting.
        if place.is_some() {
            self.work.anchor = place;
        }
        self.restore_pane(focus);
    }
    pub fn remember(&mut self) {
        let point = self.location();
        if self.work.back.last() != Some(&point) {
            self.work.back.push(point);
            if self.work.back.len() > 100 {
                self.work.back.remove(0);
            }
        }
        self.work.forward.clear()
    }
    pub(super) fn review_current(&self, s: &Arc<Snapshot>, command: isize) -> bool {
        self.allowed(command)
            && self.snapshot.as_ref().is_some_and(|v| Arc::ptr_eq(v, s))
            && !self.session.pending(Slot::Status)
            && !self.session.pending(Slot::Write)
    }

    pub fn allowed(&self, tag: isize) -> bool {
        if self.work.message.is_some()
            || self.preferences.is_some()
            || self.session.pending(Slot::Privacy)
        {
            return false;
        }
        if tag == DIAGNOSTICS {
            return !self.composing();
        }
        if tag == 0 || matches!(tag, NEW_WINDOW | NEW_TAB | HELP | SHORTCUTS) {
            return true;
        }
        if (tag != CANCEL && self.composing_message())
            || (self.composing()
                && matches!(tag, COMMIT | REVIEW | BACK | FORWARD | PALETTE | DISMISS))
        {
            return false;
        }
        if self.session.pending(Slot::Library) && matches!(tag, OPEN | INIT | CLONE | AMEND | MERGE)
        {
            return false;
        }
        if self.loading.is_some() {
            return matches!(tag, LIBRARY | CANCEL | DISMISS);
        }
        if self.stale_banner.is_some() {
            return matches!(tag, REFRESH | LIBRARY);
        }
        if tag == CANCEL {
            return self.session.pending(Slot::Setup) || self.session.pending(Slot::Write);
        }
        if self.session.pending(Slot::Setup) || self.session.pending(Slot::Write) {
            return false;
        }
        if tag == REVIEW_SETUP {
            return !self.session.pending(Slot::SetupNotices)
                && !self.session.pending(Slot::Library)
                && self.resolver.is_none()
                && self.panel.is_none();
        }
        if (NEXT_PANE..=NEXT_SECTION).contains(&tag) {
            return self.focus_allowed(tag);
        }
        if let Some(p) = &self.panel {
            return (tag == FIND && matches!(p.mode, Mode::Paths(..)))
                || (tag == CHANGES && self.checkout.as_ref().is_some_and(|r| !r.bare))
                || matches!(tag, BACK | DISMISS | HISTORY | REFRESH)
                || p.controls.iter().any(|b| b.tag() == tag && b.isEnabled());
        }
        if matches!(tag, EDIT_FILE | MERGE_FILE) {
            return !self.composing() && self.can_handoff(tag);
        }
        if let Some(r) = &self.resolver {
            return !self.session.pending(Slot::Export) && r.permits(tag);
        }
        if matches!(
            tag,
            OPEN | LIBRARY | INIT | CLONE | PREFERENCES | PALETTE | DISMISS | EXECUTE
        ) {
            return true;
        }
        let Some(s) = &self.snapshot else {
            return false;
        };
        if s.operation == Operation::MissingIndex
            && !self.work.history
            && matches!(
                tag,
                FIND | WIDER
                    | NARROWER
                    | RESET_DIVIDER
                    | EXPAND
                    | IGNORE_SPACE
                    | RESET_DIFF
                    | WHITESPACE
            )
        {
            return false;
        }
        let clean = s.status.clean();
        let idle = s.operation == Operation::Idle;
        let ready = idle && !s.repo.bare;
        let staged = s.status.changes.iter().any(|c| c.side == Side::Staged);
        let in_sequence = matches!(
            s.operation,
            Operation::Merge | Operation::Rebase | Operation::CherryPick | Operation::Revert
        );
        let current = self
            .work
            .current
            .as_ref()
            .filter(|_| !self.work.history && !self.work.review && self.work.patch.is_some());
        match tag {
            MOVE_UP | MOVE_DOWN | EDIT_STEP => false,
            SIDEBAR | WIDER | NARROWER | RESET_DIVIDER => true,
            SIDEBAR_WIDER..=SIDEBAR_RESET => self.work.chrome.outer.is_some(),
            BACK => !self.work.back.is_empty(),
            FORWARD => !self.work.forward.is_empty(),
            HISTORY | ACTIVITY | REFRESH | SETTINGS | SHOW_FOLDER | FIND | RECOVERY => true,
            CHANGES | TREES => !s.repo.bare,
            ALL => true,
            MORE => {
                self.work.history && !self.work.finished && !self.session.pending(Slot::History)
            }
            OPERATION_INFO => !idle,
            CONTINUE => s.continue_allowed(),
            SKIP => s.skip_allowed(),
            ABORT => in_sequence && !s.status.untracked_unknown,
            RESOLVE => {
                s.resolution_allowed()
                    && current.is_some_and(|c| {
                        c.side == Side::Conflict
                            && !c.submodule
                            && !s.features.aliases.contains(&c.path)
                            && self.conflict_selected(c)
                    })
            }
            REVIEW => staged && s.operation != Operation::MissingIndex,
            composer::SHOW_BODY => self.work.compose.body.is_some(),
            SHOW_COMMITTED => {
                !self.work.review && !self.work.history && self.work.committed.is_some()
            }
            COMMIT => {
                ready
                    && staged
                    && !self.work.review_required
                    && !self.work.history
                    && s.identity.is_some()
                    && matches!(s.status.head, Some(Head::Attached(..) | Head::Unborn(_)))
                    && self
                        .work
                        .compose
                        .subject
                        .as_ref()
                        .is_some_and(|f| !f.stringValue().to_string().trim().is_empty())
                    && (!self.work.review
                        || self.work.patch.as_ref().is_some_and(|p| {
                            p.comparison == arbor_domain::patch::Comparison::Staged
                        }))
            }
            PULL => ready && clean && s.status.upstream.is_some(),
            TRACK | SWITCH | REBASE => ready && clean,
            MERGE => ready && clean && matches!(s.status.head, Some(Head::Attached(..))),
            AMEND => {
                ready
                    && s.identity.is_some()
                    && arbor_app::operations::rewrite_branch_issue(s.status.head.as_ref()).is_none()
            }
            FILE if self.work.review => {
                ready
                    && self
                        .files
                        .as_ref()
                        .and_then(|f| self.work.rows.get(f.table.selectedRow() as usize))
                        .is_some_and(|c| {
                            c.as_ref().is_some_and(|v| {
                                v.side == Side::Staged && s.features.stage_limit(v, false).is_none()
                            })
                        })
            }
            HUNK => {
                self.partial_ready()
                    && self
                        .focused_hunk()
                        .is_some_and(|i| !self.work.folds.contains(i))
            }
            LINES => {
                self.partial_ready()
                    && self
                        .detail
                        .as_deref()
                        .is_some_and(|v| gutter::selection_count(v) > 0)
            }
            DISCARD => ready && !s.status.untracked_unknown && self.discard_ready(s),
            FILE => {
                ready
                    && current.is_some_and(|c| {
                        s.features.stage_limit(c, false).is_none() && c.side != Side::Conflict
                    })
            }
            STAGE_VISIBLE | UNSTAGE_VISIBLE => {
                self.session.tracked_preview().is_none()
                    && ready
                    && (!self.work.review || tag == UNSTAGE_VISIBLE)
                    && !self.work.history
                    && self.visible_issue(s, tag).is_none()
            }
            PICK | REVERT => {
                ready
                    && clean
                    && s.identity.is_some()
                    && matches!(s.status.head, Some(Head::Attached(..)))
                    && self
                        .history_target()
                        .is_some_and(|c| !c.shallow && c.parents.len() <= 1)
            }
            SAVE_STASH => {
                ready
                    && !clean
                    && !s.status.untracked_unknown
                    && s.features.stash_save_limit().is_none()
            }
            hunks::FOLD_HUNK => self.focused_hunk().is_some(),
            NEXT_HUNK | PREVIOUS_HUNK => {
                self.work.patch.is_some() && !self.work.document.hunks.is_empty()
            }
            DIFF_FIND => self.work.patch.is_some(),
            WRAP => self.detail.is_some() && self.work.other.is_none(),
            TOGGLE_SPLIT => {
                !s.repo.bare
                    && !self.work.review
                    && !self.work.history
                    && self
                        .work
                        .comparison_mode
                        .as_ref()
                        .is_some_and(|c| self.work.split || c.isEnabledForSegment(1))
            }
            EXPAND | IGNORE_SPACE | RESET_DIFF | WHITESPACE => {
                !self.work.history && !self.work.review && !s.repo.bare
            }
            OTHER_SIDE => current.is_some_and(|c| {
                s.status
                    .changes
                    .iter()
                    .any(|v| v.side != c.side && v.path == c.path)
            }),
            DESCRIBE_LINE => !self.composing() && self.has_diff_line(),
            COPY_LINES => {
                self.work.patch.is_some()
                    && self
                        .diff_side()
                        .is_some_and(|(v, _)| gutter::can_copy_lines(v))
            }
            COMPARE => {
                self.comparison_pair().is_some()
                    || self.work.compare.is_some() && self.commit_target().is_some()
            }
            BRANCH => ready && self.commit_target().is_some(),
            HIDE_REMOTE_LABELS => self.work.history,
            SCOPE_HISTORY => true,
            PARENT => self.history_target().is_some_and(|c| c.parents.len() > 1),
            COPY_COMMIT => self.history_target().is_some(),
            DETAILS | REVEAL | ENDPOINT | BLAME | FILE_HISTORY => self.commit_target().is_some(),
            PUSH => ready && matches!(s.status.head, Some(Head::Attached(..))),
            REPLACE => ready && arbor_app::operations::replacement_issue(s).is_none(),
            UPSTREAM | PUBLISH => {
                ready
                    && s.status.upstream.is_none()
                    && matches!(s.status.head, Some(Head::Attached(..)))
            }
            MODULES => !s.features.modules.is_empty(),
            _ => ready,
        }
    }
    pub fn navigate(&mut self, tag: isize) {
        match tag {
            SHOW_FOLDER => {
                if let Some(repo) = &self.checkout {
                    // Select the folder. Opening it would launch a checkout
                    // whose name and contents make it an application.
                    if !repo.root.canonical.to_str().is_some_and(|p| {
                        NSWorkspace::sharedWorkspace()
                            .selectFile_inFileViewerRootedAtPath(Some(&ns(p)), ns_string!(""))
                    }) {
                        ask(
                            "Cannot show the folder",
                            "The location may have moved or be unavailable.",
                            &["OK"],
                        );
                    }
                }
            }
            OTHER_SIDE => {
                if let (Some(current), Some(list)) = (&self.work.current, &self.files)
                    && let Some(i) = self.work.rows.iter().position(|row| {
                        row.as_ref()
                            .is_some_and(|v| v.path == current.path && v.side != current.side)
                    })
                {
                    list.select(i);
                    self.selection_changed()
                }
            }
            FIND => {
                if let Some(filter) = &self.work.filter {
                    self.window.makeFirstResponder(Some(filter));
                    // SAFETY: selecting the search field's own text accepts a nil sender.
                    unsafe { filter.selectText(None) }
                }
            }
            BACK | FORWARD => {
                let Some(s) = self.snapshot.clone().filter(|_| self.allowed(tag)) else {
                    return;
                };
                let point = self.location();
                let Some(target) = (if tag == BACK {
                    self.work.back.pop()
                } else {
                    self.work.forward.pop()
                }) else {
                    return;
                };
                if tag == BACK {
                    self.work.forward.push(point)
                } else {
                    self.work.back.push(point)
                }
                self.begin_navigation();
                self.restore_location(target, s);
            }
            PALETTE => self.open_palette(),
            DISMISS => self.dismiss(),
            _ => {}
        }
    }
}
