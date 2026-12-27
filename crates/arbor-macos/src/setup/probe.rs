use super::*;
use arbor_app::Slot;

impl Window {
    pub(crate) fn check_open_panel(
        &self,
        panel: &NSAlert,
        name: &str,
        index: usize,
        expected: &str,
    ) {
        let buttons = panel.buttons();
        assert_eq!(buttons.objectAtIndex(0).title().to_string(), "Cancel");
        let cancel = buttons.objectAtIndex(0);
        assert_eq!(cancel.keyEquivalent().to_string(), "\r");
        assert!(
            panel
                .window()
                .defaultButtonCell()
                .is_some_and(|cell| cancel.cell().as_deref() == Some(&cell))
        );
        assert!(buttons.iter().skip(1).all(|b| b.keyEquivalent().is_empty()));
        self.capture_alert(name, panel);
        recovery::probe_press(panel, index, if index == 0 { "Cancel" } else { expected });
    }

    pub(super) fn check_trust_panel(
        &self,
        panel: &NSAlert,
        repo: &Checkout,
        known: bool,
        selected: Option<&Path>,
    ) {
        let project = self.setup_probe.as_ref().unwrap();
        let (name, button, title) = match self.ticks {
            2 => {
                assert!(!known && selected.is_none() && repo.root.canonical == *project);
                ("open-trust", 0, "Cancel")
            }
            3 | 4 => {
                assert!(!known && repo.root.canonical == *project);
                assert_eq!(selected, Some(project.join("src").as_path()));
                if self.ticks == 3 {
                    ("open-nested", 1, "Trust Once")
                } else {
                    ("open-nested", 2, "Trust This Checkout")
                }
            }
            5 | 6 => {
                assert!(known && selected.is_some() && repo.root.canonical == *project);
                assert_eq!(panel.buttons().count(), 2);
                (
                    "open-resolved",
                    usize::from(self.ticks == 6),
                    "Open Repository",
                )
            }
            7 => {
                assert!(!known && selected.is_none() && repo.common != repo.git_dir);
                assert!(repo.root.canonical.ends_with("atlas-review"));
                ("open-linked", 1, "Trust Once")
            }
            9 => {
                assert!(repo.bare && !known && selected.is_none());
                ("open-bare-trust", 1, "Trust Once")
            }
            _ => panic!("Unexpected trust prompt at {}", self.ticks),
        };
        self.check_open_panel(panel, name, button, title);
    }

