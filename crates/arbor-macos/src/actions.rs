use super::*;
use arbor_app::{
    Slot,
    operations::{Action, Plan, Receipt},
};
use arbor_domain::{Head, Oid, Side, patch::Comparison};

pub const FILE: isize = 20;
pub const HUNK: isize = 21;
pub const LINES: isize = 22;
pub const COMMIT: isize = 23;
pub const TRACK: isize = 91;
pub const UPSTREAM: isize = 92;
pub const BRANCH: isize = 24;
pub const SWITCH: isize = 25;
pub const ACTIVITY: isize = 26;
pub const UNDO_COMMIT: isize = 27;

pub fn prompt(title: &str, message: &str, placeholder: &str, verb: &str) -> Option<String> {
    let (panel, field) = prompt_panel(title, message, placeholder, verb);
    modal_input::field(&panel, &field)
}

pub(super) fn prompt_panel(
    title: &str,
    message: &str,
    placeholder: &str,
    verb: &str,
) -> (Retained<NSAlert>, Retained<NSTextField>) {
    let panel = NSAlert::new(mt());
    panel.setMessageText(&ns(title));
    panel.setInformativeText(&ns(message));
    let field = NSTextField::initWithFrame(NSTextField::alloc(mt()), rect(0., 0., 360., 28.));
    field.setPlaceholderString(Some(&ns(placeholder)));
    field.setAccessibilityLabel(Some(&ns(title)));
    panel.setAccessoryView(Some(&field));
    panel.window().setInitialFirstResponder(Some(&field));
    panel.addButtonWithTitle(ns_string!("Cancel"));
    panel.addButtonWithTitle(&ns(verb));
    (panel, field)
}
pub fn choose(title: &str, description: &str, options: &[String], verb: &str) -> Option<usize> {
    choose_from(title, description, options, verb, 0)
}
/// Start on the option that is in effect now.
pub fn choose_from(
    title: &str,
    description: &str,
    options: &[String],
    verb: &str,
    current: usize,
) -> Option<usize> {
    if options.is_empty() {
        ask(title, "No items available.", &["OK"]);
        return None;
    }
    let (panel, field) = choice_panel(title, description, options, verb);
    if current < options.len() {
        field.selectItemAtIndex(current as isize);
    }
    (panel.runModal() == 1001).then(|| field.indexOfSelectedItem() as usize)
}
pub(super) fn choice_panel(
    title: &str,
    description: &str,
    options: &[String],
    verb: &str,
) -> (Retained<NSAlert>, Retained<NSPopUpButton>) {
    let panel = NSAlert::new(mt());
    panel.setMessageText(&ns(title));
    panel.setInformativeText(&ns(description));
    let field = NSPopUpButton::initWithFrame_pullsDown(
        NSPopUpButton::alloc(mt()),
        rect(0., 0., 480., 32.),
        false,
    );
    // NSPopUpButton searches every existing title on each addition, and drops
    // an earlier duplicate. That is slow for many refs and shifts the choice.
    if let Some(menu) = field.menu() {
        for row in options {
            let item = NSMenuItem::new(mt());
            item.setTitle(&ns(row));
            menu.addItem(&item);
        }
    }
    if !options.is_empty() {
        field.selectItemAtIndex(0);
    }
    panel.setAccessoryView(Some(&field));
    panel.addButtonWithTitle(ns_string!("Cancel"));
    panel.addButtonWithTitle(&ns(verb));
    (panel, field)
}
#[derive(Default)]
pub struct Compose {
    pub layout: Option<composer::Layout>,
    pub expanded: bool,
    pub commit: Option<Retained<NSButton>>,
    pub count: Option<Retained<NSTextField>>,
    pub subject: Option<Retained<NSTextField>>,
    pub body: Option<Retained<NSTextView>>,
    pub message: String,
    pub branch: Vec<u8>,
    pub base: Option<String>,
    pub head: Option<String>,
    pub revision: i64,
    pub submitted: Option<i64>,
    dirty_since: Option<std::time::Instant>,
    pub undo: bool,
    pub buttons: Vec<Retained<NSButton>>,
    pub notice: Option<(std::time::Instant, String)>,
}
impl Window {
    pub fn save_message(&mut self) {
        self.sample_message(true);
    }
    pub fn sample_message(&mut self, flush: bool) {
        if self.checkout.is_none() {
            return;
        }
        self.work.compose.layout_message();
        if self.composing_message() {
            if let Some(button) = &self.work.compose.commit
                && button.isEnabled()
            {
                button.setEnabled(false);
                button.setBezelColor(None);
            }
            return;
        }
        let d = &mut self.work.compose;
        let (Some(subject), Some(body)) = (&d.subject, &d.body) else {
            return;
        };
        let message = format!("{}\n\n{}", subject.stringValue(), body.string());
        let message = if message == "\n\n" {
            String::new()
        } else {
            message
        };
        let summary = subject.stringValue().to_string();
        let n = summary.chars().count();
        if let Some(label) = &d.count
            && label.tag() != n as isize + 1
        {
            label.setTag(n as isize + 1);
            label.setStringValue(&ns(&format!("{n} / 50")));
            label.setAccessibilityLabel(Some(&ns(&format!(
                "{n} characters in summary. Suggested length 50."
            ))));
            label.setToolTip(Some(ns_string!(
                "Aim for 50 characters. Longer summaries are allowed."
            )));
            label.setAlignment(NSTextAlignment::Right);
            let color = if n > 50 {
                NSColor::systemOrangeColor()
            } else {
                secondary_color()
            };
            label.setTextColor(Some(&color));
        }
        if d.message != message {
            self.work.leave = None;
            if message.is_empty() {
                d.base = None;
            } else if d.message.is_empty() || d.base.is_none() {
                d.base = d.head.clone();
            }
            d.message = message;
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as i64;
            d.revision = time.max(d.revision.saturating_add(1));
            d.dirty_since = Some(std::time::Instant::now());
        }
        if d.dirty_since
            .is_some_and(|at| flush || at.elapsed().as_millis() >= 300)
        {
            d.dirty_since = None;
            // One failure must not end autosave until the window closes.
            self.work.drafts.resume(std::time::Duration::from_secs(30));
            self.work.drafts.edit(arbor_app::drafts::Save {
                branch: d.branch.clone(),
                base: d.base.clone(),
                revision: d.revision,
                message: d.message.clone(),
            });
            self.dispatch_draft();
        }
        if let Some(b) = &self.work.compose.commit {
            let enabled = self.allowed(COMMIT);
            if b.isEnabled() != enabled {
                b.setEnabled(enabled);
                let color = enabled.then(accent);
                b.setBezelColor(color.as_deref());
            }
        }
    }
    pub fn composing_message(&self) -> bool {
        self.composing() && self.composer_focused()
    }

