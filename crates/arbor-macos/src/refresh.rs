//! Keep the last successful rendering available for inspection while refusing
//! to treat it as authority for new commands. A successful read rebuilds it.
use super::*;
use arbor_app::Slot;

/// Keep the first screenful of an explicit navigation responsive while Git
/// reads on workers. Never start this for a watcher refresh or session restore.
pub(super) struct Navigation {
    activity: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    started: std::time::Instant,
}
impl Drop for Navigation {
    fn drop(&mut self) {
        // SAFETY: the unique matching token lives on the main thread. Dropping
        // the window also balances an in-flight request exactly once.
        unsafe { objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.activity) }
    }
}
impl Window {
    pub(super) fn begin_navigation(&mut self) {
        self.navigation.get_or_insert_with(|| Navigation {
            activity: objc2_foundation::NSProcessInfo::processInfo()
                .beginActivityWithOptions_reason(
                    objc2_foundation::NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
                    ns_string!("Opening a repository view in Arbor"),
                ),
            started: std::time::Instant::now(),
        });
    }
    pub(super) fn finish_navigation(&mut self) {
        if let Some(activity) = &self.navigation
            && (activity.started.elapsed() >= std::time::Duration::from_secs(3)
                || ![Slot::Status, Slot::Detail, Slot::History, Slot::CommitInfo]
                    .iter()
                    .any(|slot| self.session.pending(*slot)))
        {
            self.navigation = None;
        }
    }
}

type Frozen = Vec<(Retained<NSControl>, Option<Retained<NSColor>>)>;
fn freeze(root: &NSView, frozen: &mut Frozen) {
    let button = root
        .downcast_ref::<NSButton>()
        .filter(|button| button.tag() > 0);
    if let Some(control) = root.downcast_ref::<NSControl>()
        && control.isEnabled()
        && (button.is_some()
            || root.downcast_ref::<NSSegmentedControl>().is_some()
            || root.downcast_ref::<NSTableView>().is_some()
            || root.downcast_ref::<NSSearchField>().is_some())
    {
        let color = button.and_then(|button| button.bezelColor());
        control.setEnabled(false);
        frozen.push((objc2::Message::retain(control), color));
    }
    if let Some(button) = button {
        button.setBezelColor(None);
    }
    for child in root.subviews().iter() {
        freeze(&child, frozen);
    }
}
fn preview_rows(list: &List, changes: &[arbor_domain::Change]) {
    list.rows(
        changes
            .iter()
            .map(|c| {
                let side = match c.side {
                    arbor_domain::Side::Conflict => "Conflict",
                    arbor_domain::Side::Staged => "Staged",
                    arbor_domain::Side::Unstaged => "Unstaged",
                };
                Row::Record {
                    title: c.path.display(),
                    subtitle: c.original.as_ref().map_or_else(
                        || side.into(),
                        |old| format!("{side}    ·    from {}", old.display()),
                    ),
                    badge: (c.code as char).to_string(),
                    warning: c.side == arbor_domain::Side::Conflict,
                }
            })
            .collect(),
    );
}

impl Window {
    fn incomplete_view(&mut self, partial: Option<&arbor_app::IncompleteStatus>) {
        let root = self.canvas();
        let size = root.bounds().size;
        let (w, h) = (size.width, size.height);
        fill(&root, &NSColor::windowBackgroundColor());
        let changes = partial.map_or(&[][..], |p| p.changes.as_slice());
        let name = self
            .checkout
            .as_ref()
            .map(|repo| folder_name(repo))
            .unwrap_or_default();
        self.window
            .setTitle(&ns(&format!("{name} — Incomplete status")));
        let text = if changes.is_empty() {
            format!("{name}    ·    No verified status available")
        } else {
            format!(
                "{name}    ·    Partial result    ·    Showing {} completed entries",
                changes.len()
            )
        };
        label(
            &root,
            &text,
            rect(22., h - 101., w - 44., 26.),
            WIDE | TOP,
            16.,
            true,
        );
        self.files = if changes.is_empty() {
            None
        } else {
            let list = List::new(
                &root,
                rect(0., 45., w, h - 158.),
                WIDE | TALL,
                "Incomplete status, read only",
            );
            list.table.setRowHeight(54.);
            preview_rows(&list, changes);
            Some(list)
        };
        self.detail = None;
        self.status = label(&root, "", rect(22., 11., w - 44., 23.), WIDE, 13., false);
    }