    pub(crate) fn open_probe(&mut self) {
        assert!(
            self.probe_start.elapsed().as_secs() < 30,
            "Open fixture stalled at {}",
            self.ticks
        );
        if self.ticks == 17
            && self
                .setup_probe
                .as_ref()
                .unwrap()
                .parent()
                .unwrap()
                .join("checkout-paused")
                .is_file()
        {
            let (title, bar) = self.setup_progress.as_ref().unwrap();
            if title.stringValue().to_string() != "Checking out files" {
                return;
            }
            assert!(bar.isIndeterminate() && !bar.isHidden());
            assert!(self.allowed(CANCEL) && !self.setup_stop.as_ref().unwrap().isHidden());
            assert!(
                self.session
                    .progress(Slot::Setup)
                    .unwrap()
                    .percent
                    .is_none()
            );
            self.capture("setup-checkout");
            self.ticks = 18;
            self.command(CANCEL);
            return;
        }
        if self.ticks == 15
            && let Some(progress) = self.session.progress(Slot::Setup)
        {
            let (title, bar) = self.setup_progress.as_ref().unwrap();
            if bar.isHidden() {
                return;
            }
            assert_eq!(bar.doubleValue(), 48.);
            assert_eq!(progress.amount.unwrap().to_string(), "7.42 MiB");
            assert!(title.stringValue().to_string().contains("7.42 MiB"));
            let stop = self.setup_stop.as_ref().unwrap();
            assert_eq!(stop.tag(), CANCEL);
            assert!(!stop.isHidden() && self.allowed(CANCEL));
            self.capture("setup-progress");
            assert!(!self.can_close(false));
            self.ticks = 16;
            self.command(CANCEL);
            return;
        }
        if self.snapshot.is_some() {
            self.selection_changed();
        }
        if [
            Slot::History,
            Slot::CommitInfo,
            Slot::Library,
            Slot::Setup,
            Slot::SetupNotices,
            Slot::Status,
            Slot::Local,
            Slot::Draft,
            Slot::Detail,
            Slot::Inventory,
        ]
        .iter()
        .any(|s| self.session.pending(*s))
        {
            return;
        }
        let project = self.setup_probe.clone().unwrap();
        let home = project.parent().unwrap();
        let next = match self.ticks {
            0 | 1 => {
                assert!(self.checkout.is_none() && self.bookmarks.is_empty());
                assert!(!project.join(".git").exists());
                assert_eq!(
                    self.status.stringValue().to_string(),
                    if self.ticks == 0 {
                        "Folder left unchanged"
                    } else {
                        "Setup canceled"
                    }
                );
                project.clone()
            }
            2 => {
                assert!(project.join(".git").is_dir());
                assert!(self.checkout.is_none() && self.bookmarks.is_empty());
                assert_eq!(self.status.stringValue().to_string(), "Open canceled");
                project.join("src")
            }
            3 | 4 | 6 => {
                let s = self.snapshot.as_ref().unwrap();
                assert_eq!(s.repo.root.canonical, project);
                assert!(
                    s.identity.is_none(),
                    "A new project must not expose a guessed identity"
                );
                assert!(!self.allowed(COMMIT));
                assert!(
                    matches!(&s.status.head,Some(arbor_domain::Head::Unborn(name)) if name==b"feature/start"),
                    "Unexpected HEAD {:?} at step {}",
                    s.status.head,
                    self.ticks
                );
                assert_eq!(s.status.changes.len(), 1);
                assert_eq!(s.status.changes[0].code, b'?');
                assert_eq!(self.persisted, self.ticks != 3);
                assert!(
                    self.bookmarks
                        .iter()
                        .any(|b| b.path == project && b.trusted == self.persisted)
                );
                if self.ticks == 3 {
                    assert_eq!(
                        self.work.current.as_ref().unwrap().path.bytes(),
                        b"src/notes.txt"
                    );
                    assert!(
                        self.work
                            .patch
                            .as_ref()
                            .unwrap()
                            .text()
                            .contains("Keep my notes")
                    );
                    self.capture("open-unborn");
                }
                self.library();
                if self.ticks == 6 {
                    home.join("atlas-review")
                } else {
                    project.join("src")
                }
            }
            5 => {
                assert!(
                    self.checkout.is_none()
                        && self
                            .bookmarks
                            .iter()
                            .any(|b| b.path == project && b.trusted)
                );
                assert_eq!(self.status.stringValue().to_string(), "Open canceled");
                home.join("Notes shortcut")
            }
            7 => {
                assert!(
                    self.snapshot
                        .as_ref()
                        .unwrap()
                        .repo
                        .root
                        .canonical
                        .ends_with("atlas-review")
                        && !self.persisted
                );
                self.library();
                let empty = home.join("Empty Folder");
                self.restoring = Some(empty.clone());
                empty
            }
            8 => {
                assert!(self.restoring.is_none() && self.checkout.is_none());
                assert_eq!(
                    self.status.stringValue().to_string(),
                    "A saved location is no longer a repository."
                );
                assert!(!home.join("Empty Folder/.git").exists());
                home.join("Archive.git")
            }
            9 => {
                assert!(self.snapshot.as_ref().unwrap().repo.bare);
                assert!(self.work.history && !self.work.history_data.is_empty());
                for tag in [
                    CHANGES, TREES, PUSH, COMMIT, FILE, BRANCH, SAVE_STASH, FETCH, REVIEW, PICK,
                    REVERT,
                ] {
                    assert!(!self.allowed(tag), "Bare command {tag} enabled");
                }
                assert!(self.allowed(HISTORY) && self.allowed(ALL));
                assert!(self.status.stringValue().to_string().contains("Read-only"));
                self.capture("open-bare");
                eprintln!(
                    "Checked read-only bare history. Canceled both setup steps, declined trust after creation, verified Trust Once then saved trust, nested and linked paths, alias confirmation and restoration without initialization."
                );
                self.ticks = 10;
                self.library();
                return;
            }
            10..=13 => {
                let reminder = self.setup_reminder.as_ref().unwrap();
                assert!(!reminder.isHidden());
                let count = match self.ticks {
                    10 | 11 => 3,
                    12 => 2,
                    _ => 1,
                };
                assert_eq!(
                    reminder.title().to_string(),
                    format!("Review Setup ({count})…")
                );
                assert!(self.allowed(REVIEW_SETUP));
                if self.ticks == 10 {
                    self.capture("setup-library");
                }
                self.ticks += 1;
                self.command(REVIEW_SETUP);
                return;
            }
            14 => {
                self.ticks = 15;
                let destination = home.join("Retry later");
                self.setup = Some((std::time::Instant::now(), CHECK, destination.clone()));
                self.session.request(Query::ReviewSetup {
                    destination,
                    source: Some("https://host.invalid/team/project.git".into()),
                    existing: false,
                });
                return;
            }
            15 => panic!("Expected a pending clone"),
            16 => {
                assert!(self.setup_stop.as_ref().unwrap().isHidden());
                assert!(self.setup_progress.as_ref().unwrap().1.isHidden());
                assert_eq!(self.status.stringValue().to_string(), "Check destination");
                assert_eq!(
                    std::fs::read(home.join("Retry later/notes")).unwrap(),
                    b"retained\n"
                );
                self.ticks = 17;
                let destination = home.join("Unfinished checkout");
                self.setup = Some((std::time::Instant::now(), CHECK, destination.clone()));
                self.session.request(Query::ReviewSetup {
                    destination,
                    source: Some("https://host.invalid/team/checkout.git".into()),
                    existing: false,
                });
                return;
            }
            17 => panic!("Expected checkout to pause"),
            18 => {
                let (_, bar) = self.setup_progress.as_ref().unwrap();
                assert!(bar.isHidden() && !bar.isIndeterminate());
                assert!(self.setup_stop.as_ref().unwrap().isHidden());
                assert_eq!(self.status.stringValue().to_string(), "Check destination");
                self.ticks = 19;
                self.stop_probe();
                return;
            }
            19 => return,
            _ => panic!("Unexpected step"),
        };
        self.ticks += 1;
        self.session.request(Query::Inspect(next));
    }
}

