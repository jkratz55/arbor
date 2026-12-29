use super::*;
use arbor_app::operations::{Action, Plan};
use arbor_domain::{
    conflict::{Conflict, labels},
    patch::Patch,
};

mod code;
#[cfg(debug_assertions)]
mod probe;
pub const RESOLVE: isize = 33;

/// Marks what a diff would mark. The bytes that Git stages stay the same.
fn show_code(view: &NSTextView, text: &str) {
    let shown: String = arbor_domain::visible::characters(text).collect();
    view.setString(&ns(&shown));
    code_style(view);
}
/// Shows a file, with its tabs and direction as in a diff.
pub(super) fn inspect_code(title: &str, description: &str, body: &str) {
    let panel = NSAlert::new(mt());
    panel.setMessageText(&ns(title));
    panel.setInformativeText(&ns(description));
    let area = view(rect(0., 0., 690., 365.));
    let text = editor(&area, area.bounds(), WIDE | TALL, false, title);
    show_code(&text, body);
    panel.setAccessoryView(Some(&area));
    panel.addButtonWithTitle(ns_string!("Close"));
    panel.runModal();
}
pub fn inspect_text(
    title: &str,
    description: &str,
    initial: &str,
    verb: Option<&str>,
) -> Option<String> {
    let panel = NSAlert::new(mt());
    panel.setMessageText(&ns(title));
    panel.setInformativeText(&ns(description));
    let area = view(rect(0., 0., 690., 365.));
    let text = editor(&area, area.bounds(), WIDE | TALL, verb.is_some(), title);
    text.setString(&ns(initial));
    panel.setAccessoryView(Some(&area));
    panel.addButtonWithTitle(&ns(if verb.is_some() { "Cancel" } else { "Close" }));
    if let Some(verb) = verb {
        panel.addButtonWithTitle(&ns(verb));
        modal_input::text(&panel, &text)
    } else {
        panel.runModal();
        None
    }
}
pub fn inspect_patch(patch: &Patch) {
    comparison_panel(patch).runModal();
}
pub(super) fn comparison_panel(patch: &Patch) -> Retained<NSAlert> {
    let panel = NSAlert::new(mt());
    panel.setMessageText(&ns(&if patch.limitation.is_some() {
        "Compare    Limited preview".to_owned()
    } else {
        format!("Compare    +{}   −{}", patch.added, patch.deleted)
    }));
    if let arbor_domain::patch::Comparison::Commit { target, parent } = &patch.comparison {
        panel.setInformativeText(&ns(&format!(
            "{} → {}",
            parent
                .as_ref()
                .map_or("Empty tree", arbor_domain::Oid::short),
            target.short()
        )));
    }
    let area = view(rect(0., 0., 740., 420.));
    let text = patch_editor(&area, area.bounds(), WIDE | TALL, "Comparison");
    diff::Document::default().paint(&text, patch);
    panel.setAccessoryView(Some(&area));
    panel.addButtonWithTitle(ns_string!("Close"));
    panel
}

pub fn commit_mismatch(mismatch: &arbor_app::operations::CommitMismatch) -> Retained<NSAlert> {
    let panel = NSAlert::new(mt());
    panel.setAlertStyle(NSAlertStyle::Critical);
    panel.setMessageText(&ns(mismatch.title()));
    panel.setInformativeText(&ns(&format!(
        "{} {} Check History and Activity before committing again.",
        if mismatch.confirmed_exit {
            "Git reported success."
        } else {
            "HEAD changed without a confirmed result."
        },
        mismatch.explanation()
    )));
    let height = if mismatch.different_tree { 358. } else { 106. };
    let area = view(rect(0., 0., 740., height));
    fill(&area, &NSColor::windowBackgroundColor());
    label(
        &area,
        if mismatch.different_tree {
            "Changes since review"
        } else {
            "File contents and modes match"
        },
        rect(14., height - 38., 706., 25.),
        TOP | WIDE,
        16.,
        true,
    );
    for (n, (field, id)) in [
        ("Approved tree", &mismatch.approved_tree),
        ("Observed commit", &mismatch.observed),
    ]
    .into_iter()
    .enumerate()
    {
        let y = height - 66. - n as f64 * 23.;
        label(&area, field, rect(14., y, 136., 22.), TOP, 13., true);
        let value = label(
            &area,
            id.full(),
            rect(151., y, 574., 22.),
            TOP | WIDE,
            13.,
            false,
        );
        value.setSelectable(true);
        value.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)));
        value.setAccessibilityLabel(Some(&ns(field)));
    }
    if mismatch.different_tree {
        let text = patch_editor(
            &area,
            rect(0., 0., 740., 256.),
            WIDE | TALL,
            "Changes since review",
        );
        diff::Document::default().paint(&text, &mismatch.patch);
    }
    panel.setAccessoryView(Some(&area));
    panel.addButtonWithTitle(ns_string!("Close"));
    panel
}

