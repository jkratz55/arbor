//! Use the actual AppKit menu as the command catalog. Capture availability
//! before the search field borrows focus and revalidate after returning it.
use super::*;
use arbor_app::Slot;
use arbor_domain::{Head, Operation, Side};
use objc2::{Message, runtime::Sel};

pub const HELP: isize = 187;
pub const SHORTCUTS: isize = 188;
const UP: isize = 189;
pub(super) const DOWN: isize = 190;

struct Entry {
    tag: isize,
    group: String,
    name: String,
    shortcut: String,
    issue: Option<&'static str>,
}

fn shortcut(item: &NSMenuItem) -> String {
    let key = item.keyEquivalent().to_string();
    if key.is_empty() {
        return key;
    }
    let mods = item.keyEquivalentModifierMask();
    let mut result = String::new();
    if mods.contains(NSEventModifierFlags::Control) {
        result.push('⌃');
    }
    if mods.contains(NSEventModifierFlags::Option) {
        result.push('⌥');
    }
    if mods.contains(NSEventModifierFlags::Shift) || key.chars().any(char::is_uppercase) {
        result.push('⇧');
    }
    if mods.contains(NSEventModifierFlags::Command) {
        result.push('⌘');
    }
    result.push_str(match key.as_str() {
        "\r" => "↩",
        "\u{f709}" => "F6",
        "\u{f700}" => "↑",
        "\u{f701}" => "↓",
        _ => return result + &key.to_uppercase(),
    });
    result
}

#[derive(PartialEq)]
pub(super) struct Typed {
    text: Retained<NSString>,
    range: Option<NSRange>,
    command: Option<isize>,
    subject: Option<Subject>,
}

fn entries() -> Vec<Entry> {
    let mut items = vec![];
    let Some(menu) = NSApplication::sharedApplication(mt()).mainMenu() else {
        return items;
    };
    let mut groups = menu
        .itemArray()
        .iter()
        .filter_map(|i| i.submenu())
        .collect::<Vec<_>>();
    let conflict = groups.iter().find_map(|group| {
        group
            .itemWithTag(RESOLUTION_MENU)
            .and_then(|item| item.submenu())
    });
    groups.extend(conflict);
    for group in groups {
        for item in group.itemArray().iter() {
            if item.isHidden() || item.action() != Some(sel!(invoke:)) || item.tag() == 0 {
                continue;
            }
            items.push(Entry {
                tag: item.tag(),
                group: group.title().to_string(),
                name: item.title().to_string(),
                shortcut: shortcut(&item),
                issue: None,
            });
        }
    }
    items
}

define_class!(
    // SAFETY: no native state. AppKit holds a weak delegate for the lifetime
    // of the search field. Only handle unmarked editing commands.
    #[unsafe(super=NSObject)]
    #[thread_kind=MainThreadOnly]
    #[ivars=()]
    struct PaletteKeys;
    unsafe impl NSObjectProtocol for PaletteKeys {}
    unsafe impl NSTextFieldDelegate for PaletteKeys {}
    unsafe impl NSSearchFieldDelegate for PaletteKeys {}
    unsafe impl NSControlTextEditingDelegate for PaletteKeys {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        unsafe fn key(&self, control: &NSControl, editor: &NSTextView, action: Sel) -> bool {
            // Dispatch can synchronously dismiss the palette and release its views.
            let _delegate = self.retain();
            editing_command(&control.retain(), editor, action)
        }
    }
);
fn editing_command(control: &NSControl, editor: &NSTextView, action: Sel) -> bool {
    if NSTextInputClient::hasMarkedText(editor) {
        return false;
    }
    let tag = if action == sel!(moveDown:) {
        DOWN
    } else if action == sel!(moveUp:) {
        UP
    } else if action == sel!(insertNewline:) {
        EXECUTE
    } else if action == sel!(cancelOperation:) {
        DISMISS
    } else {
        return false;
    };
    let original = control.tag();
    control.setTag(tag);
    // SAFETY: dispatch synchronously to the app delegate with a live NSControl.
    let handled = unsafe { control.sendAction_to(Some(sel!(invoke:)), None) };
    control.setTag(original);
    handled
}
pub struct Palette {
    selected_rows: Option<Retained<NSIndexSet>>,
    selected_ref: Option<isize>,
    conflict_path: Option<isize>,
    snapshot: Option<Arc<Snapshot>>,
    view: Retained<NSView>,
    field: Retained<NSSearchField>,
    _keys: Retained<PaletteKeys>,
    run: Retained<NSButton>,
    feedback: Retained<NSTextField>,
    list: List,
    items: Vec<Entry>,
    matches: Vec<usize>,
    text: String,
    previous: Option<Retained<NSView>>,
    selection: Option<NSRange>,
    shown: Option<isize>,
    /// Set after a refresh, until the diff or commits for it have loaded.
    settling: Option<Subject>,
}

