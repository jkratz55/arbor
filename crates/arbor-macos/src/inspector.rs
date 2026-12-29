//! Native history metadata view. Its response stream is independent of the
//! commit patch so a slow message cannot replace a later selection's diff.
use super::*;
use arbor_domain::{
    Oid,
    history::{Commit, CommitInfo},
};

pub(super) const CHOOSE_PARENT: isize = 191;
const PARENT_PAGE: usize = 32;

/// One menu belongs to a specific commit and ordered page of parents.
/// Keep the controls bounded even for unusually large octopus merges.
struct ParentPicker {
    commit: Oid,
    first: usize,
    ids: Vec<Oid>,
    control: Retained<NSPopUpButton>,
}

pub const COPY_COMMIT: isize = 148;
pub const SCOPE_HISTORY: isize = 149;
pub const HIDE_REMOTE_LABELS: isize = 150;
pub struct Inspector {
    pub body: Retained<NSTextView>,
    pub parent: Retained<NSTextField>,
    parent_area: Retained<NSView>,
    picker: RefCell<Option<ParentPicker>>,
    pub hash: Retained<NSButton>,
    pub stats: Retained<NSTextField>,
    pub compare: Retained<NSButton>,
    pub files: Retained<NSButton>,
    header: Retained<NSView>,
    headings: Vec<Retained<NSTextField>>,
    graph_width: Cell<f64>,
    hash_width: Cell<usize>,
    last_layout: Cell<Option<(f64, f64)>>,
}

/// Allocate additional monospaced columns if Git needs longer prefixes.
pub(super) fn hash_extra(digits: usize) -> f64 {
    digits.saturating_sub(11) as f64 * 9.
}

pub(super) fn metadata_columns(width: f64, digits: usize) -> [f64; 3] {
    let right = width - hash_extra(digits);
    [right - 365., right - 221., right - 106.]
}

impl Inspector {
    pub(super) fn set_columns(&self, graph_width: f64, digits: usize, filtered: bool) {
        self.graph_width.set(graph_width);
        self.hash_width.set(digits);
        self.headings[0].setHidden(filtered);
        self.last_layout.set(None);
    }