impl Window {
    // A native selection or filter may change between delivery of the
    // worker answer and the timer that normally updates work.current.
    pub(super) fn conflict_selected(&self, change: &arbor_domain::Change) -> bool {
        !self.work.history
            && !self.work.review
            && self.stale_banner.is_none()
            && self.work.current.as_ref() == Some(change)
            && self
                .work
                .filter
                .as_ref()
                .is_some_and(|f| f.stringValue().to_string() == self.work.query)
            && self.files.as_ref().is_some_and(|files| {
                files.table.numberOfSelectedRows() == 1
                    && self
                        .work
                        .rows
                        .get(files.table.selectedRow() as usize)
                        .and_then(Option::as_ref)
                        == Some(change)
            })
    }

    pub fn resolve_selected(&mut self) {
        if let Some(s) = &self.snapshot
            && let Some(change) = &self.work.current
            && self.conflict_selected(change)
            && s.resolution_allowed()
            && !change.submodule
            && change.side == arbor_domain::Side::Conflict
        {
            self.session
                .request(Query::Conflict(s.clone(), change.clone()))
        }
    }
}

mod layout;
mod whole;
fn markers_ok(value: &[u8], size: usize) -> bool {
    !arbor_domain::conflict::has_markers(value, size)
        && !arbor_domain::conflict::has_markers(value, 7)
        || ask(
            "Conflict markers remain",
            "Confirm these marker-like lines belong in the file.",
            &["Cancel", "Keep Markers"],
        ) == 1
}
use arbor_app::Slot;
use arbor_domain::{
    Side,
    conflict::{Choice, Decisions, RegionContext},
};
pub(super) const PREVIOUS: isize = 100;
pub(super) const NEXT: isize = 101;
const RECHECKING: &str = "Rechecking the working file and index…";
const CHECKING: &str = "Checking this conflict again. Your choices are kept.";
const TAKE_LEFT: isize = 102;
const TAKE_RIGHT: isize = 103;
const BOTH: isize = 104;
const REVERSE: isize = 105;
const ACCEPT_REGION: isize = 106;
const SAVE_RESULT: isize = 107;
const SHOW_BASE: isize = 108;
const SHOW_DISK: isize = 109;
const EXPORT_DRAFT: isize = 110;
const OPEN_CONFLICT: isize = 111;
pub(super) const REVEAL_PATH: isize = 112;

pub(super) const RESOLUTION_MENU: isize = 192;

pub(super) fn install_menu(parent: &NSMenuItem) {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mt()), ns_string!("Conflict Editor"));
    parent.setSubmenu(Some(&menu));
    for (title, tag, key) in [
        ("Previous Region", PREVIOUS, ""),
        ("Next Region", NEXT, ""),
        ("Use Left", TAKE_LEFT, "1"),
        ("Use Right", TAKE_RIGHT, "2"),
        ("Use Left then Right", BOTH, ""),
        ("Use Right then Left", REVERSE, ""),
        ("Accept Region", ACCEPT_REGION, "\r"),
        ("Save and Stage…", SAVE_RESULT, "\r"),
        ("Show Common Base", SHOW_BASE, ""),
        ("Review Current File…", SHOW_DISK, ""),
        ("Save Draft As…", EXPORT_DRAFT, ""),
        ("Open Selected Conflict", OPEN_CONFLICT, ""),
        ("Reveal Conflict in Finder", REVEAL_PATH, ""),
    ] {
        // SAFETY: the application delegate validates and handles invoke:.
        let item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(&ns(title), Some(sel!(invoke:)), &ns(key))
        };
        item.setTag(tag);
        if !key.is_empty() {
            item.setKeyEquivalentModifierMask(
                NSEventModifierFlags::Command
                    | if tag == SAVE_RESULT {
                        NSEventModifierFlags::Shift
                    } else {
                        NSEventModifierFlags::Option
                    },
            );
        }
    }
}