/// What file and commit commands apply to.
#[derive(Clone, PartialEq)]
pub(super) enum Subject {
    Files(Vec<(arbor_domain::Side, arbor_domain::RepoPath)>),
    Commits(Vec<arbor_domain::Oid>),
}

impl Palette {
    pub fn focus_targets(&self) -> [&NSView; 2] {
        [&self.field, &self.list.table]
    }

    fn selected(&self) -> Option<&Entry> {
        self.matches
            .get(self.list.table.selectedRow() as usize)
            .map(|&i| &self.items[i])
    }

    fn update(&mut self, motion: isize) {
        let text = self.field.stringValue().to_string().to_lowercase();
        if text != self.text {
            self.text = text;
            self.shown = None;
            self.matches.clear();
            let mut rows = vec![];
            for (i, item) in self.items.iter().enumerate() {
                let haystack =
                    format!("{} {} {}", item.group, item.name, item.shortcut).to_lowercase();
                if !self
                    .text
                    .split_whitespace()
                    .all(|word| haystack.contains(word))
                {
                    continue;
                }
                self.matches.push(i);
            }
            // An exact verb must beat a menu name, especially for "Commit".
            let query = self.text.trim();
            if !query.is_empty() {
                self.matches.sort_by_cached_key(|&i| {
                    let name = self.items[i].name.trim_end_matches('…').to_lowercase();
                    if name == query {
                        0
                    } else if name.starts_with(query) {
                        1
                    } else if name.contains(query) {
                        2
                    } else {
                        3
                    }
                });
            }
            for &i in &self.matches {
                let item = &self.items[i];
                rows.push(Row::Command {
                    group: item.group.clone(),
                    name: item.name.clone(),
                    shortcut: item.shortcut.clone(),
                    issue: item.issue,
                });
            }
            self.list.rows(rows);
            self.list.select(0);
        }
        if motion != 0 {
            let row = self.list.table.selectedRow() + motion;
            self.list.select(row.max(0) as usize);
        }
        let index = self.list.table.selectedRow();
        if self.shown == Some(index) {
            return;
        }
        self.shown = Some(index);
        let selected = self.selected();
        let message = match selected {
            Some(entry) => entry
                .issue
                .unwrap_or("↑↓  Select a command      ↩  Run      Esc  Close"),
            None => "No matching command. Try fewer words.",
        };
        self.run
            .setEnabled(selected.is_some_and(|i| i.issue.is_none()));
        self.feedback.setStringValue(&ns(message));
        self.field.setAccessibilityHelp(Some(&ns(message)));
    }

    #[cfg(debug_assertions)]
    pub(super) fn issue(&self, tag: isize) -> Option<&'static str> {
        let entry = self.items.iter().find(|entry| entry.tag == tag);
        entry.unwrap().issue
    }
    /// The search, the place in it and the chosen command.
    pub(super) fn typed(&self, window: &Window) -> Typed {
        Typed {
            subject: self.settling.clone().or_else(|| window.subject()),
            text: self.field.stringValue(),
            range: self
                .field
                .currentEditor()
                .map(|editor| editor.selectedRange()),
            command: self.selected().map(|entry| entry.tag),
        }
    }
    pub(super) fn resume(&mut self, typed: Typed) {
        self.field.setStringValue(&typed.text);
        if let (Some(editor), Some(range)) = (self.field.currentEditor(), typed.range) {
            editor.setSelectedRange(range);
        }
        self.update(0);
        let row = self
            .matches
            .iter()
            .position(|&i| Some(self.items[i].tag) == typed.command);
        if let Some(row) = row {
            self.list.select(row);
            self.update(0);
        }
        self.settling = typed.subject;
    }

    fn restore(&self, window: &NSWindow) {
        self.view.removeFromSuperview();
        if let Some(view) = self.previous.as_deref()
            && view.window().as_deref() == Some(window)
            && !view.isHiddenOrHasHiddenAncestor()
            && window.makeFirstResponder(Some(view))
            && let Some(range) = self.selection
            && let Some(editor) = window.firstResponder()
            && let Some(text) = editor.downcast_ref::<NSTextView>()
            && range.location.saturating_add(range.length) <= text.string().length()
        {
            text.setSelectedRange(range);
        }
    }
}