    pub fn status_failed(&mut self, failure: &anyhow::Error) {
        self.work.held = None;
        self.navigation = None;
        self.loading = None;
        for view in [&self.detail, &self.work.other].into_iter().flatten() {
            view.setAccessibilityHelp(None);
        }
        self.speech.pending_index = None;
        let error = failure.to_string();
        let error = error.as_str();
        if self.snapshot.is_none() {
            self.incomplete_view(failure.downcast_ref());
        }
        let Some(root) = self.window.contentView() else {
            return;
        };
        self.dismiss();
        self.save_message();
        for slot in [
            Slot::Detail,
            Slot::Inventory,
            Slot::Activity,
            Slot::History,
            Slot::CommitInfo,
        ] {
            self.session.invalidate(slot);
        }
        if let Some(old) = self.stale_banner.take() {
            old.removeFromSuperview();
        } else {
            self.frozen_status = Some(self.status.stringValue());
        }
        freeze(&root, &mut self.frozen);
        self.work.compose.submitted = None;
        self.work.review_required |= self.work.review;
        self.work.review = false;
        self.work.headers.clear();
        self.work.patch = None;
        self.work.compose.notice = None;
        self.status.setStringValue(ns_string!(
            "Stale view    ·    Git actions paused    ·    Refresh with ⌘R"
        ));
        let size = root.bounds().size;
        let width = size.width - 85.;
        let bar = view(rect(85., size.height - 59., width, 59.));
        place(&root, &bar, bar.frame(), WIDE | TOP);
        fill(&bar, &bar_color());
        tint(
            &bar,
            bar.bounds(),
            WIDE,
            &NSColor::systemOrangeColor().colorWithAlphaComponent(0.12),
            0.,
        );
        let title = if self.snapshot.is_some() {
            "Showing the last verified state"
        } else {
            "Unable to verify this checkout"
        };
        label(
            &bar,
            title,
            rect(14., 30., width - 297., 22.),
            WIDE,
            14.,
            true,
        );
        let reason = label(
            &bar,
            error,
            rect(14., 6., width - 297., 21.),
            WIDE,
            12.,
            false,
        );
        reason.setToolTip(Some(&ns(error)));
        reason.setSelectable(true);
        button(
            &bar,
            "Repositories",
            rect(width - 276., 12., 137., 34.),
            RIGHT,
            LIBRARY,
        );
        let refresh = button(
            &bar,
            "Refresh",
            rect(width - 130., 12., 114., 34.),
            RIGHT,
            REFRESH,
        );
        refresh.setBezelColor(Some(&accent()));
        refresh.setAccessibilityLabel(Some(&ns(&format!("Refresh checkout. {error}"))));
        self.stale_banner = Some(bar);
    }
    /// Undo the freeze for a view that outlived the failed read.
    pub(super) fn thaw(&mut self) {
        for (control, color) in self.frozen.drain(..) {
            control.setEnabled(true);
            if let Some(button) = control.downcast_ref::<NSButton>() {
                button.setBezelColor(color.as_deref());
            }
        }
        // A panel uses the same line for its own notes.
        if let Some(text) = self.frozen_status.take() {
            self.status.setStringValue(&text);
        }
        if let Some(panel) = &mut self.panel {
            panel.reload(&mut self.session);
        }
    }
    pub fn check_for_changes(&mut self) {
        if self.checkout.is_some() && self.session.changed() {
            self.refresh();
        }
    }
}