    /// Review accepts the Commit shortcut from anywhere in the window.
    pub fn commit_key_context(&self) -> bool {
        self.work.review || self.composer_focused()
    }

    fn composer_focused(&self) -> bool {
        let d = &self.work.compose;
        self.window.firstResponder().is_some_and(|r| {
            d.subject
                .as_ref()
                .and_then(|f| f.currentEditor())
                .is_some_and(|e| std::ptr::eq(&*e as &NSResponder, &*r))
                || d.body
                    .as_ref()
                    .is_some_and(|body| std::ptr::eq(&**body as &NSResponder, &*r))
        })
    }
    pub fn load_message(&mut self, saved: arbor_app::drafts::Save) {
        let d = &mut self.work.compose;
        if !self.work.drafts.acknowledge(&saved) {
            self.draft_problem();
        } else if d.branch == saved.branch
            && saved.revision > d.revision
            && d.dirty_since.is_none()
            && self.work.drafts.pending(&saved.branch).is_none()
        {
            d.message = saved.message;
            d.revision = saved.revision;
            d.base = saved.base;
            d.restore();
            if d.moved().is_some() {
                self.status_summary();
            }
        }
        self.dispatch_draft();
    }
    pub fn prepare_compose(&mut self, s: &Snapshot) {
        self.save_message();
        let d = &mut self.work.compose;
        d.retire_fields();
        let key = s
            .status
            .head
            .as_ref()
            .map(arbor_app::drafts::key)
            .unwrap_or_default();
        d.head = s.status.head.as_ref().map(arbor_app::drafts::base);
        if key != d.branch {
            d.expanded = false;
            d.branch = key;
            (d.revision, d.message, d.base) = self
                .work
                .drafts
                .pending(&d.branch)
                .map(|s| (s.revision, s.message.clone(), s.base.clone()))
                .unwrap_or_default();
            if !d.branch.is_empty() {
                self.work.drafts.load(d.branch.clone());
                self.dispatch_draft();
            }
        }
    }
    pub fn submit(&mut self, action: Action) {
        if let Some(s) = &self.snapshot
            && !self.session.pending(Slot::Write)
        {
            self.status
                .setStringValue(&ns(&format!("{}…", action.title())));
            self.session
                .request(Query::Write(Plan::new(s.clone(), action)))
        }
    }
    pub(super) fn require_new_review(&mut self) {
        self.work.compose.submitted = None;
        self.work.review = false;
        self.work.review_required = true;
        self.work.committed = None;
    }
    pub fn written(&mut self, r: Receipt) {
        self.save_message();
        if r.cleanup_deferred
            && !self
                .work
                .audit
                .iter()
                .any(|notice| notice.starts_with("Cleanup deferred"))
        {
            self.work.audit.push("Cleanup deferred · Arbor could not remove every expired protection. Inspect the remaining items before making further changes.".into());
        }
        if r.verified && matches!(r.action, "Cherry-pick" | "Revert") {
            self.remember();
            self.work.query.clear();
            self.work.review = false;
            self.work.history = r.committed.is_some();
            self.work.selected_commit = r.committed.clone();
            self.work.scope = Scope::Current;
            self.work.restore_history = None;
        }
        self.announce_receipt(&r);
        let d = &mut self.work.compose;
        if r.action == "Commit" && r.verified {
            if d.submitted.take() == Some(d.revision) {
                self.work.focus_edits = true;
                if let Some(subject) = &d.subject {
                    composer::forget_undo(subject);
                    subject.setStringValue(ns_string!(""))
                }
                if let Some(body) = &d.body {
                    composer::forget_undo(body);
                    body.setString(ns_string!(""))
                }
                self.save_message();
            }
            self.work.review = false;
            self.work.history = false;
        }
        if r.verified && matches!(r.action, "Fetch" | "Pull") {
            self.work.chrome.fetch = Some(std::time::Instant::now());
        }
        if !r.verified {
            if matches!(r.action, "Commit" | "Amend") {
                self.require_new_review();
            }
            let alert = NSAlert::new(mt());
            alert.setAlertStyle(NSAlertStyle::Critical);
            alert.setMessageText(&ns(&format!("Verify the result of {}", r.action)));
            if let Some(id) = &r.observed_head {
                let area = view(rect(0., 0., 550., 53.));
                label(
                    &area,
                    "Observed HEAD",
                    rect(0., 27., 550., 22.),
                    TOP,
                    13.,
                    true,
                );
                let value = label(&area, id.full(), rect(0., 2., 550., 22.), TOP, 13., false);
                value.setSelectable(true);
                value.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13., 0.)));
                value.setAccessibilityLabel(Some(ns_string!("Observed HEAD")));
                alert.setAccessoryView(Some(&area));
            }
            alert.setInformativeText(&ns(&r.summary));
            alert.addButtonWithTitle(ns_string!("OK"));
            if self.probe && self.ticks == 512 {
                assert!(
                    r.summary.contains("HEAD changed")
                        && r.committed.is_none()
                        && r.observed_head.is_some()
                );
                assert!(!self.work.review && self.work.review_required);
                alert.layout();
                self.capture_alert("commit-unconfirmed", &alert);
                self.ticks = 513;
            } else if self.probe {
                assert!(self.observation_fixture() && self.ticks == 562);
                assert!(
                    r.committed.is_none()
                        && r.observed_head.is_some()
                        && !r.paused
                        && r.summary.contains("index is missing")
                );
                alert.layout();
                self.capture_alert("commit-index-missing", &alert);
                self.ticks = 563;
            } else {
                alert.runModal();
            }
        }
        if r.verified && matches!(r.action, "Amend" | "Merge") {
            self.work.unsent = None;
        }
        if let Some(id) = r.committed {
            self.work.committed = Some(id);
        }
        self.work.compose.notice = r.verified.then(|| (std::time::Instant::now(), r.summary));
        if r.verified {
            self.work.completed_replay = r.replay.filter(replay_result::available);
        }
        if let Some(state) = r.diverged {
            self.session.invalidate(Slot::Status);
            self.show_changes(state.clone());
            self.review_divergence(state);
        } else {
            self.snapshot = None;
        }
        self.refresh();
    }
    pub fn action(&mut self, tag: isize) {
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        if self.session.pending(Slot::Write) {
            return;
        }
        if matches!(tag, FILE | HUNK | LINES) && !self.file_filter_current() {
            self.status.setStringValue(ns_string!(
                "The filter changed. Check the visible files before staging."
            ));
            return;
        }
        // Buttons and Space also arrive here. Refuse before asking, not after.
        if tag == FILE
            && s.operation != arbor_domain::Operation::Idle
            && let Some(reason) = self.command_issue(FILE)
        {
            self.status.setStringValue(&ns(reason));
            return;
        }
        match tag {
            FILE if self.work.review => {
                if let Some(table) = &self.files
                    && let Some(Some(change)) =
                        self.work.rows.get(table.table.selectedRow() as usize)
                    && change.side == Side::Staged
                {
                    self.request_batch(s, vec![change.clone()])
                }
            }
            FILE | HUNK | LINES => {
                if tag == FILE
                    && !self.work.history
                    && !self.work.review
                    && let Some(list) = &self.files
                    && list.table.numberOfSelectedRows() > 1
                {
                    let indexes = list.table.selectedRowIndexes();
                    let mut i = indexes.firstIndex();
                    let mut changes = Vec::new();
                    while i < self.work.rows.len() {
                        if let Some(c) = &self.work.rows[i] {
                            changes.push(c.clone())
                        }
                        i = indexes.indexGreaterThanIndex(i);
                    }
                    if changes.first().is_none_or(|a| {
                        changes
                            .iter()
                            .any(|c| c.side != a.side || c.side == Side::Conflict)
                    }) {
                        ask(
                            "Choose one group",
                            "Select only staged files or only unstaged files.",
                            &["OK"],
                        );
                        return;
                    }
                    self.request_batch(s, changes);
                    return;
                }
                let Some(patch) = self.work.patch.clone() else {
                    return;
                };
                let Comparison::Change(c) = &patch.comparison else {
                    return;
                };
                if self
                    .work
                    .rows
                    .get(self.files.as_ref().unwrap().table.selectedRow() as usize)
                    != Some(&Some(c.clone()))
                {
                    return;
                }
                if let Some(reason) = s.features.stage_limit(c, tag != FILE) {
                    self.work.file_issue = Some(reason);
                    self.status.setStringValue(&ns(reason));
                    return;
                }
                if tag == FILE && self.work.options != Default::default() {
                    // Review the exact canonical patch, including any hidden
                    // whitespace. Never hand the filtered document to a writer.
                    self.request_batch(s, vec![c.clone()]);
                    return;
                }
                let mut selection = vec![];
                let side = if c.side == Side::Staged {
                    "Unstage"
                } else {
                    "Stage"
                };
                if tag != FILE {
                    if self.work.other.is_some()
                        || self.work.whitespace
                        || self.work.options != Default::default()
                    {
                        ask(
                            "Use the unified diff",
                            "Choose View → Reset Diff Display to select changes.",
                            &["OK"],
                        );
                        return;
                    }
                    selection = self.selected_records(tag);
                    if selection.is_empty() {
                        self.status.setStringValue(if tag == HUNK {
                            ns_string!(
                                "Choose an expanded hunk and clear line marks before applying it."
                            )
                        } else {
                            ns_string!("Select changed lines in the current diff.")
                        });
                        return;
                    }
                }
                let title = if selection.is_empty() {
                    format!("{side} {}?", c.path.display())
                } else {
                    format!("{side} {} lines in {}?", selection.len(), c.path.display())
                };
                let mut desc = format!(
                    "This changes only the index. Your working file stays in place.\n{}",
                    file_info::description(&s, &patch)
                );
                if c.side == Side::Unstaged && c.code == b'A' {
                    desc.push_str(
                        "\nStaging will include this file in the next commit, even if it is empty.",
                    )
                } else if c.code == b'?' {
                    desc.push_str("\nThis file will become tracked. Check it for secrets.")
                }
                if let Some(old) = &c.original {
                    if c.code == b'C' {
                        desc.push_str(&format!(
                            "\nCopied from {}. Only the destination is affected.",
                            old.display()
                        ))
                    } else {
                        desc.push_str(&format!("\nIncludes the original path {}", old.display()))
                    }
                }
                if s.status
                    .changes
                    .iter()
                    .any(|x| x.side == Side::Staged && x.path == c.path)
                {
                    desc.push_str("\nA unique staged version will be copied to private, unencrypted Arbor storage. It may contain secrets. Use Activity to save a copy.");
                }
                let preview = !self.probe || self.line_fixture() || self.hunk_fixture();
                #[cfg(feature = "ui-bench")]
                let preview = preview || study::checking_lines();
                if !selection.is_empty() && preview {
                    self.work.headers.pending = Some(tag);
                    self.session.request(Query::Excerpt(Plan::new(
                        s,
                        Action::Stage { patch, selection },
                    )));
                    return;
                }
                if self.probe || ask(&title, &desc, &["Cancel", side]) == 1 {
                    self.submit(Action::Stage { patch, selection })
                }
            }
            COMMIT => {
                if !self.allowed(COMMIT) {
                    return;
                }
                let reviewed = self.work.patch.clone().filter(|_| self.work.review);
                if reviewed.as_ref().is_some_and(|p| p.limitation.is_some())
                    && ask(
                        "Some contents are unavailable",
                        "The commit includes every staged file, including files outside the preview limits. Inspect them externally first.",
                        &["Cancel", "Commit All Staged"],
                    ) != 1
                {
                    return;
                }
                self.save_message();
                let d = &mut self.work.compose;
                let message = d.message.clone();
                if message.lines().next().is_none_or(|v| v.trim().is_empty()) {
                    ask(
                        "Enter a summary",
                        "Describe the staged changes before committing.",
                        &["OK"],
                    );
                    return;
                }
                if !self.review_draft() {
                    return;
                }
                self.work.compose.submitted = Some(self.work.compose.revision);
                self.submit(match reviewed {
                    Some(reviewed) => Action::Commit { message, reviewed },
                    None => Action::CommitIndex { message },
                });
            }
            BRANCH => self.branch(self.commit_target().cloned()),
            TRACK | UPSTREAM => {
                let branches = s
                    .refs
                    .iter()
                    .filter_map(|r| {
                        let name =
                            std::str::from_utf8(r.name.strip_prefix(b"refs/remotes/")?).ok()?;
                        Some((name, r.tip.clone()))
                    })
                    .collect::<Vec<_>>();
                let checkout = tag == TRACK;
                let choices = branches
                    .iter()
                    .map(|(name, id)| {
                        let name = arbor_domain::display_bytes(name.as_bytes());
                        format!("{name}   ·   {}", id.short())
                    })
                    .collect::<Vec<_>>();
                let Some(i) = choose(
                    if checkout {
                        "Check out a remote branch"
                    } else {
                        "Set upstream"
                    },
                    "Choose a local tracking ref. Fetch first to update these observations.",
                    &choices,
                    "Continue",
                ) else {
                    return;
                };
                let Some((upstream, tip)) = branches.get(i) else {
                    return;
                };
                let shown = arbor_domain::display_bytes(upstream.as_bytes());
                let local = if checkout {
                    let Some(name) = prompt(
                        "Create tracking branch",
                        &format!(
                            "Switch to a new local branch tracking {shown} at {}. This updates the files on disk.",
                            tip.short()
                        ),
                        "Local branch name",
                        "Create and Switch",
                    ) else {
                        return;
                    };
                    name
                } else {
                    let Some(Head::Attached(name, _)) = &s.status.head else {
                        return;
                    };
                    let Ok(local) = String::from_utf8(name.clone()) else {
                        return;
                    };
                    if ask(
                        "Set upstream?",
                        &format!(
                            "Configure {} to track {shown}. No commits or files will change.",
                            arbor_domain::display_bytes(local.as_bytes())
                        ),
                        &["Cancel", "Set Upstream"],
                    ) != 1
                    {
                        return;
                    }
                    local
                };
                self.submit(Action::Track {
                    local,
                    upstream: (*upstream).to_owned(),
                    tip: tip.clone(),
                    checkout,
                });
            }
            SWITCH => {
                let branches = s
                    .refs
                    .iter()
                    .filter_map(|r| {
                        Some((
                            std::str::from_utf8(r.name.strip_prefix(b"refs/heads/")?)
                                .ok()?
                                .to_owned(),
                            r.tip.clone(),
                        ))
                    })
                    .collect::<Vec<_>>();
                if let Some(i) = choose(
                    "Switch branch",
                    "The working tree must be clean. This updates files on disk.",
                    &branches
                        .iter()
                        .map(|(b, id)| {
                            let name = arbor_domain::display_bytes(b.as_bytes());
                            format!("{name}   ·   {}", id.short())
                        })
                        .collect::<Vec<_>>(),
                    "Switch",
                ) && let Some((branch, tip)) = branches.get(i)
                {
                    self.submit(Action::Switch {
                        branch: branch.clone(),
                        tip: tip.clone(),
                    })
                }
            }
            ACTIVITY | UNDO_COMMIT => {
                self.work.compose.undo = tag == UNDO_COMMIT;
                self.session.request(Query::Activity(s.clone(), false))
            }
            _ => {}
        }
    }
    fn branch(&mut self, start: Option<Oid>) {
        let Some(id) = start else {
            ask(
                "No starting commit",
                "Select a single commit in History or create the first commit before branching.",
                &["OK"],
            );
            return;
        };
        if let Some(name) = prompt(
            "Create branch",
            &format!(
                "Start at {}. You can choose whether to switch next.",
                id.short()
            ),
            "Branch name",
            "Continue",
        ) {
            let clean = self.snapshot.as_ref().is_some_and(|s| s.status.clean());
            let choice = ask(
                "Create branch?",
                &format!(
                    "Create {name} at {}. Switching changes files on disk and requires a clean checkout.",
                    id.short()
                ),
                if clean {
                    &["Cancel", "Create", "Create and Switch"]
                } else {
                    &["Cancel", "Create"]
                },
            );
            if matches!(choice, 1 | 2) {
                self.submit(Action::Branch {
                    name,
                    start: Some(id),
                    switch: choice == 2,
                })
            }
        }
    }
}
impl Compose {
    pub fn restore(&self) {
        let (summary, body) = self
            .message
            .split_once("\n\n")
            .unwrap_or((&self.message, ""));
        if let Some(field) = &self.subject {
            field.setStringValue(&ns(summary))
        }
        if let Some(editor) = &self.body {
            editor.setString(&ns(body))
        }
    }
}