impl Window {
    fn subject(&self) -> Option<Subject> {
        let table = &self.files.as_ref()?.table;
        let rows = navigation::selected_rows(table);
        Some(if self.work.history {
            let commit = |row: usize| {
                let index = *self.work.filtered.get(row)?;
                Some(self.work.history_data.get(index)?.id.clone())
            };
            Subject::Commits(rows.into_iter().filter_map(commit).collect())
        } else {
            let change = |row: usize| {
                let change = self.work.rows.get(row)?.as_ref()?;
                Some((change.side, change.path.clone()))
            };
            Subject::Files(rows.into_iter().filter_map(change).collect())
        })
    }
    /// A refresh closed and opened the palette before its diff or commits were
    /// there. Look at the commands once more, unless they would now apply to
    /// something else.
    fn settle_palette(&mut self) {
        let waits = [Slot::Status, Slot::Detail, Slot::History, Slot::Write];
        if self.palette.as_ref().is_none_or(|p| p.settling.is_none())
            || self.snapshot.is_none()
            || waits.into_iter().any(|slot| self.session.pending(slot))
            || self.composing()
        {
            return;
        }
        let palette = self.palette.as_mut().unwrap();
        let subject = palette.settling.take();
        if subject != self.subject() {
            return;
        }
        let typed = self.palette.as_ref().map(|palette| palette.typed(self));
        self.dismiss();
        self.open_palette();
        if let (Some(typed), Some(palette)) = (typed, &mut self.palette) {
            palette.resume(typed);
            palette.settling = None;
        }
    }
    pub fn palette_tick(&mut self) -> bool {
        self.settle_palette();
        if let Some(p) = &mut self.palette {
            p.update(0);
            true
        } else {
            false
        }
    }
    pub fn dismiss(&mut self) {
        if let Some(p) = self.palette.take() {
            p.restore(&self.window);
        }
    }
    pub fn palette_action(&mut self, tag: isize) {
        if self.composing() {
            return;
        }
        if matches!(tag, PALETTE | DISMISS) {
            self.dismiss();
            return;
        }
        let Some(p) = &mut self.palette else { return };
        p.update(match tag {
            UP => -1,
            DOWN => 1,
            _ => 0,
        });
        if tag != EXECUTE {
            return;
        }
        let Some(entry) = p.selected().filter(|item| item.issue.is_none()) else {
            return;
        };
        let command = entry.tag;
        // The underlying AppKit tables can change selection between timer
        // callbacks. Never silently retarget a command to a new selection.
        if p.selected_rows != self.files.as_ref().map(|f| f.table.selectedRowIndexes())
            || p.conflict_path != self.resolver.as_ref().map(Resolver::selected_path)
            || p.selected_ref != self.work.refs.as_ref().map(|r| r.table.selectedRow())
            || !match (&p.snapshot, &self.snapshot) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        {
            self.dismiss();
            self.status.setStringValue(ns_string!(
                "Repository or selection changed. Choose the command again."
            ));
            return;
        }
        if self.probe && !matches!(command, HELP | SHORTCUTS | DIAGNOSTICS | DESCRIBE_LINE) {
            return;
        }
        self.dismiss();
        if let Some(why) = self.command_issue(command) {
            self.status.setStringValue(&ns(why));
        } else {
            self.command(command);
        }
    }