impl Window {
    // History and stash probes also use steps 550 and 551. Select the
    // observation fixture by launch argument, never by a shared step number.
    pub(super) fn observation_fixture(&self) -> bool {
        cfg!(debug_assertions)
            && self.probe
            && std::env::args_os()
                .nth(1)
                .is_some_and(|arg| arg == "--refresh-probe" || arg == "--handoff-probe")
    }
    pub fn refresh_probe(&mut self) {
        use arbor_domain::Side;
        assert!(
            self.probe_start.elapsed().as_secs() < 15,
            "Timed out at observation step {}",
            self.ticks
        );
        self.check_for_changes();
        if [Slot::Status, Slot::Detail, Slot::Draft, Slot::Write]
            .into_iter()
            .any(|s| self.session.pending(s))
        {
            return;
        }
        assert!(
            !self.session.watch_failed(),
            "Expected a real native watcher"
        );
        let home = self
            .checkout
            .as_ref()
            .unwrap()
            .root
            .canonical
            .parent()
            .unwrap()
            .to_path_buf();
        let signal = |name: &str| std::fs::write(home.join(name), []).unwrap();
        let draft = "Retain this local draft";
        let state = self.snapshot.as_ref().unwrap();
        match self.ticks {
            530 => {
                assert!(
                    state
                        .identity
                        .as_ref()
                        .unwrap()
                        .author
                        .starts_with("Initial Name")
                );
                self.verify_focus();
                let i = self
                    .work
                    .rows
                    .iter()
                    .position(|v| {
                        v.as_ref()
                            .is_some_and(|change| change.path.bytes() == b"README.md")
                    })
                    .unwrap();
                self.files.as_ref().unwrap().select(i);
                self.selection_changed();
                self.work
                    .compose
                    .subject
                    .as_ref()
                    .unwrap()
                    .setStringValue(&ns(draft));
                self.save_message();
            }
            531 => {
                assert!(
                    self.work
                        .patch
                        .as_ref()
                        .unwrap()
                        .text()
                        .contains("+Atlas draft")
                );
                assert!(self.allowed(EDIT_FILE) && !self.allowed(MERGE_FILE));
                self.session.request(Query::OpenFile(
                    state.repo.clone(),
                    self.work.current.clone().unwrap(),
                    if self.handoff_probe() {
                        home.join("Arbor Fixture Receiver.app")
                    } else {
                        PathBuf::from("/System/Applications/TextEdit.app")
                    },
                ));
                self.ticks = 544;
                return;
            }
            544 => {
                if !home.join("received").exists() || self.opening_file.is_some() {
                    return;
                }
                self.ticks = 531;
                signal("edit");
            }
            545 => {
                self.ticks = 531;
                signal("edit");
            }
            532 => {
                if !self
                    .work
                    .patch
                    .as_ref()
                    .is_some_and(|p| p.text().contains("+External README"))
                {
                    return;
                }
                assert_eq!(
                    self.work.current.as_ref().unwrap().path.bytes(),
                    b"README.md"
                );
                eprintln!(
                    "Selected working copy diff refreshed in {:?} after requesting external edit.",
                    self.probe_start.elapsed()
                );
                self.command(REVIEW);
            }
            533 => {
                assert!(self.work.review && self.work.patch.is_some());
                signal("lock");
            }
            534 => {
                if self.stale_banner.is_none() {
                    return;
                }
                assert!(home.join("atlas/.git/index.lock").exists());
                assert!(!self.allowed(COMMIT) && !self.allowed(FILE) && self.allowed(REFRESH));
                self.command(COMMIT);
                assert!(!self.session.pending(Slot::Write));
                self.capture("stale-lock");
                assert!(self.command_issue(DIAGNOSTICS).is_none());
                self.copy_diagnostics();
                signal("release");
            }
            535 => {
                if self.stale_banner.is_some() {
                    return;
                }
                assert!(!self.work.review && self.work.compose.message.starts_with(draft));
                assert!(self.work.review_required && !self.allowed(COMMIT));
                self.command(REVIEW);
                assert!(!self.allowed(COMMIT));
            }
            536 => {
                assert!(self.work.review && self.work.patch.is_some());
                assert!(!self.work.review_required && self.allowed(COMMIT));
                // Keep typing while another process changes the index.
                let subject = self.work.compose.subject.clone().unwrap();
                self.window.makeFirstResponder(Some(&subject));
                let editor = self
                    .window
                    .firstResponder()
                    .and_then(|r| r.downcast::<NSTextView>().ok())
                    .unwrap();
                let end = editor.string().length();
                editor.setSelectedRange(NSRange::new(end, 0));
                // SAFETY: an in-bounds insertion into this main-thread field editor.
                unsafe {
                    editor.insertText_replacementRange(ns_string!(" kept"), NSRange::new(end, 0));
                }
                self.sample_message(true);
                assert!(self.window.undoManager().unwrap().canUndo());
                signal("stage");
            }
            537 => {
                if !state.status.changes.iter().any(|change| {
                    change.side == Side::Staged && change.path.bytes() == b"README.md"
                }) {
                    return;
                }
                assert!(!self.work.review && self.work.compose.message.starts_with(draft));
                self.selection_changed();
                if self.work.patch.is_none() {
                    return;
                }
                let pane = self.active_pane();
                let caret = draft.len() + " kept".len();
                assert!(
                    matches!(pane, Some(focus::Pane::Summary(_, r)) if r.location == caret),
                    "the refresh moved the keyboard"
                );
                // The old entries describe a field that no longer exists.
                assert!(!self.window.undoManager().unwrap().canUndo());
                assert!(self.work.review_required && !self.allowed(COMMIT));
                assert!(!self.work.compose.commit.as_ref().unwrap().isEnabled());
                self.command(COMMIT);
                assert!(!self.session.pending(Slot::Write));
                self.capture("external-index");
                signal("config");
            }
            538 => {
                if !state
                    .identity
                    .as_ref()
                    .is_some_and(|i| i.author.starts_with("Updated Name"))
                {
                    return;
                }
                self.session.activated();
                self.check_for_changes();
                assert!(self.session.pending(Slot::Status));
            }
            539 => {
                assert!(self.work.compose.message.starts_with(draft));
                assert!(!self.allowed(COMMIT));
                self.command(REVIEW);
                assert!(!self.allowed(COMMIT));
            }
            540 => {
                assert!(self.work.review && !self.work.review_required && self.allowed(COMMIT));
                assert!(
                    self.work
                        .patch
                        .as_ref()
                        .unwrap()
                        .text()
                        .contains("+External README")
                );
                assert!(state.identity.as_ref().unwrap().signing_enabled());
                signal("rotate");
            }
            541 => {
                if self.work.review {
                    return;
                }
                self.selection_changed();
                if self.work.patch.is_none() {
                    return;
                }
                let state = self.snapshot.as_ref().unwrap();
                assert!(state.identity.as_ref().unwrap().signing_enabled());
                assert!(self.work.review_required && !self.allowed(COMMIT));
                assert!(self.work.compose.message.starts_with(draft));
                assert!(
                    self.status
                        .stringValue()
                        .to_string()
                        .contains("signing changed")
                );
                self.command(COMMIT);
                assert!(!self.session.pending(Slot::Write));
                self.capture("signing-expired");
                self.command(REVIEW);
            }
            542 => {
                assert!(self.work.review && self.allowed(COMMIT));
                self.workspace_command(HISTORY);
                signal("rotate-again");
            }
            543 => {
                if !home.join("rotated").exists() {
                    return;
                }
                self.session.activated();
                self.check_for_changes();
                assert!(self.session.pending(Slot::Status));
                self.ticks = 545;
            }
            546 => {
                assert!(self.work.history && self.allowed(BACK));
                self.command(BACK);
                assert!(!self.work.history && !self.work.review && self.work.review_required);
                assert!(!self.allowed(COMMIT));
                assert!(
                    self.status
                        .stringValue()
                        .to_string()
                        .contains("signing changed")
                );
                assert!(self.work.compose.message.starts_with(draft));
                self.command(REVIEW);
            }
            547 => {
                assert!(self.work.review && self.allowed(COMMIT));
                signal("lose-index");
            }
            548 => {
                if state.operation != arbor_domain::Operation::MissingIndex {
                    return;
                }
                assert!(!self.work.review && self.work.review_required && self.files.is_none());
                assert!(self.work.compose.message.starts_with(draft));
                for tag in [
                    COMMIT,
                    FILE,
                    REVIEW,
                    STAGE_VISIBLE,
                    AMEND,
                    SWITCH,
                    FETCH,
                    PUSH,
                    DISCARD,
                    EDIT_FILE,
                    SAVE_STASH,
                ] {
                    assert!(!self.allowed(tag), "unsafe command {tag}");
                }
                for tag in [HISTORY, REFRESH, SHOW_FOLDER, REVIEW_SETUP, OPERATION_INFO] {
                    assert!(self.allowed(tag), "missing command {tag}");
                }
                self.command(COMMIT);
                assert!(!self.session.pending(Slot::Write));
                self.capture("index-missing");
                self.command(HISTORY);
            }
            549 => {
                if self.session.pending(Slot::History)
                    || self.session.pending(Slot::CommitInfo)
                    || self.work.history_data.is_empty()
                {
                    return;
                }
                assert!(self.work.history && !self.allowed(COMMIT) && !self.allowed(REVIEW));
                self.command(CHANGES);
                assert!(!self.work.history && self.files.is_none());
                signal("restore-index");
            }
            550 => {
                if state.operation != arbor_domain::Operation::Idle {
                    return;
                }
                assert!(!self.work.review && self.work.review_required && !self.allowed(COMMIT));
                assert!(self.work.compose.message.starts_with(draft));
                self.command(REVIEW);
            }
            551 => {
                assert!(self.work.review && self.allowed(COMMIT));
                eprintln!(
                    "Verified missing index, protected Changes, readable History, draft retention and mandatory review after restoration."
                );
                signal("intent");
            }
            552 => {
                let Some(i) = self.work.rows.iter().position(|v| {
                    v.as_ref().is_some_and(|change| {
                        change.path.bytes() == b"fixtures/empty.txt"
                            && change.side == Side::Unstaged
                    })
                }) else {
                    return;
                };
                assert!(!self.work.review && self.work.review_required);
                self.files.as_ref().unwrap().select(i);
                self.selection_changed();
            }
            553 => {
                self.selection_changed();
                assert!(
                    self.work
                        .file_info
                        .as_ref()
                        .unwrap()
                        .stringValue()
                        .to_string()
                        .contains("Intent to add")
                );
                assert!(self.allowed(FILE) && !self.allowed(COMMIT));
                self.window.displayIfNeeded();
                self.capture("intent-to-add");
                self.command(REVIEW);
            }
            554 => {
                assert!(self.work.review && self.allowed(COMMIT));
                assert!(
                    !self
                        .work
                        .patch
                        .as_ref()
                        .unwrap()
                        .text()
                        .contains("fixtures/empty.txt")
                );
                signal("include-empty");
            }
            555 => {
                if !state
                    .status
                    .changes
                    .iter()
                    .any(|c| c.path.bytes() == b"fixtures/empty.txt" && c.side == Side::Staged)
                {
                    return;
                }
                assert!(!self.work.review && self.work.review_required && !self.allowed(COMMIT));
                assert!(self.work.compose.message.starts_with(draft));
                self.command(COMMIT);
                assert!(!self.session.pending(Slot::Write));
                let i = self
                    .work
                    .rows
                    .iter()
                    .position(|item| {
                        item.as_ref().is_some_and(|c| {
                            c.path.bytes() == b"fixtures/empty.txt" && c.side == Side::Staged
                        })
                    })
                    .unwrap();
                self.files.as_ref().unwrap().select(i);
                self.selection_changed();
            }
            556 => {
                self.selection_changed();
                assert!(self.allowed(FILE) && !self.allowed(COMMIT));
                assert!(self.work.current.as_ref().is_some_and(|c| c.path.bytes()
                    == b"fixtures/empty.txt"
                    && c.side == Side::Staged));
                self.window.displayIfNeeded();
                self.capture("intent-staged");
                self.command(REVIEW);
            }
            557 => {
                assert!(self.work.review && self.allowed(COMMIT));
                assert!(
                    self.work
                        .patch
                        .as_ref()
                        .unwrap()
                        .text()
                        .contains("fixtures/empty.txt")
                );
                self.command(HISTORY);
                signal("exclude-empty");
            }
            558 => {
                if !state
                    .status
                    .changes
                    .iter()
                    .any(|c| c.path.bytes() == b"fixtures/empty.txt" && c.side == Side::Unstaged)
                {
                    return;
                }
                assert!(self.work.history && self.allowed(BACK));
                self.command(BACK);
                assert!(!self.work.review && self.work.review_required && !self.allowed(COMMIT));
                assert!(self.work.compose.message.starts_with(draft));
                self.command(REVIEW);
            }
            559 => {
                assert!(self.work.review && self.allowed(COMMIT));
                assert!(
                    !self
                        .work
                        .patch
                        .as_ref()
                        .unwrap()
                        .text()
                        .contains("fixtures/empty.txt")
                );
                eprintln!(
                    "Verified review expiration after staging an empty file and after restoring intent-to-add in History."
                );
                signal("verify");
                eprintln!(
                    "Verified native index lock, activation refresh and signing changes during Review and Back. A new review restored eligibility."
                );
            }
            560 => {
                if state.identity.as_ref().unwrap().signing_enabled() {
                    return;
                }
                assert!(!self.work.review && self.work.review_required);
                self.command(REVIEW);
            }
            561 => {
                assert!(self.work.review && self.allowed(COMMIT));
                self.command(COMMIT);
                self.command(COMMIT);
                assert!(self.session.pending(Slot::Write));
            }
            562 => panic!("Expected an uncertain receipt after the post-commit hook"),
            563 => {
                assert_eq!(state.operation, arbor_domain::Operation::MissingIndex);
                assert!(self.work.compose.message.starts_with(draft));
                assert!(!self.allowed(COMMIT) && self.files.is_none());
                signal("check-after-commit");
                eprintln!(
                    "Verified draft retained after post-commit index loss and uncertain receipt."
                );
                self.stop_probe();
                return;
            }
            _ => unreachable!(),
        }
        self.ticks += 1;
        self.probe_start = std::time::Instant::now();
    }
}