impl Window {
    pub fn hook_probe(&mut self) {
        let testing_progress = std::env::args_os()
            .nth(1)
            .is_some_and(|arg| arg == "--hook-probe");
        if testing_progress && self.ticks == 512 && self.session.pending(Slot::Write) {
            let marker = self
                .checkout
                .as_ref()
                .unwrap()
                .git_dir
                .canonical
                .join("preparation-shown");
            if !marker.exists()
                && self
                    .status
                    .stringValue()
                    .to_string()
                    .starts_with("Preparing the commit tree")
            {
                assert!(self.status.stringValue().to_string().contains("⌘. to stop"));
                assert!(self.allowed(CANCEL) && !self.allowed(COMMIT));
                self.capture("index-preparation");
                std::fs::write(marker, []).unwrap();
            }
            return;
        }
        if [Slot::Status, Slot::Write, Slot::Draft, Slot::Detail]
            .into_iter()
            .any(|s| self.session.pending(s))
        {
            return;
        }
        let draft = "Verify retry limits";
        match self.ticks {
            510 => {
                self.work
                    .compose
                    .subject
                    .as_ref()
                    .unwrap()
                    .setStringValue(&ns(draft));
                self.save_message();
                self.command(REVIEW);
                self.ticks = 511;
            }
            511 => {
                let patch = self.work.patch.as_ref().unwrap();
                assert_eq!(patch.comparison, Comparison::Staged);
                assert!(!patch.text().contains("README.md"));
                self.command(COMMIT);
                self.command(COMMIT);
                assert!(self.session.pending(Slot::Write));
                self.ticks = 512;
            }
            512 => panic!("Expected the hook to produce a commit mismatch"),
            513 => {
                let snapshot = self.snapshot.clone().unwrap();
                assert!(!self.work.review);
                let dir = &snapshot.repo.git_dir.canonical;
                assert!(!testing_progress || dir.join("preparation-shown").exists());
                assert!(self.work.compose.message.starts_with(draft));
                let stopped = dir.join("probe-unconfirmed").exists();
                assert_eq!(
                    snapshot
                        .status
                        .changes
                        .iter()
                        .any(|c| c.side == Side::Staged),
                    stopped
                );
                if stopped {
                    assert!(self.work.review_required && !self.allowed(COMMIT));
                    assert!(self.work.committed.is_none() && self.work.compose.submitted.is_none());
                    self.command(COMMIT);
                    assert!(!self.session.pending(Slot::Write));
                    let staged = self
                        .work
                        .rows
                        .iter()
                        .position(|row| row.as_ref().is_some_and(|c| c.side == Side::Staged))
                        .unwrap();
                    self.files.as_ref().unwrap().select(staged);
                    self.selection_changed();
                    if self.session.pending(Slot::Detail) {
                        return;
                    }
                    assert!(
                        self.work
                            .patch
                            .as_ref()
                            .is_some_and(|p| p.text().contains("+log = true"))
                    );
                    self.capture("commit-repeat-blocked");
                }
                assert_eq!(
                    std::fs::read(snapshot.repo.git_dir.canonical.join("probe-hook-count"))
                        .unwrap(),
                    b"invoked\n"
                );
                eprintln!(
                    "One hook invocation after two submissions. Refreshed status and retained draft."
                );
                self.command(ACTIVITY);
                self.ticks = 514;
            }
            514 => assert!(self.session.pending(Slot::Activity)),
            _ => unreachable!(),
        }
    }
}