    pub fn open_palette(&mut self) {
        if self.command_issue(PALETTE).is_some() {
            return;
        }
        let Some(parent) = self.window.contentView() else {
            return;
        };
        let mut items = entries();
        items.retain(|i| !matches!(i.tag, NEW_WINDOW | NEW_TAB | PALETTE | DISMISS | EXECUTE));
        for item in &mut items {
            item.issue = self.command_issue(item.tag);
        }
        let first = self.window.firstResponder();
        let selection = first
            .as_deref()
            .and_then(|r| r.downcast_ref::<NSTextView>())
            .map(NSTextInputClient::selectedRange);
        // Field editors are shared and are reassigned on focus changes. Store
        // the actual control and the UTF-16 selection, never the reused editor.
        let previous = first.as_deref().and_then(|r| {
            let fields: [Option<&NSTextField>; 2] = [
                self.work.compose.subject.as_deref(),
                self.work.filter.as_deref().map(|f| f as &NSTextField),
            ];
            for field in fields.into_iter().flatten() {
                if field
                    .currentEditor()
                    .is_some_and(|e| std::ptr::eq(&*e as &NSResponder, r))
                {
                    return Some((field as &NSView).retain());
                }
            }
            r.downcast_ref::<NSView>().map(Message::retain)
        });
        let size = parent.bounds().size;
        let panel = view(rect(
            (size.width - 608.) / 2.,
            size.height - 476.,
            608.,
            418.,
        ));
        panel.setAutoresizingMask(Mask::ViewMinXMargin | Mask::ViewMaxXMargin | TOP);
        parent.addSubview(&panel);
        let bg = NSBox::new(mt());
        bg.setBoxType(NSBoxType::Custom);
        bg.setCornerRadius(14.);
        bg.setFillColor(&NSColor::windowBackgroundColor());
        bg.setBorderColor(&NSColor::separatorColor());
        place(&panel, &bg, panel.bounds(), WIDE | TALL);
        let field = NSSearchField::new(mt());
        field.setPlaceholderString(Some(ns_string!("Find a command")));
        field.setAccessibilityLabel(Some(ns_string!("Find a command")));
        field.setSendsWholeSearchString(true);
        let this = PaletteKeys::alloc(mt()).set_ivars(());
        // SAFETY: NSObject initialization. Palette owns the weak field delegate.
        let keys: Retained<PaletteKeys> = unsafe { msg_send![super(this), init] };
        unsafe {
            field.setDelegate(Some(ProtocolObject::from_ref(&*keys)));
        }
        place(&panel, &field, rect(16., 364., 403., 35.), TOP);
        let run = button(&panel, "Run", rect(427., 365., 82., 33.), TOP, EXECUTE);
        let close = button(&panel, "Close", rect(511., 365., 82., 33.), TOP, DISMISS);
        close.setKeyEquivalent(ns_string!("\u{1b}"));
        close.setKeyEquivalentModifierMask(NSEventModifierFlags::empty());
        let list = List::new(
            &panel,
            rect(15., 46., 578., 302.),
            WIDE | TALL,
            "Matching commands",
        );
        list.table.setTag(EXECUTE);
        // SAFETY: the app delegate accepts NSControl senders on the main thread.
        unsafe {
            list.table.setDoubleAction(Some(sel!(invoke:)));
        }
        let feedback = label(&panel, "", rect(28., 13., 552., 21.), FIXED, 13., false);
        feedback.setTextColor(Some(&secondary_color()));
        self.window.makeFirstResponder(Some(&field));
        let mut p = Palette {
            selected_rows: self.files.as_ref().map(|f| f.table.selectedRowIndexes()),
            conflict_path: self.resolver.as_ref().map(Resolver::selected_path),
            selected_ref: self.work.refs.as_ref().map(|r| r.table.selectedRow()),
            snapshot: self.snapshot.clone(),
            field,
            view: panel,
            _keys: keys,
            run,
            feedback,
            list,
            items,
            matches: vec![],
            text: "\0".to_owned(),
            previous,
            selection,
            shown: None,
            settling: None,
        };
        p.update(0);
        self.palette = Some(p);
    }
}

pub(super) fn is_palette_input(tag: isize) -> bool {
    matches!(tag, EXECUTE | DISMISS | UP | DOWN)
}