/// A partial result has no command snapshot. Only allow navigation back to
/// Library. A selected row is a preference for the eventual full rendering.
pub(super) struct Loading {
    preview: Arc<arbor_app::TrackedPreview>,
    spinner: Retained<NSProgressIndicator>,
}

impl Drop for Loading {
    fn drop(&mut self) {
        // SAFETY: stop our own main-thread animation with a nil sender.
        unsafe { self.spinner.stopAnimation(None) }
    }
}
impl Window {
    pub fn update_preview(&mut self) {
        if self.panel.is_some() || self.resolver.is_some() || self.stale_banner.is_some() {
            return;
        }
        let tracked = self.session.tracked_preview();
        let preliminary = tracked.is_none();
        if preliminary
            && (self.loading.is_some()
                || self.snapshot.is_some()
                || !self.session.pending(Slot::Status)
                || self
                    .opening_at
                    .is_none_or(|t| t.elapsed().as_millis() < 150))
        {
            return;
        }
        let preview = tracked.unwrap_or_else(|| {
            Arc::new(arbor_app::TrackedPreview {
                head: "Opening repository…".into(),
                paths: 0,
                changes: vec![],
                omitted: 0,
            })
        });
        if self.snapshot.is_some() {
            self.status.setStringValue(ns_string!(
                "Refreshing tracked changes and counting untracked files…"
            ));
            return;
        }
        let Some(repo) = self.checkout.as_ref() else {
            return;
        };
        if self
            .loading
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(&old.preview, &preview))
        {
            return;
        }
        let name = repo
            .root
            .canonical
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        self.window
            .setTitle(&ns(&format!("{name} — {}", preview.head)));
        let view = self.canvas();
        let size = view.bounds().size;
        let (w, h) = (size.width, size.height);
        fill(&view, &NSColor::windowBackgroundColor());
        let back = button(&view, " Cancel", rect(88., h - 48., 98., 32.), TOP, LIBRARY);
        symbol(&back, "chevron.backward");
        back.setAccessibilityLabel(Some(ns_string!(
            "Cancel opening and return to repositories"
        )));
        label(
            &view,
            &format!("{name}    /    {}", preview.head),
            rect(205., h - 46., w - 244., 26.),
            TOP | WIDE,
            17.,
            true,
        );
        let bar = super::view(rect(0., h - 109., w, 48.));
        place(&view, &bar, bar.frame(), TOP | WIDE);
        fill(
            &bar,
            &NSColor::systemTealColor().colorWithAlphaComponent(0.10),
        );
        let spinner = NSProgressIndicator::new(mt());
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setIndeterminate(true);
        spinner.setAccessibilityLabel(Some(ns_string!("Checking repository status")));
        place(&bar, &spinner, rect(22., 14., 20., 20.), FIXED);
        // SAFETY: start our own main-thread animation with a nil sender.
        unsafe { spinner.startAnimation(None) }
        let headline = if preliminary {
            "Reading changes    ·    Counts pending…".to_owned()
        } else {
            format!(
                "{} tracked paths changed    ·    Counting untracked files and verifying the index…",
                preview.paths
            )
        };
        label(
            &bar,
            &headline,
            rect(55., 12., w - 74., 23.),
            WIDE,
            14.,
            true,
        );
        let list = List::new(
            &view,
            rect(0., 45., w, h - 154.),
            WIDE | TALL,
            "Tracked changes, read only",
        );
        list.table.setRowHeight(54.);
        preview_rows(&list, &preview.changes);
        if preliminary {
            self.status = label(
                &view,
                "⌘. to cancel and return to repositories",
                rect(22., 11., w - 44., 23.),
                WIDE,
                13.,
                false,
            );
            self.detail = None;
            self.files = None;
            self.loading = Some(Loading { preview, spinner });
            return;
        }
        if preview.changes.is_empty() {
            label(
                &view,
                "No tracked changes. Checking for new files…",
                rect(24., h - 164., w - 48., 28.),
                TOP | WIDE,
                15.,
                false,
            );
        }
        let hint = if preview.omitted == 0 {
            "Preview only".to_owned()
        } else {
            format!("First 200 entries shown    ·    {} more", preview.omitted)
        };
        self.status = label(
            &view,
            &format!("{hint}    ·    Select a path to inspect when the full list is ready."),
            rect(22., 11., w - 44., 23.),
            WIDE,
            13.,
            false,
        );
        self.window.makeFirstResponder(Some(&list.table));
        self.files = Some(list);
        self.detail = None;
        self.loading = Some(Loading { preview, spinner });
    }

    pub fn finish_preview(&mut self) {
        self.opening_at = None;
        self.work.previewed = self.loading.is_some();
        if let Some(loading) = self.loading.take()
            && let Some(list) = &self.files
            && let Some(change) = loading
                .preview
                .changes
                .get(list.table.selectedRow() as usize)
        {
            self.work.current = Some(change.clone());
        }
    }
}