pub struct Resolver {
    s: Arc<Snapshot>,
    data: Arc<Conflict>,
    decisions: Decisions,
    context: Option<RegionContext>,
    controls: layout::Controls,
    reviewing: bool,
    touched: bool,
    pub(super) stale: bool,
    /// Check again after a failed read instead of giving up the draft.
    recheck: Option<std::time::Instant>,
    failures: u8,
}
impl Resolver {
    /// Edits elsewhere in the checkout cannot affect this conflict. Compare
    /// everything that could, then load its stages and disk file again.
    pub(super) fn still_applies(&self, now: &Snapshot) -> bool {
        let conflicts = |s: &Snapshot| -> Vec<arbor_domain::Change> {
            s.status
                .changes
                .iter()
                .filter(|c| c.side == Side::Conflict)
                .cloned()
                .collect()
        };
        let old = &self.s;
        !self.stale
            && now.repo == old.repo
            && now.operation == old.operation
            && now.status.head == old.status.head
            && now.sequence == old.sequence
            && conflicts(now) == conflicts(old)
    }
    pub(super) fn selected_path(&self) -> isize {
        self.controls.files.table.selectedRow()
    }
    pub(super) fn permits(&self, tag: isize) -> bool {
        if NSTextInputClient::hasMarkedText(&*self.controls.result) {
            return false;
        }
        match tag {
            BACK | CHANGES | DISMISS | REFRESH | PALETTE | EXPORT_DRAFT | SHOW_BASE | SHOW_DISK
            | REVEAL_PATH => true,
            PREVIOUS..=ACCEPT_REGION => !self.reviewing,
            SAVE_RESULT => self.reviewing && !self.stale,
            SKIP => !self.stale && self.s.skip_allowed(),
            ABORT => {
                !self.stale
                    && matches!(
                        self.s.operation,
                        arbor_domain::Operation::Rebase
                            | arbor_domain::Operation::Merge
                            | arbor_domain::Operation::CherryPick
                            | arbor_domain::Operation::Revert
                    )
            }
            OPERATION_INFO => !self.stale && self.s.operation != arbor_domain::Operation::Idle,
            OPEN_CONFLICT => {
                !self.stale
                    && self
                        .s
                        .status
                        .changes
                        .iter()
                        .filter(|c| c.side == Side::Conflict)
                        .nth(self.selected_path() as usize)
                        .is_some_and(|c| *c != self.data.change)
            }
            _ => false,
        }
    }
    pub(super) fn reason(&self, tag: isize) -> &'static str {
        match tag {
            SAVE_RESULT | SKIP | ABORT | OPEN_CONFLICT | OPERATION_INFO if self.stale => {
                "Reload the changed checkout first."
            }
            SAVE_RESULT => "Accept all regions and review the complete result first.",
            PREVIOUS..=ACCEPT_REGION => "The entire file is now open for review.",
            OPEN_CONFLICT => "Select a different unresolved path first.",
            _ => "Return to Changes from the conflict editor first.",
        }
    }
    pub fn focus_targets(&self) -> [&NSView; 4] {
        [
            &self.controls.files.table,
            &self.controls.inputs[0],
            &self.controls.inputs[1],
            &self.controls.result,
        ]
    }
    pub fn change(&self) -> arbor_domain::Change {
        self.data.change.clone()
    }
    /// What to do next, from the state now. A recheck only replaces it briefly.
    fn guide(&self) {
        if self.stale {
            return;
        }
        self.controls.status.setStringValue(&ns(if self.reviewing {
            "Review the complete result. Saving stages this file and keeps Git paused."
        } else if self.decisions.accepted() {
            "Accepted. Editing this region requires accepting it again."
        } else {
            "Edit the marked region or choose a side. Context is read-only."
        }));
    }
    fn render(&mut self, manual: Option<&str>) {
        let p = &self.data.proposal;
        self.reviewing = manual.is_some() || self.decisions.remaining() == 0;
        self.guide();
        let region = p
            .regions
            .get(self.decisions.position())
            .filter(|_| !self.reviewing);
        for button in &self.controls.choices {
            button.setEnabled(!self.reviewing)
        }
        let text = if let Some(r) = region {
            self.controls.progress.setStringValue(&ns(&format!(
                "Result    ·    Region {} of {}    ·    {} left",
                self.decisions.position() + 1,
                p.regions.len(),
                self.decisions.remaining()
            )));
            layout::paint(
                &self.controls.inputs[0],
                &self.data.sources[1],
                Some(&r.left),
                code::Mark::Left,
            );
            layout::paint(
                &self.controls.inputs[1],
                &self.data.sources[2],
                Some(&r.right),
                code::Mark::Right,
            );
            self.decisions.text().unwrap_or_default().to_owned()
        } else {
            self.controls
                .progress
                .setStringValue(ns_string!("Result    ·    Review entire file"));
            for (v, s) in self.controls.inputs.iter().zip(&self.data.sources[1..]) {
                layout::paint(v, s, None, code::Mark::Left)
            }
            manual
                .map(str::to_owned)
                .or_else(|| self.decisions.finish(p))
                .unwrap_or_default()
        };
        let result = &self.controls.result;
        result.breakUndoCoalescing();
        if let Some(manager) = result.undoManager() {
            // ResolutionEditor owns this stack, including AppKit's private text storage targets.
            manager.removeAllActions();
        }
        self.context = region.and_then(|_| self.decisions.context(p));
        if let Some(c) = &self.context {
            let active = NSRange::new(c.before.encode_utf16().count(), text.encode_utf16().count());
            code::present(
                result,
                &c.display(&text),
                c.first_line,
                Some((active, code::Mark::Decision)),
            );
            result.setAccessibilityHelp(Some(ns_string!("Only the current region is editable. Select All selects this region. Accept every region to edit the complete file.")));
        } else {
            code::present(result, &text, 1, None);
            result.setAccessibilityHelp(Some(ns_string!(
                "Review and edit the complete file before saving."
            )));
            // Save writes the editor's text. Never start from an altered copy.
            if result.string().to_string() != text {
                self.stale = true;
                self.outdated();
                self.controls.status.setStringValue(ns_string!(
                    "The editor cannot show this text exactly. Resolve the file in another app."
                ));
                return;
            }
        }
        self.controls.save.setEnabled(self.reviewing && !self.stale);
        if self.stale {
            self.outdated()
        }
    }
    fn sync_buttons(&self, busy: bool, handoff: bool) {
        self.controls.external.setEnabled(!busy && handoff);
        for b in self
            .controls
            .commands
            .iter()
            .chain(&self.controls.choices)
            .chain([&self.controls.save])
        {
            b.setEnabled(!busy && self.permits(b.tag()));
        }
    }
    pub(super) fn outdated(&mut self) {
        self.stale = true;
        self.controls
            .files_title
            .setStringValue(ns_string!("Files at opening"));
        self.controls
            .files
            .table
            .setAccessibilityLabel(Some(ns_string!("Conflict paths at opening")));
        self.controls.operation.setStringValue(ns_string!(
            "Earlier version    /    Reload to check Git status"
        ));
        if let Some(button) = self.controls.commands.iter().find(|b| b.tag() == SHOW_DISK) {
            button.setTitle(ns_string!("Original File"));
        }
        self.sync_buttons(false, false);
        self.controls.status.setStringValue(ns_string!(
            "File or index changed. Save your draft separately or reload."
        ));
        self.controls
            .status
            .setTextColor(Some(&NSColor::systemOrangeColor()));
    }
    fn edit(&mut self) -> bool {
        if !self.reviewing {
            let displayed = self.controls.result.string().to_string();
            let Some(text) = self
                .context
                .as_ref()
                .and_then(|c| c.extract(&displayed))
                .map(str::to_owned)
            else {
                self.touched = true;
                self.controls.status.setStringValue(ns_string!(
                    "Context changed. Undo that edit or copy the text before reloading."
                ));
                return false;
            };
            self.touched |= self.decisions.text() != Some(&text);
            let accepted = self.decisions.accepted();
            self.decisions.change(text);
            if accepted && !self.decisions.accepted() {
                self.controls.progress.setStringValue(&ns(&format!(
                    "Result    ·    Region {} of {}    ·    {} left",
                    self.decisions.position() + 1,
                    self.data.proposal.regions.len(),
                    self.decisions.remaining()
                )));
                if !self.stale {
                    self.controls.status.setStringValue(ns_string!(
                        "This region changed. Accept the revised result before staging."
                    ));
                }
            }
        }
        true
    }
    fn draft(&mut self) -> String {
        self.edit();
        if self.reviewing {
            self.controls.result.string().to_string()
        } else {
            self.decisions
                .draft(&self.data.proposal)
                .expect("one decision per region")
        }
    }
    pub fn can_leave(&mut self) -> bool {
        if NSTextInputClient::hasMarkedText(&*self.controls.result) {
            return false;
        }
        self.edit();
        (!self.touched && !self.reviewing)
            || ask(
                "Leave this resolution?",
                "Unsaved edits and region choices will be lost. Use Save Draft As to keep a copy outside the checkout.",
                &["Keep Editing", "Discard Draft"],
            ) == 1
    }
}
impl Window {
    pub fn resolve_dialog(&mut self, s: Arc<Snapshot>, data: Arc<Conflict>) {
        if let Some(r) = &mut self.resolver {
            r.failures = 0;
            r.recheck = None;
            // Leave any other message in place, such as what to undo.
            let shown = r.controls.status.stringValue().to_string();
            if [RECHECKING, CHECKING].contains(&shown.as_str()) {
                r.guide();
            }
            if r.data != data || !r.still_applies(&s) {
                r.outdated()
            } else if r.s != s {
                // Same conflict in a newer snapshot. Keep every decision.
                r.s = s.clone();
                self.snapshot = Some(s);
            }
            return;
        }
        if self.snapshot.as_ref() != Some(&s)
            || self.session.pending(Slot::Write)
            || !self.conflict_selected(&data.change)
        {
            return;
        }
        self.dismiss();
        self.save_message();
        self.work.compose.retire_fields();
        for slot in [
            Slot::Detail,
            Slot::History,
            Slot::Status,
            Slot::Activity,
            Slot::Library,
        ] {
            self.session.invalidate(slot)
        }
        let controls = layout::Controls::mount(&self.canvas(), &s, &data);
        self.status = controls.status.clone();
        let mut r = Resolver {
            s,
            context: None,
            decisions: Decisions::new(&data.proposal),
            data,
            controls,
            reviewing: false,
            touched: false,
            stale: false,
            recheck: None,
            failures: 0,
        };
        r.render(None);
        self.window.makeFirstResponder(Some(&r.controls.result));
        self.resolver = Some(r);
    }
    pub fn resolver_command(&mut self, tag: isize) {
        if self.session.pending(Slot::Write) || self.session.pending(Slot::Export) {
            return;
        }
        let Some(r) = &mut self.resolver else { return };
        if !r.permits(tag) {
            return;
        }
        if tag == PALETTE {
            self.open_palette();
            return;
        }
        if !r.edit() && !matches!(tag, BACK | CHANGES | DISMISS | REFRESH) {
            return;
        }
        match tag {
            BACK | CHANGES | DISMISS | REFRESH | OPEN_CONFLICT => {
                let selected = if tag == OPEN_CONFLICT {
                    let index = r.controls.files.table.selectedRow();
                    let Some(change) =
                        r.s.status
                            .changes
                            .iter()
                            .filter(|c| c.side == Side::Conflict)
                            .nth(index as usize)
                            .filter(|c| **c != r.data.change)
                            .cloned()
                    else {
                        return;
                    };
                    Some(change)
                } else {
                    None
                };
                if !r.can_leave() {
                    return;
                }
                let s = r.s.clone();
                self.resolver = None;
                self.session.invalidate(Slot::Inventory);
                if selected.is_some() {
                    self.work.query.clear();
                }
                self.show_changes(s.clone());
                if let Some(c) = selected {
                    self.work.current = Some(c.clone());
                    if let Some(i) = self.work.rows.iter().position(|v| v.as_ref() == Some(&c))
                        && let Some(l) = &self.files
                    {
                        l.select(i)
                    }
                    self.resolve_selected()
                } else {
                    self.refresh()
                }
            }
            ABORT | SKIP => {
                if !r.can_leave() {
                    return;
                }
                self.sync_command(tag);
                if self.session.pending(Slot::Write) {
                    if let Some(r) = &self.resolver {
                        r.sync_buttons(true, false);
                        r.controls.result.setEditable(false);
                    }
                    self.session.invalidate(Slot::Inventory)
                }
            }
            SHOW_BASE => {
                inspect_code(
                    "Common base",
                    &format!(
                        "{}   ·   Blob {}",
                        r.data.change.path.display(),
                        r.data.stages[0].short()
                    ),
                    &r.data.sources[0],
                );
            }
            SHOW_DISK => {
                if confirm_code(
                    "Original working file",
                    "The disk contents when you opened this resolution. Using this file replaces the draft and all region choices. Review every conflict before staging.",
                    &r.data.disk,
                    "Use Entire File",
                ) {
                    r.touched = true;
                    let disk = r.data.disk.clone();
                    r.render(Some(&disk));
                }
            }
            REVEAL_PATH => {
                use std::os::unix::ffi::OsStrExt;
                let p =
                    r.s.repo
                        .root
                        .canonical
                        .join(std::ffi::OsStr::from_bytes(r.data.change.path.bytes()));
                let path = p.to_str().map(ns);
                NSWorkspace::sharedWorkspace().selectFile_inFileViewerRootedAtPath(
                    path.as_deref(),
                    &ns(&r.s.repo.root.canonical.to_string_lossy()),
                );
            }
            EXPORT_DRAFT => {
                let panel = NSSavePanel::savePanel(mt());
                panel.setMessage(Some(ns_string!("Choose a new file outside this repository. Undecided regions use the visible proposals.")));
                if panel.runModal() == 1
                    && let Some(p) = panel.URL().and_then(|u| u.path())
                {
                    self.session.request(Query::SaveResolution(
                        r.s.repo.clone(),
                        PathBuf::from(p.to_string()),
                        r.draft(),
                    ));
                }
            }
            SAVE_RESULT if r.reviewing && !r.stale => {
                let value = r.draft();
                if !markers_ok(value.as_bytes(), r.data.marker_size)
                    || (!self.probe
                        && !whole::confirm(
                            &r.data.change.path.display(),
                            r.data.disk.as_bytes(),
                            value.as_bytes(),
                        ))
                {
                    return;
                }
                self.session.invalidate(Slot::Inventory);
                self.session.invalidate(Slot::Status);
                r.sync_buttons(true, false);
                r.controls.result.setEditable(false);
                r.controls.status.setStringValue(&ns(RECHECKING));
                self.session.request(Query::Write(Plan::new(
                    r.s.clone(),
                    Action::Resolve(r.data.clone(), value),
                )));
            }
            _ if r.reviewing => {}
            PREVIOUS | NEXT => {
                r.decisions.move_by(if tag == PREVIOUS { -1 } else { 1 });
                r.render(None)
            }
            ACCEPT_REGION => {
                r.touched = true;
                r.decisions.accept();
                r.render(None)
            }
            TAKE_LEFT | TAKE_RIGHT | BOTH | REVERSE => {
                let choice = match tag {
                    TAKE_LEFT => Choice::Left,
                    TAKE_RIGHT => Choice::Right,
                    BOTH => Choice::Both,
                    _ => Choice::Reverse,
                };
                let text = r.data.proposal.regions[r.decisions.position()].materialize(choice);
                let editor = &r.controls.result;
                self.window.makeFirstResponder(Some(editor));
                editor.breakUndoCoalescing();
                let Some(range) = code::selection(editor) else {
                    return;
                };
                let replacement = ns(&text);
                if editor.shouldChangeTextInRange_replacementString(range, Some(&replacement)) {
                    editor.replaceCharactersInRange_withString(range, &replacement);
                    editor.didChangeText();
                }
                r.edit();
            }
            _ => {}
        }
    }
    pub fn resolver_tick(&mut self) {
        let handoff = self.allowed(MERGE_FILE);
        let Some(r) = &mut self.resolver else { return };
        r.sync_buttons(
            self.session.pending(Slot::Write) || self.session.pending(Slot::Export),
            handoff,
        );
        if !r.reviewing
            && r.decisions.accepted()
            && !NSTextInputClient::hasMarkedText(&*r.controls.result)
        {
            r.edit();
        }
        if !r.stale
            && !self.session.pending(Slot::Write)
            && !self.session.pending(Slot::Inventory)
            && !self.session.pending(Slot::Status)
            && (self.session.changed()
                || r.recheck
                    .is_some_and(|when| std::time::Instant::now() >= when))
        {
            r.recheck = None;
            self.session.request(Query::Status(r.s.repo.clone()));
        }
    }
    pub(crate) fn resolver_backup_stopped(&mut self) {
        if let Some(r) = &mut self.resolver {
            r.outdated();
            r.controls.result.setEditable(true);
        }
    }
    pub(super) fn resolution_stopped(&mut self, stop: &arbor_app::operations::ResolutionStop) {
        use arbor_app::operations::ResolutionState;
        let alert = NSAlert::new(mt());
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&ns(match stop.state {
            ResolutionState::Unresolved => "Resolution still needs staging",
            ResolutionState::Unconfirmed => "Check whether Git staged the file",
            ResolutionState::DiskChanged => "Working file changed",
        }));
        let mut message = stop.to_string();
        if let Some(r) = &mut self.resolver {
            r.outdated();
            r.controls.result.setEditable(true);
            r.controls.status.setStringValue(&ns(stop.state.summary()));
            message
                .push_str("\n\nYour draft is still open. Save a separate copy before reloading.");
            alert.addButtonWithTitle(ns_string!("Keep Draft Open"));
            alert.addButtonWithTitle(ns_string!("Save Draft As…"));
        } else {
            alert.addButtonWithTitle(ns_string!("OK"));
        }
        alert.setInformativeText(&ns(&message));
        #[cfg(debug_assertions)]
        if self.probe {
            self.probe_resolution_stop(stop, &alert);
            return;
        }
        let choice = alert.runModal();
        if self.resolver.is_none() {
            self.refresh();
        } else if choice == 1001 {
            self.resolver_command(EXPORT_DRAFT);
        }
    }
    pub fn resolver_error(&mut self, slot: Slot, err: &str) -> bool {
        let Some(r) = &mut self.resolver else {
            return false;
        };
        if !matches!(slot, Slot::Write | Slot::Inventory | Slot::Status) {
            return false;
        }
        // Another tool may hold a lock for a moment. A saved file that Git did
        // not stage is reported separately, so a new read decides here.
        let write = slot == Slot::Write;
        r.failures = if write {
            0
        } else {
            r.failures.saturating_add(1)
        };
        if r.failures > 3 {
            r.outdated();
            r.controls.status.setStringValue(ns_string!(
                "Arbor could not check this conflict. Save your draft separately or reload."
            ));
        } else if !r.stale {
            let delay = std::time::Duration::from_secs(if write { 0 } else { 2 });
            r.recheck = Some(std::time::Instant::now() + delay);
            r.controls.status.setStringValue(&ns(CHECKING));
        }
        if write {
            r.controls.result.setEditable(true);
            ask("Could not verify the operation", err, &["OK"]);
        }
        true
    }
}
pub fn confirm_text(title: &str, description: &str, value: &str, verb: &str) -> bool {
    confirmation(title, description, value, verb).runModal() == 1001
}