impl Window {
    pub fn validate_item(&self, item: &NSMenuItem) -> bool {
        let work = &self.work;
        let changes = !work.review && !work.history;
        let on = match item.tag() {
            SIDEBAR => work.chrome.outer.is_some(),
            EXPAND => changes && work.options.expanded,
            IGNORE_SPACE => changes && work.options.ignore_space,
            WHITESPACE => changes && work.whitespace,
            WRAP => !work.horizontal && work.other.is_none(),
            TOGGLE_SPLIT => changes && work.split,
            HIDE_REMOTE_LABELS => work.hide_remote_labels,
            _ => false,
        };
        item.setState(isize::from(on));
        let reason = self.command_issue(item.tag());
        item.setToolTip(reason.map(ns).as_deref());
        reason.is_none()
    }
    pub fn command_issue(&self, tag: isize) -> Option<&'static str> {
        if self.palette.is_some()
            && !matches!(
                tag,
                PALETTE | NEXT_PANE | PREVIOUS_PANE | NEW_WINDOW | NEW_TAB
            )
        {
            return Some("Close the command palette first.");
        }
        if self.allowed(tag) {
            if tag == COMMIT && !self.commit_key_context() {
                return Some("Focus the commit message or open Review Staged first.");
            }
            if matches!(tag, BACK | FORWARD)
                && self.window.firstResponder().is_some_and(|v| {
                    v.downcast_ref::<NSTextView>()
                        .is_some_and(NSTextView::isEditable)
                })
            {
                return Some("Move focus out of the text editor to navigate.");
            }
            return None;
        }
        if self.preferences.is_some() || self.session.pending(Slot::Privacy) {
            return Some("Finish the Settings change first.");
        }
        if self.composing() {
            return Some("Finish entering text first.");
        }
        if self.loading.is_some() {
            return Some("Wait for the repository to open.");
        }
        if self.stale_banner.is_some() {
            return Some("Refresh the repository before continuing.");
        }
        if self.session.pending(Slot::Setup) || self.session.pending(Slot::Write) {
            return Some("Wait for the current operation to finish.");
        }
        if self.session.pending(Slot::Library) && matches!(tag, OPEN | INIT | CLONE) {
            return Some("Wait for the repository list to load.");
        }
        if tag == CANCEL {
            return Some("No operation is running.");
        }
        if self.panel.is_some() {
            return Some(match tag {
                MOVE_UP | MOVE_DOWN | EDIT_STEP => "Select a movable step in the rebase plan.",
                _ => "Return to the repository view first.",
            });
        }
        if let Some(r) = &self.resolver {
            return Some(r.reason(tag));
        }
        if (PREVIOUS..=REVEAL_PATH).contains(&tag) {
            return Some("Open a conflict in the text resolver first.");
        }
        let Some(s) = self.snapshot.as_ref() else {
            return Some("Open a repository first.");
        };
        if s.operation == Operation::MissingIndex
            && matches!(
                tag,
                COMMIT
                    | REVIEW
                    | FILE
                    | STAGE_VISIBLE
                    | UNSTAGE_VISIBLE
                    | AMEND
                    | DISCARD
                    | SWITCH
                    | SAVE_STASH
                    | FETCH
                    | PUBLISH
                    | PUSH
                    | PULL
                    | MERGE
                    | REBASE
                    | PICK
                    | REVERT
            )
        {
            return Some(Operation::MISSING_INDEX_REASON);
        }
        if s.status.untracked_unknown
            && matches!(
                tag,
                SKIP | ABORT
                    | CONTINUE
                    | DISCARD
                    | SAVE_STASH
                    | PULL
                    | TRACK
                    | SWITCH
                    | REBASE
                    | MERGE
                    | PICK
                    | REVERT
            )
        {
            return Some(arbor_domain::Status::UNTRACKED_UNKNOWN);
        }
        let idle = s.operation == Operation::Idle;
        let head = &s.status.head;
        Some(match tag {
            BACK => "No earlier location in this window.",
            FORWARD => "No later location in this window.",
            SIDEBAR_WIDER..=SIDEBAR_RESET => "Show the sidebar first.",
            NEXT_PANE | PREVIOUS_PANE => "No other pane is available.",
            MOVE_UP | MOVE_DOWN | EDIT_STEP => "Open a rebase plan and select a step.",
            MODULES => "No submodules were detected.",
            PARENT => "Select a merge commit in History.",
            COPY_COMMIT | HIDE_REMOTE_LABELS => "Open History and select one commit.",
            DETAILS | REVEAL | ENDPOINT | BLAME | FILE_HISTORY => "Select one commit in History.",
            COMPARE => "Select two commits or set a comparison start first.",
            OPERATION_INFO if idle => "No Git operation is in progress.",
            CONTINUE | SKIP | ABORT if idle => "No Git operation is in progress.",
            CONTINUE | SKIP | ABORT => {
                "Inspect the active operation and any unresolved paths first."
            }
            DISCARD | RESOLVE | LINES | HUNK
                if self
                    .work
                    .current
                    .as_ref()
                    .is_some_and(|c| s.features.aliases.contains(&c.path)) =>
            {
                arbor_domain::Features::PATH_ALIAS
            }
            RESOLVE => "Select a supported unresolved file in Changes.",
            DIFF_FIND => "Open a file diff first.",
            DESCRIBE_LINE => "Place the cursor on a line in the diff.",
            COPY_LINES => "Place the cursor on a code line or select code in a diff.",
            WRAP => "Open a unified diff to change wrapping.",
            PREVIOUS_SECTION | NEXT_SECTION | NEXT_HUNK | PREVIOUS_HUNK | hunks::FOLD_HUNK => {
                "Focus a diff with a visible hunk."
            }
            SHOW_COMMITTED => "Return to Changes after a successful commit.",
            _ if s.repo.bare => "Open a working checkout for this command.",
            REVIEW => "Stage a change to review it.",
            TOGGLE_SPLIT if self.work.comparison_mode.is_some() => {
                "Widen the diff to 640 points to enable Split."
            }
            OTHER_SIDE => "Select a path with both staged and unstaged changes.",
            EDIT_FILE => "Select one working file in Changes.",
            MERGE_FILE => "Select one unresolved working file.",
            EXPAND
            | IGNORE_SPACE
            | RESET_DIFF
            | WHITESPACE
            | TOGGLE_SPLIT
            | composer::SHOW_BODY => "Return to Changes to use this command.",
            _ if !idle => "Inspect the active Git operation before making changes.",
            TRACK | SWITCH | REBASE | MERGE | PULL | PICK | REVERT
                if !s.status.changes.is_empty() =>
            {
                "Commit or stash your changes first."
            }
            COMMIT if self.work.review_required => {
                "The previous review is out of date. Review staged changes again."
            }
            COMMIT if self.work.history => "Open Changes or Review Staged first.",
            COMMIT if !s.status.changes.iter().any(|c| c.side == Side::Staged) => {
                "Stage at least one change before committing."
            }
            COMMIT | PICK | REVERT if s.identity.is_none() => {
                "Set your name and email in Git Settings first."
            }
            COMMIT if !matches!(head, Some(Head::Attached(..) | Head::Unborn(_))) => {
                "Switch to a local branch before committing."
            }
            COMMIT
                if self
                    .work
                    .compose
                    .subject
                    .as_ref()
                    .is_none_or(|f| f.stringValue().to_string().trim().is_empty()) =>
            {
                "Enter a commit summary first."
            }
            COMMIT => "Wait for the staged review to finish loading.",
            BRANCH => "Select a commit to branch from.",
            PICK | REVERT if !matches!(head, Some(Head::Attached(..))) => {
                "Switch to a local branch first."
            }
            PICK | REVERT => "Select one non-merge commit with complete parents in History.",
            SAVE_STASH => s
                .features
                .stash_save_limit()
                .unwrap_or("There are no working changes to stash."),
            AMEND => arbor_app::operations::rewrite_branch_issue(s.status.head.as_ref())
                .unwrap_or("Configure a Git identity first."),
            REPLACE => {
                arbor_app::operations::replacement_issue(s).unwrap_or("Review the upstream first.")
            }
            PUSH => "Switch to a local branch with a commit first.",
            PULL => "Set an upstream branch first.",
            PUBLISH | UPSTREAM => "Switch to a local branch with a commit and no upstream.",
            DISCARD => "Select one eligible tracked file in Unstaged.",
            FILE => self
                .files
                .as_ref()
                .and_then(|l| self.work.rows.get(l.table.selectedRow() as usize))
                .and_then(Option::as_ref)
                .and_then(|c| s.features.stage_limit(c, false))
                .unwrap_or("Select an eligible changed file and wait for the diff."),
            HUNK | LINES if !self.partial_ready() => {
                "Choose a modified text file and reset the diff display."
            }
            LINES => "Select changed lines in the diff first.",
            HUNK => "Focus one expanded hunk or use Lines across hunks.",
            STAGE_VISIBLE | UNSTAGE_VISIBLE => self
                .visible_issue(s, tag)
                .unwrap_or("Return to Changes and wait for the scan to finish."),
            _ => "Return to Changes and refresh the repository.",
        })
    }

    pub fn show_help(&self, tag: isize) {
        let shortcuts = tag == SHORTCUTS;
        let panel = NSAlert::new(mt());
        let title = if shortcuts {
            "Keyboard Shortcuts"
        } else {
            "Arbor Help"
        };
        panel.setMessageText(&ns(title));
        panel.setInformativeText(ns_string!(
            "Press ⌘K to find a command and see when it’s available."
        ));
        panel.addButtonWithTitle(ns_string!("Close"));
        let area = view(rect(0., 0., 500., 326.));
        let text = editor(&area, area.bounds(), WIDE | TALL, false, title);
        text.setFont(Some(&NSFont::systemFontOfSize(14.)));
        let mut body = String::new();
        if shortcuts {
            body.push_str("Navigation\n↑ ↓    Select a command in search\nReturn    Run the selected command\nEscape    Close the palette\nSpace    Toggle staging in the file list or mark diff lines\n");
            let mut section = String::new();
            for item in entries().into_iter().filter(|i| !i.shortcut.is_empty()) {
                if item.group != section {
                    section = item.group;
                    body.push_str(&format!("\n{section}\n"));
                }
                body.push_str(&format!("{}    {}\n", item.shortcut, item.name));
            }
        } else {
            body.push_str("Open a repository\nChoose File → Open Repository. Only trust a source you recognize. Its Git configuration and hooks can run programs.\n\nPrepare a commit\nSelect a file in Changes. Staged shows what will be committed. Unstaged shows edits still on disk. A file can appear in both lists. Press Space to stage or unstage the selected file.\n\nReview and commit\nEnter a summary, then press ⇧⌘R to check every staged file, including paths hidden by a filter. Use ⌘Return in the message editor or Review. Push is a separate step in Git.\n\nExplore history\nPress ⌘2 and choose a commit. Selecting a row only inspects it. Use Branch to create or switch branches.\n\nResolve conflicts\nOpen a conflict from Changes. Use ⌥⌘1 or ⌥⌘2 to choose a side and ⌥⌘Return to accept a region. Review the complete file and press ⇧⌘Return to save and stage. Continue is separate.\n\nCheck an unexpected result\nRefresh with ⌘R. Open View → Activity before retrying. View → Recovery lists protected files and commits. Verify the remote ref after an interrupted push.");
        }
        text.setString(&ns(&body));
        text.scrollRangeToVisible(NSRange::new(0, 0));
        panel.setAccessoryView(Some(&area));
        if self.probe {
            panel.layout();
            self.capture_view(if shortcuts { "shortcuts" } else { "help" }, &area);
            return;
        }
        panel.runModal();
    }
}