fn modal_action(f: impl Fn() + 'static) {
    use objc2_foundation::{NSArray, NSRunLoop};
    // SAFETY: the main run loop calls this owned test closure during
    // the AppKit modal session, on the same thread as the captured views.
    unsafe {
        NSRunLoop::mainRunLoop().performInModes_block(
            &NSArray::from_slice(&[NSModalPanelRunLoopMode]),
            &block2::RcBlock::new(f),
        )
    };
}

fn type_name(field: &NSTextField, name: &str) {
    let w = field.window().unwrap();
    assert!(w.makeFirstResponder(Some(field)));
    let active = field.currentEditor().unwrap();
    let input = active.downcast_ref::<NSTextView>().unwrap();
    // SAFETY: AppKit text input accepts an NSString. Replace exactly the
    // existing UTF-16 range, including non-BMP characters.
    unsafe {
        NSTextInputClient::insertText_replacementRange(
            input,
            &ns(name),
            NSRange::new(0, input.string().length()),
        )
    };
    assert_eq!(input.string().to_string(), name);
}

fn mark(view: &NSTextView) {
    // SAFETY: replace the current text with two UTF-16 code units.
    unsafe {
        NSTextInputClient::setMarkedText_selectedRange_replacementRange(
            view,
            ns_string!("試験"),
            NSRange::new(2, 0),
            NSRange::new(0, view.string().length()),
        )
    }
    assert!(NSTextInputClient::hasMarkedText(view));
}

fn click(button: &NSButton) {
    assert!(button.isEnabled());
    // SAFETY: this test alert owns the live button and its action.
    unsafe { button.performClick(None) };
}

pub(super) fn type_initial_branch(field: Retained<NSTextField>) {
    modal_action(move || type_name(&field, "feature/start"));
}

pub(super) fn clone_review() -> SetupReview {
    SetupReview {
        source: Some("ssh://git@example.invalid:2222/engineering/atlas.git".into()),
        destination: "/Projects/atlas".into(),
        parent: arbor_domain::FileIdentity {
            canonical: "/Projects".into(),
            device: 1,
            inode: 1,
        },
        existing: None,
        nonempty: false,
        initial_branch: None,
    }
}