pub(super) fn confirm_code(title: &str, description: &str, value: &str, verb: &str) -> bool {
    code_confirmation(title, description, value, verb).runModal() == 1001
}
pub(super) fn confirmation(
    title: &str,
    description: &str,
    value: &str,
    verb: &str,
) -> Retained<NSAlert> {
    text_panel(title, description, value, verb, false)
}
/// For files and diffs, which keep their columns and read from left to right.
pub(super) fn code_confirmation(
    title: &str,
    description: &str,
    value: &str,
    verb: &str,
) -> Retained<NSAlert> {
    text_panel(title, description, value, verb, true)
}
fn text_panel(
    title: &str,
    description: &str,
    value: &str,
    verb: &str,
    code: bool,
) -> Retained<NSAlert> {
    let panel = NSAlert::new(mt());
    panel.setMessageText(&ns(title));
    panel.setInformativeText(&ns(description));
    let area = view(rect(0., 0., 690., 365.));
    let text = editor(&area, area.bounds(), WIDE | TALL, false, title);
    if code {
        show_code(&text, value);
    } else {
        text.setString(&ns(value));
    }
    panel.setAccessoryView(Some(&area));
    panel.addButtonWithTitle(ns_string!("Cancel"));
    panel.addButtonWithTitle(&ns(verb));
    panel
}