#[cfg(debug_assertions)]
impl Delegate {
    pub(super) fn palette_probe(&self) {
        let ui = &self.ivars().ui;
        let window = ui.borrow()[0].window.clone();
        window.makeKeyAndOrderFront(None);
        let key = |text: &NSString, code| {
            let editor = window.firstResponder().unwrap();
            let event=NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                NSEventType::KeyDown,NSPoint::new(0.,0.),NSEventModifierFlags::empty(),0.,window.windowNumber(),None,text,text,false,code).unwrap();
            editor.keyDown(&event);
        };
        let query = |s: &str| {
            let mut windows = ui.borrow_mut();
            let w = &mut windows[0];
            let p = w.palette.as_mut().unwrap();
            p.field.setStringValue(&ns(s));
            p.update(0);
        };
        let selected = || {
            ui.borrow()[0]
                .palette
                .as_ref()
                .unwrap()
                .selected()
                .map(|e| e.tag)
        };
        let describe = entries()
            .into_iter()
            .find(|e| e.tag == DESCRIBE_LINE)
            .unwrap();
        assert_eq!(describe.shortcut, "⌥⌘I");
        assert_eq!(selected(), Some(PREFERENCES));
        key(ns_string!("\u{f701}"), 125);
        assert_eq!(selected(), Some(SETTINGS));
        key(ns_string!("\u{f700}"), 126);
        assert_eq!(selected(), Some(PREFERENCES));
        query("no_such_action");
        assert_eq!(selected(), None);
        key(ns_string!("\r"), 36);
        assert!(ui.borrow()[0].palette.is_some());
        query("commit");
        assert_eq!(selected(), Some(COMMIT));
        query("staged review");
        assert_eq!(selected(), Some(REVIEW));
        let reason = {
            let windows = ui.borrow();
            let w = &windows[0];
            let p = w.palette.as_ref().unwrap();
            assert!(!p.run.isEnabled());
            assert_eq!(p.selected().unwrap().shortcut, "⇧⌘R");
            w.capture("palette-disabled");
            p.feedback.stringValue()
        };
        key(ns_string!("\r"), 36);
        assert!(ui.borrow()[0].palette.is_some());
        key(ns_string!("\u{1b}"), 53);
        assert!(ui.borrow()[0].palette.is_none());
        let app = NSApplication::sharedApplication(mt());
        let group = |tag| {
            app.mainMenu()
                .unwrap()
                .itemArray()
                .iter()
                .filter_map(|i| i.submenu())
                .find(|m| m.itemWithTag(tag).is_some())
                .unwrap()
        };
        assert_eq!(group(BRANCH).title().to_string(), "Branch");
        assert_eq!(group(COMMIT).title().to_string(), "Commit");
        assert!(app.helpMenu().unwrap().itemWithTag(HELP).is_some());
        let menu = group(REVIEW);
        menu.update();
        let item = menu.itemWithTag(REVIEW).unwrap();
        assert!(!item.isEnabled());
        // The system may withhold key status from a background probe. Check
        // the exact owning window validator even if no menu target is active.
        if app.keyWindow().as_ref() != Some(&window) {
            assert!(!ui.borrow()[0].validate_item(&item));
        }
        assert_eq!(item.toolTip().as_deref(), Some(&*reason));
        ui.borrow_mut()[0].command(PALETTE);
        query("stage or unstage file");
        assert_eq!(selected(), Some(FILE));
        {
            let windows = ui.borrow();
            let w = &windows[0];
            assert!(w.palette.as_ref().unwrap().run.isEnabled());
            let list = w.files.as_ref().unwrap();
            list.select(if list.table.selectedRow() == 1 { 2 } else { 1 });
        }
        key(ns_string!("\r"), 36);
        {
            let windows = ui.borrow();
            let w = &windows[0];
            assert!(w.palette.is_none());
            assert!(
                w.status
                    .stringValue()
                    .to_string()
                    .contains("selection changed")
            );
            assert!(!w.session.pending(Slot::Write) && !w.session.pending(Slot::Inventory));
        }
        let field = ui.borrow()[0].work.compose.subject.clone().unwrap();
        assert!(window.makeFirstResponder(Some(&field)));
        field.setStringValue(ns_string!("draft 🦀"));
        let selection = NSRange::new(6, 2);
        field.currentEditor().unwrap().setSelectedRange(selection);
        ui.borrow_mut()[0].command(PALETTE);
        query("help arbor");
        assert_eq!(selected(), Some(HELP));
        key(ns_string!("\r"), 36);
        assert!(ui.borrow()[0].palette.is_none());
        assert_eq!(field.currentEditor().unwrap().selectedRange(), selection);
        assert!(app.helpMenu().unwrap().itemWithTag(DIAGNOSTICS).is_some());
        ui.borrow_mut()[0].command(PALETTE);
        query("copy diagnostics");
        assert_eq!(selected(), Some(DIAGNOSTICS));
        key(ns_string!("\r"), 36);
        assert!(ui.borrow()[0].palette.is_none());
        field.setStringValue(ns_string!(""));
        ui.borrow_mut()[0].command(SHORTCUTS);
        eprintln!(
            "Palette keys, disabled reasons, native menus, Help and UTF-16 focus restoration OK."
        );
    }
}

#[cfg(debug_assertions)]
impl Window {
    pub(super) fn check_description_palette(&mut self) {
        self.command(PALETTE);
        let p = self.palette.as_mut().unwrap();
        p.field.setStringValue(ns_string!("describe diff line"));
        p.update(0);
        let entry = p.selected().unwrap();
        assert_eq!(entry.tag, DESCRIBE_LINE);
        assert_eq!(entry.issue, None);
        self.palette_action(EXECUTE);
        assert!(self.palette.is_none());
    }

    pub(super) fn check_resolution_palette(&mut self, accept: isize, save: isize) {
        let p = self.palette.as_mut().unwrap();
        for (query, tag, enabled) in [
            ("save and stage", save, false),
            ("accept region", accept, true),
        ] {
            p.field.setStringValue(&ns(query));
            p.update(0);
            let entry = p.selected().unwrap();
            assert_eq!((entry.tag, entry.issue.is_none()), (tag, enabled));
            assert_eq!(entry.group, "Conflict Editor");
            assert!(!entry.shortcut.is_empty());
        }
        self.capture("resolve-palette");
    }
}