#[cfg(debug_assertions)]
impl Window {
    pub fn slow_open_probe(&mut self) {
        if self.ticks == 2000 {
            return;
        }
        assert!(
            self.probe_start.elapsed().as_secs() < 18,
            "Slow open timed out"
        );
        if self.snapshot.is_some() {
            assert!(self.ticks > 1080 && self.loading.is_none());
            assert!(
                self.navigation.is_none(),
                "Navigation should time out before the slow status completes"
            );
            assert!(
                self.snapshot
                    .as_ref()
                    .is_some_and(|s| s.status.paths() == 4)
            );
            eprintln!(
                "Canceled an opening scan, reopened and handled {} native timer ticks before status arrived.",
                self.ticks - 1000
            );
            self.ticks = 2000;
            self.stop_probe();
            return;
        }
        if self.stale_banner.is_some() {
            if self.ticks >= 1002 {
                if self.ticks == 1008 {
                    self.window.setContentSize(NSSize::new(900., 600.));
                    self.window.displayIfNeeded();
                    assert_eq!(self.window.contentView().unwrap().bounds().size.width, 900.);
                }
                self.ticks += 1;
                return;
            }
            assert_eq!(self.ticks, 1001);
            let table = &self.files.as_ref().expect("partial records").table;
            assert_eq!(table.numberOfRows(), 2);
            assert!(!table.isEnabled() && self.loading.is_none());
            assert!(!self.allowed(FILE) && !self.allowed(COMMIT) && self.allowed(REFRESH));
            self.command(FILE);
            assert!(!self.session.pending(Slot::Write));
            self.capture("incomplete");
            eprintln!(
                "Partial status showed only two complete records, disabled writes and offered retry."
            );
            self.ticks = 1002;
            assert!(self.navigation.is_none());
            self.command(REFRESH);
            assert!(self.navigation.is_some());
            return;
        }
        if self.loading.is_none() {
            return;
        }
        assert!(self.allowed(CANCEL) && !self.allowed(COMMIT) && !self.allowed(STAGE_VISIBLE));
        let path = self.checkout.as_ref().unwrap().root.canonical.clone();
        if !path.parent().unwrap().join("started").exists() {
            return;
        }
        if self.ticks == 0 {
            self.capture("opening");
            assert!(self.navigation.is_some());
            self.command(CANCEL);
            assert!(self.navigation.is_none());
            assert!(self.checkout.is_none() && !self.session.pending(Slot::Status));
            std::fs::write(path.parent().unwrap().join("truncate"), []).unwrap();
            self.session.request(Query::Inspect(path));
            self.ticks = 1000;
            self.ticks += 1;
        }
    }
}