impl Window {
    #[cfg(debug_assertions)]
    pub fn resolve_pick_probe(&mut self) {
        let r = self.resolver.as_ref().unwrap();
        assert_eq!(r.decisions.remaining(), 1);
        assert!(r.data.sources[2].contains("bounded_retry"));
        self.capture("pick-resolution");
        self.command(TAKE_RIGHT);
        self.command(ACCEPT_REGION);
        self.command(SAVE_RESULT);
        assert!(self.session.pending(Slot::Write));
    }
    pub fn probe_resolution(&mut self) {
        if !cfg!(debug_assertions) || !self.probe {
            return;
        }
        if self.session.pending(Slot::Export)
            || self.session.pending(Slot::Write)
            || self.session.pending(Slot::Status)
            || self.session.pending(Slot::Inventory)
            || self.session.pending(Slot::Activity)
        {
            return;
        }
        self.ticks += 1;
        match self.ticks {
            349 => {
                let s = self.snapshot.as_ref().unwrap();
                assert_eq!(s.operation, arbor_domain::Operation::Rebase);
                assert_eq!(s.status.changes.len(), 1);
                let staged = std::env::var("ARBOR_RESOLUTION_EXIT").unwrap() == "after";
                assert_eq!(
                    s.status.changes[0].side,
                    if staged { Side::Staged } else { Side::Conflict }
                );
                assert_eq!(self.allowed(CONTINUE), staged);
                self.command(ACTIVITY);
                assert!(self.session.pending(Slot::Activity));
            }
            301 => {
                let s = self.snapshot.as_ref().unwrap();
                assert_eq!(s.sequence_step, Some((1, 2)));
                assert!(s.sequence_commit.is_some());
                self.work.current = s
                    .status
                    .changes
                    .iter()
                    .find(|c| c.side == Side::Conflict)
                    .cloned();
                #[cfg(debug_assertions)]
                {
                    let change = self.work.current.as_ref().unwrap();
                    let index = self
                        .work
                        .rows
                        .iter()
                        .position(|v| v.as_ref() == Some(change))
                        .unwrap();
                    self.window.displayIfNeeded();
                    let button = self.probe_file_control(index, &change.path.display());
                    assert_eq!(button.title().to_string(), "Resolve…");
                    self.activate_file_button(&button);
                    assert!(self.session.pending(Slot::Inventory));
                }
            }
            307 => {
                let r = self.resolver.as_ref().unwrap();
                assert_eq!(r.decisions.remaining(), 2);
                assert!(!r.controls.save.isEnabled());
                assert!(self.allowed(MERGE_FILE) && !self.allowed(EDIT_FILE));
                assert!(r.controls.external.isEnabled());
                assert!(
                    r.controls
                        .commands
                        .iter()
                        .any(|b| b.tag() == OPEN_CONFLICT && !b.isEnabled())
                );
                self.capture("resolve");
                #[cfg(debug_assertions)]
                self.probe_context_editing();
                self.command(TAKE_RIGHT);
            }
            308 => {
                let r = self.resolver.as_ref().unwrap();
                let undo = r.controls.result.undoManager().unwrap();
                assert!(undo.canUndo());
                undo.undo();
                assert!(r.controls.result.string().to_string().contains("= 6;"));
                undo.redo();
                assert!(r.controls.result.string().to_string().contains("= 8;"));
                self.window
                    .makeFirstResponder(Some(&r.controls.files.table));
                self.command(NEXT_SECTION);
            }
            309 => {
                let r = self.resolver.as_ref().unwrap();
                assert!(
                    !r.controls.result.undoManager().unwrap().canUndo(),
                    "undo crossed regions"
                );
                self.window
                    .makeFirstResponder(Some(&r.controls.files.table));
                self.command(PREVIOUS_SECTION);
                assert!(
                    self.resolver
                        .as_ref()
                        .unwrap()
                        .controls
                        .result
                        .string()
                        .to_string()
                        .contains("= 8;")
                );
                self.command(ACCEPT_REGION);
                self.window.setContentSize(NSSize::new(900., 600.));
                // SAFETY: use the system dark appearance only in this fixture window.
                self.window.setAppearance(
                    NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref(),
                );
            }
            315 => {
                let r = self.resolver.as_ref().unwrap();
                assert_eq!(r.decisions.remaining(), 1);
                assert!(!r.controls.save.isEnabled());
                self.capture("resolve-compact-dark");
                self.command(TAKE_LEFT);
                self.command(ACCEPT_REGION);
                let r = self.resolver.as_ref().unwrap();
                assert!(r.controls.save.isEnabled());
                assert!(self.allowed(SAVE_RESULT) && !self.allowed(ACCEPT_REGION));
                assert!(code::selection(&r.controls.result).is_none());
                let body = r.controls.result.string().to_string();
                assert!(body.contains("= 8;") && body.contains("timeout_ms: 600,"));
                self.window.setContentSize(NSSize::new(1360., 800.));
            }
            321 => {
                self.capture("resolve-review");
                let r = self.resolver.as_ref().unwrap();
                let file = r.s.repo.root.canonical.join("src/http/retry.rs");
                assert_eq!(std::fs::read_to_string(&file).unwrap(), r.data.disk);
                std::fs::write(&file, "External edit\n").unwrap();
                self.session
                    .request(Query::Conflict(r.s.clone(), r.data.change.clone()));
            }
            323 => {
                let r = self.resolver.as_mut().unwrap();
                assert!(r.stale && !r.controls.save.isEnabled());
                assert!(!r.controls.external.isEnabled());
                assert!(
                    r.controls
                        .commands
                        .iter()
                        .filter(|b| matches!(b.tag(), SKIP | ABORT | OPEN_CONFLICT))
                        .all(|b| !b.isEnabled())
                );
                let draft = r.draft();
                assert!(draft.contains("= 8;") && draft.contains("timeout_ms: 600,"));
                let file = r.s.repo.root.canonical.join("src/http/retry.rs");
                assert_eq!(std::fs::read_to_string(&file).unwrap(), "External edit\n");
                let s = r.s.clone();
                let c = r.data.change.clone();
                let export = s.repo.root.canonical.parent().unwrap().join("draft.txt");
                self.session
                    .request(Query::SaveResolution(s.repo.clone(), export, draft));
                self.resolver = None;
                self.show_changes(s.clone());
                self.work.current = Some(c.clone());
                self.session.request(Query::Conflict(s, c));
            }
            325 => {
                let r = self.resolver.as_ref().unwrap();
                assert_eq!(r.data.disk, "External edit\n");
                let export = r.s.repo.root.canonical.parent().unwrap().join("draft.txt");
                let text = std::fs::read_to_string(export).unwrap();
                self.command(TAKE_RIGHT);
                self.command(ACCEPT_REGION);
                self.command(ACCEPT_REGION);
                assert_eq!(self.resolver.as_mut().unwrap().draft(), text);
                eprintln!("Native undo, redo, stale draft retention, export and reopen OK.");
                self.command(SAVE_RESULT);
                let c = &self.resolver.as_ref().unwrap().controls;
                assert!(!c.result.isEditable() && !c.external.isEnabled());
                assert!(c.commands.iter().chain(&c.choices).all(|b| !b.isEnabled()));
            }
            326 => {
                self.selection_changed();
            }
            328 => {
                self.selection_changed();
            }
            332 => {
                assert!(self.resolver.is_none());
                let s = self.snapshot.as_ref().unwrap();
                assert_eq!(s.operation, arbor_domain::Operation::Rebase);
                assert_eq!(s.status.changes.len(), 1);
                assert_eq!(s.status.changes[0].side, Side::Staged);
                eprintln!(
                    "Native conflict controls, mixed region choices and verified staging OK. Rebase remains paused."
                );
                self.capture("resolve-staged");
                assert!(self.allowed(CONTINUE));
                self.submit(Action::Integrate(
                    arbor_app::operations::Integration::Continue,
                ));
            }
            #[cfg(debug_assertions)]
            334 => {
                let s = self.snapshot.as_ref().unwrap();
                assert_eq!(s.operation, arbor_domain::Operation::Rebase);
                let root = &s.repo.root.canonical;
                let local = root.join("build/retry.json");
                assert_eq!(std::fs::read(&local).unwrap(), b"local build output\n");
                let saved = root.join("build/saved.json");
                assert!(!saved.exists());
                std::fs::rename(local, saved).unwrap();
                self.refresh();
            }
            #[cfg(debug_assertions)]
            335 => {
                assert!(self.allowed(CONTINUE));
                self.submit(Action::Integrate(
                    arbor_app::operations::Integration::Continue,
                ));
            }
            338 => {
                let s = self.snapshot.as_ref().unwrap();
                assert_eq!(s.operation, arbor_domain::Operation::Idle);
                assert!(s.status.changes.is_empty());
                assert_eq!(s.status.head.as_ref().unwrap().label(), "fix/retry-cap");
                let body = std::fs::read_to_string(s.repo.root.canonical.join("src/http/retry.rs"))
                    .unwrap();
                assert!(body.contains("= 8;") && body.contains("timeout_ms: 600,"));
                assert!(!self.allowed(CONTINUE) && !self.allowed(SKIP));
                let root = &s.repo.root.canonical;
                assert_eq!(
                    std::fs::read(root.join("build/saved.json")).unwrap(),
                    b"local build output\n"
                );
                assert_eq!(
                    std::fs::read(root.join("build/retry.json")).unwrap(),
                    b"tracked retry policy\n"
                );
                eprintln!(
                    "Verified separate Continue after resolving an external rebase, refusing an ignored collision and explicitly retrying after moving the local file."
                );
                self.stop_probe()
            }
            _ => {}
        }
    }
}