impl Window {
    pub fn review_probe(&mut self) {
        if [Slot::Write, Slot::Detail, Slot::Draft, Slot::Status]
            .iter()
            .any(|s| self.session.pending(*s))
        {
            return;
        }
        let s = self.snapshot.as_ref().unwrap();
        let draft = "Cap retry delays";
        let next = "Document retry defaults";
        match self.ticks {
            520 => {
                assert_eq!(s.status.paths(), 4);
                assert_eq!(s.status.changes.len(), 5);
                self.work
                    .filter
                    .as_ref()
                    .unwrap()
                    .setStringValue(ns_string!("README"));
                self.selection_changed();
            }
            521 => {
                let visible = self.work.rows.iter().flatten().collect::<Vec<_>>();
                assert_eq!(visible.len(), 1);
                assert_eq!(visible[0].path.bytes(), b"README.md");
                self.capture("filtered-changes");
                self.work
                    .compose
                    .subject
                    .as_ref()
                    .unwrap()
                    .setStringValue(&ns(draft));
                self.save_message();
                self.command(REVIEW);
            }
            522 | 524 => {
                let patch = self.work.patch.as_ref().unwrap();
                assert!(self.work.review && self.work.compose.message.starts_with(draft));
                let text = patch.text();
                assert!(text.contains("+delay = min") && text.contains("+test capped_delay"));
                assert!(
                    !text.contains("README")
                        && !text.contains("trace.json")
                        && !text.contains("+log = true")
                );
                assert_eq!(self.work.rows.iter().flatten().count(), 5);
                if self.ticks == 524 {
                    assert!(s.repo.git_dir.canonical.join("rejected").is_file());
                    self.capture("review-retry");
                }
                self.command(COMMIT);
                assert!(self.session.pending(Slot::Write));
                if self.ticks == 524 {
                    self.work
                        .compose
                        .subject
                        .as_ref()
                        .unwrap()
                        .setStringValue(&ns(next));
                    self.save_message();
                }
            }
            523 => panic!("The first hook should reject the submission"),
            525 => {
                assert!(!self.work.review);
                assert_eq!(s.status.paths(), 3);
                assert!(self.work.compose.message.starts_with(next));
                assert_eq!(
                    self.work
                        .compose
                        .subject
                        .as_ref()
                        .unwrap()
                        .stringValue()
                        .to_string(),
                    next
                );
                self.selection_changed();
            }
            526 => {
                self.capture("next-draft");
                eprintln!(
                    "Filtered file list, full staged review, hook refusal and next draft retention passed."
                );
                self.stop_probe();
                return;
            }
            _ => unreachable!(),
        }
        self.ticks += 1;
    }
}