pub(super) fn exercise_approval(review: &SetupReview) {
    let clone = clone_review();
    for case in [
        "focused",
        "resigned",
        "marked",
        "corrected",
        "clone-default",
        "clone-branch",
        "clone-marked",
    ] {
        let cloning = case.starts_with("clone");
        let panel = NSAlert::new(mt());
        let form = preview(if cloning { &clone } else { review }).unwrap();
        let area = form.area.clone();
        let field = &form.field;
        panel.setAccessoryView(Some(&form.area));
        panel.window().setInitialFirstResponder(Some(field));
        panel.addButtonWithTitle(ns_string!("Cancel"));
        let create = panel.addButtonWithTitle(&ns(if cloning { "Clone" } else { "Create" }));
        cancel_default(&panel);
        let input = field.clone();
        let w = panel.window();
        let hint = form.hint.clone();
        let expected = match case {
            "marked" | "clone-marked" => "試験",
            "clone-default" => "",
            "clone-branch" => "release/試験-🚀",
            "corrected" => "feat/test--branch",
            _ => "feature/start",
        };
        if cloning {
            assert!(field.stringValue().is_empty());
            assert_eq!(
                field.placeholderString().unwrap().to_string(),
                "Remote default"
            );
        }
        modal_action(move || {
            if case == "corrected" {
                for invalid in [
                    "",
                    "a..b",
                    "feature/retry cap",
                    " feature",
                    "test.lock",
                    "HEAD",
                ] {
                    type_name(&input, invalid);
                    assert!(!create.isEnabled(), "Invalid branch accepted");
                    let issue = arbor_domain::branch::validate(invalid).unwrap_err();
                    assert_eq!(hint.stringValue().to_string(), issue);
                    assert_eq!(input.accessibilityHelp().unwrap().to_string(), issue);
                    if invalid == "feature/retry cap" {
                        Window::capture_content("branch-invalid", &area);
                    }
                }
            }
            if matches!(case, "marked" | "clone-marked") {
                type_name(&input, "feature/start");
                let active = input.currentEditor().unwrap();
                let editor = active.downcast_ref::<NSTextView>().unwrap();
                mark(editor);
                click(&create);
                assert!(NSTextInputClient::hasMarkedText(editor));
                assert_eq!(
                    NSApplication::sharedApplication(mt())
                        .modalWindow()
                        .as_ref(),
                    Some(&w)
                );
                assert!(hint.stringValue().to_string().contains("Finish composing"));
                NSTextInputClient::unmarkText(editor);
            } else if case != "clone-default" {
                type_name(&input, expected);
                if case == "clone-branch" {
                    Window::capture_content("clone-branch", &area);
                }
                if case == "resigned" {
                    assert!(w.makeFirstResponder(None));
                }
            }
            click(&create);
        });
        let name = modal_input::branch(&panel, field, &form.hint, cloning);
        assert_eq!(name.as_deref(), Some(expected), "{case}");
    }
    let (panel, field) = prompt_panel("Clone", "Address", "URL", "Next");
    let button = panel.buttons().objectAtIndex(1);
    let input = field.clone();
    modal_action(move || {
        type_name(&input, "pending");
        let active = input.currentEditor().unwrap();
        let view = active.downcast_ref::<NSTextView>().unwrap();
        mark(view);
        click(&button);
        assert!(NSTextInputClient::hasMarkedText(view));
        NSTextInputClient::unmarkText(view);
        type_name(&input, "https://example.invalid/a--b");
        click(&button);
    });
    assert_eq!(
        modal_input::field(&panel, &field).as_deref(),
        Some("https://example.invalid/a--b")
    );
    let panel = NSAlert::new(mt());
    let area = view(rect(0., 0., 430., 130.));
    let body = editor(&area, area.bounds(), WIDE | TALL, true, "Tag annotation");
    panel.setAccessoryView(Some(&area));
    panel.addButtonWithTitle(ns_string!("Cancel"));
    let button = panel.addButtonWithTitle(ns_string!("Apply"));
    let input = body.clone();
    modal_action(move || {
        assert!(input.window().unwrap().makeFirstResponder(Some(&input)));
        mark(&input);
        click(&button);
        assert!(NSTextInputClient::hasMarkedText(&*input));
        NSTextInputClient::unmarkText(&*input);
        input.setString(ns_string!("Release\n\nComplete 🏁"));
        click(&button);
    });
    assert_eq!(
        modal_input::text(&panel, &body).as_deref(),
        Some("Release\n\nComplete 🏁")
    );
    eprintln!(
        "Passed branch focus changes, marked input, invalid names, correction, clone defaults and literal URL entry."
    );
}