    pub(super) fn align_columns(&self, table: &NSTableView) {
        // One wide table column contains graph, subject, author, date and
        // ID. Include the inset and horizontal clip offset of the real cell.
        let cell = if table.numberOfRows() > 0 {
            table.frameOfCellAtColumn_row(0, 0)
        } else {
            table.rectOfColumn(0)
        };
        let frame = self.header.convertRect_fromView(cell, Some(table));
        let origin = frame.origin.x;
        let width = frame.size.width;
        let key = Some((origin, width));
        if self.last_layout.replace(key) == key {
            return;
        }
        let [author, date, id] = metadata_columns(width, self.hash_width.get());
        for (label, x) in self
            .headings
            .iter()
            .zip([8., self.graph_width.get(), author, date, id])
        {
            label.setFrameOrigin(NSPoint::new(origin + x, 7.));
        }
    }
    pub fn install(
        primary: &NSView,
        secondary: &NSView,
    ) -> (Self, Retained<NSView>, Retained<NSView>) {
        let p = primary.bounds().size;
        let s = secondary.bounds().size;
        let panel_width = if s.width >= 1000. { 365. } else { 302. };
        let left = view(rect(0., 0., panel_width, s.height));
        place(secondary, &left, left.frame(), TALL);
        fill(&left, &bar_color());
        tint(
            &left,
            rect(panel_width - 1., 0., 1., s.height),
            TALL,
            &NSColor::separatorColor(),
            0.,
        );
        let right = view(rect(panel_width, 0., s.width - panel_width, s.height));
        place(secondary, &right, right.frame(), WIDE | TALL);
        let body = editor(
            &left,
            rect(2., 49., panel_width - 5., (s.height - 108.).max(1.)),
            TALL,
            false,
            "Commit message and authorship",
        );
        body.setBackgroundColor(&bar_color());
        body.setFont(Some(&NSFont::systemFontOfSize(14.)));
        let hash = button(&left, "", rect(12., 10., 134., 32.), FIXED, COPY_COMMIT);
        hash.setBordered(false);
        hash.setAlignment(NSTextAlignment::Left);
        hash.setContentTintColor(Some(&action_color()));
        hash.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12., 0.25)));
        symbol(&hash, "doc.on.doc");
        let parent_area = view(rect(134., 10., panel_width - 146., 32.));
        place(&left, &parent_area, parent_area.frame(), FIXED);
        let parent = label(
            &parent_area,
            "",
            rect(0., 5., parent_area.bounds().size.width, 21.),
            FIXED,
            12.,
            false,
        );
        parent.setTextColor(Some(&secondary_color()));
        parent.setAlignment(NSTextAlignment::Right);
        parent.setSelectable(true);
        let r = right.bounds().size;
        let stats = label(
            &right,
            "Patch",
            rect(16., r.height - 36., (r.width - 263.).max(30.), 24.),
            TOP | WIDE,
            14.,
            true,
        );
        let compare = button(
            &right,
            "Compare",
            rect(r.width - 237., r.height - 40., 101., 32.),
            TOP | RIGHT,
            COMPARE,
        );
        compare.setToolTip(Some(ns_string!(
            "Select two commits or use Set Comparison Start."
        )));
        compare.setEnabled(false);
        let files = button(
            &right,
            "File History…",
            rect(r.width - 133., r.height - 40., 120., 32.),
            TOP | RIGHT,
            FILE_HISTORY,
        );
        files.setEnabled(false);
        tint(
            &right,
            rect(0., r.height - 51., r.width, 1.),
            TOP | WIDE,
            &NSColor::separatorColor(),
            0.,
        );
        let header = view(rect(0., p.height - 95., p.width, 35.));
        header.setClipsToBounds(true);
        fill(&header, &bar_color());
        place(primary, &header, header.frame(), TOP | WIDE);
        let mut headings = vec![];
        for (name, x, width) in [
            ("Graph", 18., 64.),
            ("Commit", 98., 180.),
            ("Author", p.width - 375., 132.),
            ("Date", p.width - 231., 100.),
            ("ID", p.width - 116., 96.),
        ] {
            let field = label(&header, name, rect(x, 7., width, 21.), FIXED, 12., true);
            field.setTextColor(Some(&secondary_color()));
            headings.push(field);
        }
        (
            Self {
                body,
                parent,
                parent_area,
                picker: RefCell::default(),
                hash,
                stats,
                compare,
                files,
                header,
                headings,
                graph_width: Cell::new(65.),
                hash_width: Cell::new(9),
                last_layout: Cell::new(None),
            },
            left,
            right,
        )
    }
    fn remove_picker(&self) {
        if let Some(p) = self.picker.take() {
            p.control.removeFromSuperview();
        }
    }
    pub(super) fn enable_parent(&self, enabled: bool) {
        if let Some(p) = self.picker.borrow().as_ref()
            && p.control.isEnabled() != enabled
        {
            p.control.setEnabled(enabled);
        }
    }

    pub(super) fn bind_parent(&self, c: &Commit, selected: usize, enabled: bool) {
        let count = c.parents.len();
        self.parent.setHidden(count > 1);
        if count < 2 {
            self.remove_picker();
            let (title, help) = match c.parents.first() {
                Some(id) => (format!("Parent  {}", id.short()), id.full().to_string()),
                None if c.shallow => (
                    "Shallow boundary".into(),
                    "The parent is outside this clone.".into(),
                ),
                None => ("Root commit".into(), "This commit has no parent.".into()),
            };
            self.parent.setStringValue(&ns(&title));
            self.parent.setToolTip(Some(&ns(&help)));
            return;
        }
        let first = selected / PARENT_PAGE * PARENT_PAGE;
        let ids = &c.parents[first..(first + PARENT_PAGE).min(count)];
        let reuse = self
            .picker
            .borrow()
            .as_ref()
            .is_some_and(|p| p.commit == c.id && p.first == first && p.ids == ids);
        if !reuse {
            self.remove_picker();
            let frame = self.parent_area.bounds();
            let control =
                NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mt()), frame, false);
            control.setControlSize(NSControlSize::Small);
            control.setFont(Some(&NSFont::systemFontOfSize(12.)));
            control.setAutoenablesItems(false);
            control.setTag(CHOOSE_PARENT);
            // SAFETY: Arbor's delegate handles this control through the responder chain.
            unsafe { control.setAction(Some(sel!(invoke:))) };
            for (i, id) in ids.iter().enumerate() {
                let n = first + i + 1;
                control.addItemWithTitle(&ns(&format!("Parent {n}  ·  {}", id.short())));
                if let Some(item) = control.itemAtIndex(i as isize) {
                    item.setToolTip(Some(&ns(&format!("Parent {n} of {count}\n{}", id.full()))));
                }
            }
            if count > PARENT_PAGE {
                control.addItemWithTitle(ns_string!("Go to parent number…"));
            }
            place(&self.parent_area, &control, frame, FIXED);
            self.picker.replace(Some(ParentPicker {
                commit: c.id.clone(),
                first,
                ids: ids.to_vec(),
                control,
            }));
        }
        let picker = self.picker.borrow();
        let p = picker.as_ref().unwrap();
        let index = (selected - first) as isize;
        if p.control.indexOfSelectedItem() != index {
            p.control.selectItemAtIndex(index);
        }
        let value = format!(
            "Parent {} of {count}    ·    {}",
            selected + 1,
            c.parents[selected].full()
        );
        p.control.setEnabled(enabled);
        p.control
            .setAccessibilityLabel(Some(ns_string!("Compare merge with parent")));
        p.control.setAccessibilityHelp(Some(&ns(&value)));
        p.control.setToolTip(Some(&ns(&value)));
    }

    #[cfg(debug_assertions)]
    pub(super) fn parent_picker(&self) -> Option<Retained<NSPopUpButton>> {
        self.picker.borrow().as_ref().map(|p| p.control.clone())
    }

    #[cfg(debug_assertions)]
    pub(super) fn check_heading(&self, table: &NSTableView) {
        let cell = table.viewAtColumn_row_makeIfNecessary(0, 0, true).unwrap();
        for (i, field) in [(2, 1), (3, 3), (4, 2)] {
            let heading = self.headings[i].frame().origin.x;
            let text = cell.subviews().objectAtIndex(field);
            let x = self
                .header
                .convertRect_fromView(text.bounds(), Some(&text))
                .origin
                .x;
            assert!(
                (heading - x).abs() < 0.5,
                "Column {i} heading {heading}, text {x}"
            );
        }
    }

    pub fn clear(&self) {
        self.body.setString(ns_string!(""));
        self.parent.setStringValue(ns_string!(""));
        self.hash.setTitle(ns_string!(""));
        self.stats.setStringValue(ns_string!(""));
        self.hash.setHidden(true);
        self.parent.setHidden(true);
        self.remove_picker();
        self.compare.setEnabled(false);
        self.files.setEnabled(false);
    }
}

impl Window {
    pub(super) fn choose_parent(&mut self, sender: &NSPopUpButton) {
        let Some(inspector) = &self.work.inspector else {
            return;
        };
        let Some((start, len, index)) = inspector.picker.borrow().as_ref().and_then(|p| {
            if &*p.control != sender
                || sender.window().as_deref() != Some(&self.window)
                || self.work.selected_commit.as_ref() != Some(&p.commit)
            {
                return None;
            }
            let index = usize::try_from(sender.indexOfSelectedItem()).ok()?;
            Some((p.first, p.ids.len(), index))
        }) else {
            return;
        };
        // Restore the previous selection even when AppKit delivered the
        // action between a row/filter change and the next event-loop tick.
        let Some(old) = self.work.parent.checked_sub(start).filter(|&i| i < len) else {
            return;
        };
        sender.selectItemAtIndex(old as isize);
        if !sender.isEnabled()
            || sender.isHiddenOrHasHiddenAncestor()
            || !self.allowed(PARENT)
            || !self.file_filter_current()
            || self.palette.is_some()
        {
            return;
        }
        let Some(commit) = self.history_target() else {
            return;
        };
        if self.work.selected_commit.as_ref() != Some(&commit.id) {
            return;
        }
        let count = commit.parents.len();
        let next = if index < len {
            start + index
        } else if index == len && count > PARENT_PAGE {
            let (panel, field) = prompt_panel(
                "Choose a merge parent",
                &format!(
                    "Enter a parent number from 1 to {count} for {}.",
                    commit.id.short()
                ),
                "Parent number",
                "Compare",
            );
            field.setAccessibilityLabel(Some(ns_string!("Parent number")));
            #[cfg(debug_assertions)]
            if self.probe && self.ticks == 954 {
                field.setStringValue(ns_string!("44"));
                recovery::probe_confirm(&panel, "Compare");
            }
            let Some(text) = modal_input::field(&panel, &field) else {
                return;
            };
            let Some(i) = text
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|v| v.checked_sub(1))
                .filter(|v| *v < count)
            else {
                self.status
                    .setStringValue(&ns(&format!("Enter a parent number from 1 to {count}.")));
                return;
            };
            i
        } else {
            return;
        };
        self.compare_parent(next);
    }

    pub fn commit_info(&self, info: &CommitInfo) {
        if !self.work.history || self.work.selected_commit.as_ref() != Some(&info.id) {
            return;
        }
        let Some(inspector) = &self.work.inspector else {
            return;
        };
        let body = info
            .message
            .split_once('\n')
            .map_or("", |(_, text)| text.trim_start_matches('\n'));
        let mut text = if body.is_empty() {
            String::new()
        } else {
            format!("{body}\n\n")
        };
        if info.shallow {
            text.insert_str(0, "Earlier history is outside this clone.\n\n");
        }
        text.push_str(&format!("Author   {}\n{}", info.author, info.authored));
        if info.author != info.committer || info.authored != info.committed {
            text.push_str(&format!(
                "\n\nCommitted by   {}\n{}",
                info.committer, info.committed
            ));
        }
        if info.parents.len() > 1 && !info.shallow {
            use std::fmt::Write;
            // Full IDs remain selectable. Only use subjects already in
            // the page cache and preserve the commit's actual parent order.
            let mut subjects = info
                .parents
                .iter()
                .map(|id| (id, None))
                .collect::<std::collections::HashMap<_, _>>();
            for item in &self.work.history_data {
                if let Some(slot) = subjects.get_mut(&item.id) {
                    *slot = Some(item.subject.as_str());
                }
            }
            for (n, id) in info.parents.iter().enumerate() {
                write!(text, "\n\nParent {}", n + 1).unwrap();
                if let Some(subject) = subjects[id] {
                    text.push_str("    ·    ");
                    text.extend(subject.chars().take(100));
                }
                write!(text, "\n{}", id.full()).unwrap();
            }
        }
        inspector.body.setString(&ns(&text));
        inspector.body.scrollRangeToVisible(NSRange::new(0, 0));
    }
    /// Native selection can change between timer ticks. Resolve the current
    /// table row before accepting any command that needs exactly one ID.
    pub fn history_target(&self) -> Option<&arbor_domain::history::Commit> {
        if !self.work.history || self.work.restore_history.is_some() {
            return None;
        }
        let table = &self.files.as_ref()?.table;
        if table.numberOfSelectedRows() != 1 {
            return None;
        }
        let index = *self.work.filtered.get(table.selectedRow() as usize)?;
        self.work.history_data.get(index)
    }
    pub fn commit_target(&self) -> Option<&Oid> {
        if self.work.history {
            self.history_target().map(|commit| &commit.id)
        } else {
            self.snapshot.as_ref()?.status.head.as_ref()?.oid()
        }
    }
    pub fn comparison_pair(&self) -> Option<(Oid, Oid)> {
        if !self.work.history {
            return None;
        }
        let selected = self.files.as_ref()?.table.selectedRowIndexes();
        if selected.count() != 2 {
            return None;
        }
        let at = |row: usize| {
            self.work
                .history_data
                .get(*self.work.filtered.get(row)?)
                .map(|c| c.id.clone())
        };
        Some((at(selected.lastIndex())?, at(selected.firstIndex())?))
    }
    pub fn copy_commit(&self) {
        let Some(id) = self.history_target().map(|c| &c.id) else {
            return;
        };
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        // SAFETY: this exported system constant names the UTF-8 string pasteboard type.
        if pasteboard.setString_forType(&ns(id.full()), unsafe { NSPasteboardTypeString }) {
            self.status
                .setStringValue(&ns(&format!("Copied full commit ID    {}", id.short())));
        }
    }
    pub fn choose_scope(&mut self) {
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        let mut choices = vec!["All branches and tags".to_owned()];
        let mut targets = vec![Scope::All];
        if let Some(id) = s.status.head.as_ref().and_then(arbor_domain::Head::oid) {
            choices.push(format!("Current HEAD    ·    {}", id.short()));
            targets.push(Scope::Current);
        }
        for r in &s.refs {
            choices.push(arbor_domain::display_bytes(&r.name));
            targets.push(Scope::Named(r.name.clone()));
        }
        let Some(i) = choose(
            "History scope",
            "Show commits reachable from this tip. Your checkout stays unchanged.",
            &choices,
            "Show",
        ) else {
            return;
        };
        let Some(target) = targets.get(i) else { return };
        self.open_scope(target.clone(), s)
    }

    pub fn open_scope(&mut self, scope: Scope, s: Arc<Snapshot>) {
        self.begin_navigation();
        self.remember();
        self.work.forget_commit();
        self.work.selected_commit = if scope == Scope::All {
            None
        } else {
            scope.tips(s.status.head.as_ref(), &s.refs).pop()
        };
        self.work.scope = scope;
        self.work.query.clear();
        self.work.history = true;
        self.work.review = false;
        self.show_changes(s)
    }
}
