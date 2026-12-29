//! Checks what survives when the views are rebuilt. The window is never
//! shown, so this needs no keyboard focus and can run beside other work.
use super::*;
use arbor_app::{GitRead, Slot, operations::GitWrite};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};
use std::time::{Duration, Instant};

struct Headless {
    w: Window,
    _service: Service,
}
impl Headless {
    fn new(git: impl GitRead + GitWrite, store: impl Store, repo: Arc<Checkout>) -> Self {
        NSApplication::sharedApplication(mt())
            .setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        // The palette lists what the menus hold.
        menus(&NSApplication::sharedApplication(mt()));
        let service = Service::new(git, store).unwrap();
        let mut w = Window::new(service.session(1), true);
        w.checkout = Some(repo);
        // Past every step of the visible probes.
        w.ticks = 5000;
        let mut this = Self {
            w,
            _service: service,
        };
        this.refresh();
        this
    }
    fn spin() {
        // SAFETY: runs the current run loop on the main thread only.
        unsafe {
            NSRunLoop::currentRunLoop().runMode_beforeDate(
                NSDefaultRunLoopMode,
                &NSDate::dateWithTimeIntervalSinceNow(0.005),
            );
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    /// Handle answers until the condition holds.
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Window) -> bool) {
        let start = Instant::now();
        while !done(&mut self.w) {
            assert!(start.elapsed().as_secs() < 20, "Stalled: {what}");
            if let Some((slot, answer)) = self.w.session.poll() {
                match answer {
                    Ok(answer) => self.w.handle(answer),
                    // The one failure these checks cause on purpose.
                    Err(e) => assert!(slot == Slot::Detail, "{slot:?} {e:#}"),
                }
            }
            Self::spin();
        }
    }
    fn settle(&mut self) {
        for _ in 0..3 {
            self.until("idle", |w| {
                ![
                    Slot::Status,
                    Slot::Detail,
                    Slot::History,
                    Slot::CommitInfo,
                    Slot::Inventory,
                    Slot::Draft,
                ]
                .into_iter()
                .any(|slot| w.session.pending(slot))
            });
            if self.w.panel.is_some() {
                self.w.panel_tick();
            } else {
                self.w.selection_changed();
            }
        }
    }
    fn refresh(&mut self) {
        self.w.refresh();
        self.settle();
    }
    fn select(&mut self, path: &str) {
        let row = self.w.work.rows.iter().position(|row| {
            row.as_ref()
                .is_some_and(|c| c.path.display() == path && c.side == Side::Unstaged)
        });
        self.w.files.as_ref().unwrap().select(row.unwrap());
        self.settle();
    }
}
use arbor_domain::Side;

pub fn run(
    git: impl GitRead + GitWrite,
    store: impl Store,
    repo: Arc<Checkout>,
    touch: impl Fn(&str, bool),
) {
    let mut h = Headless::new(git, store, repo);

    // Lines, focus, sidebar and a long line survive an unrelated edit.
    h.select("long.txt");
    let diff = h.w.detail.clone().unwrap();
    let rows = h.w.work.document.changed.clone();
    h.w.window.makeFirstResponder(Some(&diff));
    let lines = NSRange::new(rows[90].start, rows[95].end - rows[90].start);
    diff.setSelectedRange(lines);
    diff.scrollRangeToVisible(lines);
    let top = diff.visibleRect().origin.y;
    let refs = h.w.work.refs.as_ref().unwrap().table.clone();
    refs.scrollPoint(NSPoint::new(0., 900.));
    let sidebar = refs.visibleRect().origin.y;
    assert!(top > 500. && sidebar > 500.);
    touch("another", true);
    h.refresh();
    let diff = h.w.detail.clone().unwrap();
    assert_eq!(NSTextInputClient::selectedRange(&*diff), lines);
    assert!((diff.visibleRect().origin.y - top).abs() < 1.);
    assert!(matches!(h.w.active_pane(), Some(focus::Pane::Before)));
    let refs = h.w.work.refs.as_ref().unwrap().table.clone();
    assert!((refs.visibleRect().origin.y - sidebar).abs() < 1.);

    // The Find bar stays open and keeps the keyboard.
    h.w.command(DIFF_FIND);
    let bar = |h: &Headless| {
        let scroll = h.w.detail.as_ref().unwrap().enclosingScrollView();
        scroll.unwrap().isFindBarVisible()
    };
    assert!(bar(&h) && h.w.active_pane().is_none());
    touch("again", true);
    h.refresh();
    assert!(bar(&h) && h.w.active_pane().is_none());

    // Several files stay selected. A view command keeps the keyboard.
    let list = h.w.files.as_ref().unwrap().table.clone();
    let several = h.w.work.rows.iter().enumerate();
    let several: Vec<_> = several
        .filter(|(_, row)| row.as_ref().is_some_and(|c| c.side == Side::Unstaged))
        .map(|(i, _)| i)
        .take(3)
        .collect();
    assert_eq!(several.len(), 3);
    h.w.window.makeFirstResponder(Some(&list));
    navigation::select_rows(&list, &several);
    h.settle();
    touch("third", true);
    h.refresh();
    let list = h.w.files.as_ref().unwrap().table.clone();
    assert_eq!(list.numberOfSelectedRows(), 3);
    h.w.command(EXPAND);
    h.settle();
    assert!(matches!(h.w.active_pane(), Some(focus::Pane::Rows)));
    h.w.command(EXPAND);
    h.settle();

    // A diff that failed to load says so and is tried again.
    touch("locked", false);
    h.select("another");
    assert!(h.w.work.patch.is_none());
    touch("locked", true);
    h.refresh();
    assert!(h.w.work.patch.is_some());

    // A commit beyond the first page stays selected, and is not read again.
    h.w.command(HISTORY);
    h.settle();
    h.w.workspace_command(MORE);
    h.settle();
    let count = h.w.work.history_data.len();
    assert!(count > 250, "{count}");
    h.w.files.as_ref().unwrap().select(count - 5);
    h.settle();
    let chosen = h.w.history_target().unwrap().id.clone();
    touch("fourth", true);
    h.w.refresh();
    h.until("status", |w| !w.session.pending(Slot::Status));
    assert_eq!(h.w.work.history_data.len(), count);
    h.settle();
    assert_eq!(h.w.history_target().unwrap().id, chosen);
    h.w.command(SIDEBAR);
    h.settle();
    assert_eq!(h.w.history_target().unwrap().id, chosen);
    h.w.command(SIDEBAR);
    h.w.command(CHANGES);
    h.settle();

    // An open panel keeps its content, and an edited plan its text.
    h.w.inventory(STASHES);
    h.settle();
    let detail = |h: &Headless| h.w.panel.as_ref().unwrap().detail.string().to_string();
    assert!(detail(&h).contains("stashed"), "{}", detail(&h));
    touch("fifth", true);
    h.refresh();
    assert!(h.w.panel.as_ref().unwrap().stale);
    assert!(detail(&h).contains("stashed"), "{}", detail(&h));
    h.w.end_panel();
    h.refresh();

    // Choosing the scope on screen goes to its newest commit, and a branch
    // scope shows that branch in the sidebar.
    let state = |h: &Headless| h.w.snapshot.clone().unwrap();
    h.w.open_scope(Scope::Current, state(&h));
    h.settle();
    h.w.files.as_ref().unwrap().select(60);
    h.settle();
    h.w.open_scope(Scope::Current, state(&h));
    h.settle();
    assert_eq!(h.w.files.as_ref().unwrap().table.selectedRow(), 0);
    h.w.open_scope(Scope::Named(b"refs/heads/topic-75".to_vec()), state(&h));
    h.settle();
    h.w.command(CHANGES);
    h.settle();
    h.w.work
        .refs
        .as_ref()
        .unwrap()
        .table
        .scrollPoint(NSPoint::new(0., 0.));
    h.w.command(BACK);
    h.settle();
    let refs = h.w.work.refs.as_ref().unwrap().table.clone();
    let row = refs.rectOfRow(refs.selectedRow());
    let clip = refs.visibleRect();
    assert!(row.origin.y >= clip.origin.y);
    assert!(row.origin.y + row.size.height <= clip.origin.y + clip.size.height);

    // A clicked branch stays under the pointer, whatever is chosen next.
    let sidebar = |h: &Headless| h.w.work.refs.as_ref().unwrap().table.clone();
    let refs = sidebar(&h);
    refs.scrollPoint(NSPoint::new(0., 900.));
    let top = refs.visibleRect().origin.y;
    let row = refs.rowAtPoint(NSPoint::new(20., top + 60.));
    refs.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row as usize), false);
    h.settle();
    assert!(matches!(h.w.work.scope, Scope::Named(_)));
    assert_eq!(sidebar(&h).selectedRow(), row);
    for command in [None, Some(CHANGES), Some(HISTORY), Some(ALL), Some(BACK)] {
        if let Some(command) = command {
            h.w.command(command);
            h.settle();
        }
        let now = sidebar(&h).visibleRect().origin.y;
        assert!((now - top).abs() < 1., "{command:?}: {top} became {now}");
    }

    // The keyboard stays there, so that arrow keys reach the next branch.
    let refs = sidebar(&h);
    h.w.window.makeFirstResponder(Some(&refs));
    h.w.open_scope(Scope::Current, state(&h));
    h.settle();
    assert!(matches!(h.w.active_pane(), Some(focus::Pane::Refs)));

    // A refresh that ends leaves a half-typed command and its choice alone.
    h.w.command(CHANGES);
    h.settle();
    let summary = h.w.work.compose.subject.clone().unwrap();
    h.w.window.makeFirstResponder(Some(&summary));
    touch("ninth", true);
    h.w.refresh();
    h.w.command(PALETTE);
    let typed = |h: &Headless| h.w.palette.as_ref().unwrap().typed(&h.w);
    let field = h.w.window.firstResponder().unwrap();
    let field = field.downcast::<NSTextView>().unwrap();
    // SAFETY: the shared field editor on the main thread.
    unsafe { field.insertText_replacementRange(ns_string!("re"), NSRange::new(0, 0)) };
    h.w.palette_tick();
    h.w.palette_action(DOWN);
    let before = typed(&h);
    assert!(h.w.session.pending(Slot::Status));
    h.until("status", |w| !w.session.pending(Slot::Status));
    assert!(typed(&h) == before && h.w.active_pane().is_none());
    h.w.command(PALETTE);
    assert!(matches!(h.w.active_pane(), Some(focus::Pane::Summary(..))));

    // Back leaves a commit that is gone, or is still being located.
    let subject = |h: &Headless| h.w.history_target().map(|c| c.subject.clone());
    for step in ["drop side", "commit"] {
        h.w.command(ALL);
        h.settle();
        h.w.files.as_ref().unwrap().select(20);
        h.settle();
        let origin = subject(&h);
        assert!(origin.is_some());
        h.w.command(HISTORY);
        h.settle();
        while !h.w.work.finished {
            h.w.command(MORE);
            h.settle();
        }
        let row = match step {
            "commit" => 300,
            _ => {
                let mut commits = h.w.work.history_data.iter();
                commits.position(|c| c.subject == "side only").unwrap()
            }
        };
        h.w.files.as_ref().unwrap().select(row);
        h.settle();
        touch(step, true);
        h.w.refresh();
        h.until("status", |w| !w.session.pending(Slot::Status));
        if step == "commit" {
            assert!(h.w.work.finished || h.w.session.pending(Slot::History));
        } else {
            h.settle();
            assert!(subject(&h).is_none());
        }
        h.w.command(BACK);
        h.settle();
        assert_eq!(subject(&h), origin, "{step}");
    }
    h.w.command(CHANGES);
    h.settle();

    // A search that was left early, or was never valid, is forgotten.
    for search in ["step 7", "since:20"] {
        h.w.command(ALL);
        h.settle();
        let filter = h.w.work.filter.clone().unwrap();
        filter.setStringValue(&ns(search));
        h.w.selection_changed();
        if search == "since:20" {
            std::thread::sleep(Duration::from_millis(320));
            h.settle();
        }
        h.w.command(CHANGES);
        h.settle();
        h.w.command(HISTORY);
        h.settle();
        assert!(h.w.work.history_data.len() >= 200, "{search}");
    }
    h.w.command(CHANGES);
    h.settle();

    // Prose follows its own direction, code never does.
    let body = h.w.work.compose.body.clone().unwrap();
    body.setString(ns_string!("שלום (Arbor)"));
    let x = |view: &NSTextView, i: usize| {
        // SAFETY: a TextKit 1 view on the main thread, and an index inside it.
        let layout = unsafe { view.layoutManager() }.unwrap();
        layout
            .locationForGlyphAtIndex(layout.glyphIndexForCharacterAtIndex(i))
            .x
    };
    assert!(x(&body, 0) > x(&body, 6));
    body.setString(ns_string!(""));
    let text = "+\tשלום // A\u{202e}\n0123456789012345678901234567890123456789012345\tB\n";
    let panel = resolve::code_confirmation("Stage", "", text, "Stage");
    let scroll = panel.accessoryView().unwrap().subviews().objectAtIndex(0);
    let code = scroll.downcast::<NSScrollView>().unwrap().documentView();
    let code = code.unwrap().downcast::<NSTextView>().unwrap();
    let at = |c: char| text.encode_utf16().position(|v| v == c as u16).unwrap();
    assert!(x(&code, at('+')) < x(&code, at('A')));
    assert!(code.string().to_string().contains("A⇄"));
    assert!(x(&code, at('B')) > x(&code, at('5')) + 100.);

    // Review keeps its file, and a large selection does not block the window.
    touch("many", true);
    h.refresh();
    let list = h.w.files.as_ref().unwrap().table.clone();
    // SAFETY: AppKit accepts nil as the sender of selectAll:.
    unsafe { list.selectAll(None) };
    h.settle();
    let selected = list.numberOfSelectedRows();
    assert!(selected > 3000);
    touch("seventh", true);
    h.w.refresh();
    let mut longest = Duration::ZERO;
    while h.w.session.pending(Slot::Status) {
        if let Some((_, answer)) = h.w.session.poll() {
            let start = Instant::now();
            h.w.handle(answer.unwrap());
            longest = longest.max(start.elapsed());
        }
        Headless::spin();
    }
    let list = h.w.files.as_ref().unwrap().table.clone();
    assert_eq!(list.numberOfSelectedRows(), selected);
    assert!(longest < Duration::from_millis(1500), "{longest:?}");
    touch("stage", true);
    h.refresh();
    h.w.command(REVIEW);
    h.settle();
    h.w.files.as_ref().unwrap().select(900);
    h.settle();
    let place = |h: &Headless| {
        let list = &h.w.files.as_ref().unwrap().table;
        let diff = h.w.detail.as_ref().unwrap().visibleRect().origin.y;
        (list.selectedRow(), diff.round())
    };
    let before = place(&h);
    assert!(before.0 == 900 && before.1 > 1000., "{before:?}");
    touch("eighth", true);
    h.refresh();
    assert!(h.w.work.review);
    assert_eq!(place(&h), before);
    h.w.command(CHANGES);
    h.settle();

    // After a refresh the open palette offers what the same file or commit
    // allows, once its diff or page is there.
    let issue = |h: &Headless, tag: isize| h.w.palette.as_ref().unwrap().issue(tag);
    let settled = |h: &mut Headless| {
        h.until("palette", |w| {
            w.palette_tick();
            ![Slot::Status, Slot::Detail, Slot::History]
                .into_iter()
                .any(|slot| w.session.pending(slot))
        });
        h.w.palette_tick();
    };
    touch("unstage", true);
    h.refresh();
    h.select("long.txt");
    h.w.command(PALETTE);
    assert!(issue(&h, FILE).is_none());
    touch("tenth", true);
    h.w.refresh();
    settled(&mut h);
    assert!(issue(&h, FILE).is_none(), "{:?}", issue(&h, FILE));
    h.w.command(PALETTE);
    h.w.command(ALL);
    h.settle();
    h.w.files.as_ref().unwrap().select(5);
    h.settle();
    h.w.command(PALETTE);
    assert!(issue(&h, BRANCH).is_none());
    touch("commit", true);
    h.w.refresh();
    settled(&mut h);
    assert!(issue(&h, BRANCH).is_none(), "{:?}", issue(&h, BRANCH));
    h.w.command(PALETTE);
    h.w.command(CHANGES);
    h.settle();

    // A branch chosen while Git writes waits. The composer stays, and the last
    // line still names what runs.
    h.select("another");
    h.w.command(FILE);
    assert!(h.w.session.pending(Slot::Write));
    let running = h.w.status.stringValue().to_string();
    let refs = sidebar(&h);
    let other = refs.selectedRow().max(3) + 1;
    refs.selectRowIndexes_byExtendingSelection(
        &NSIndexSet::indexSetWithIndex(other as usize),
        false,
    );
    let filter = h.w.work.filter.clone().unwrap();
    filter.setStringValue(ns_string!("l"));
    h.w.selection_changed();
    assert!(!h.w.work.history && h.w.work.query == "l");
    assert_eq!(h.w.status.stringValue().to_string(), running);
    // The sidebar never marks a branch other than the one on screen.
    assert_eq!(refs.selectedRow(), h.w.work.last_ref);
    filter.setStringValue(ns_string!(""));
    h.until("write", |w| {
        !w.session.pending(Slot::Write) && !w.session.pending(Slot::Status)
    });
    h.w.command(CHANGES);
    h.settle();
    touch("unstage", true);
    h.refresh();

    // Reading goes on while Git writes, and what was typed or chosen stays.
    let chosen = |h: &Headless| {
        let list = &h.w.files.as_ref().unwrap().table;
        let row = h.w.work.rows.get(list.selectedRow() as usize);
        row.and_then(|row| row.as_ref().map(|c| c.path.display()))
    };
    let written = |h: &mut Headless| {
        h.until("write", |w| {
            !w.session.pending(Slot::Write) && !w.session.pending(Slot::Status)
        });
        h.settle();
    };
    for late in [false, true] {
        h.select("another");
        h.w.command(FILE);
        assert!(h.w.session.pending(Slot::Write));
        if late {
            h.until("write", |w| !w.session.pending(Slot::Write));
        }
        let list = h.w.files.as_ref().unwrap();
        let row = h.w.work.rows.iter().position(|row| {
            let row = row.as_ref();
            row.is_some_and(|c| c.path.display() == "long.txt")
        });
        list.select(row.unwrap());
        written(&mut h);
        assert_eq!(chosen(&h).as_deref(), Some("long.txt"), "late: {late}");
        touch("unstage", true);
        h.refresh();
        h.select("another");
        h.w.command(FILE);
        if late {
            h.until("write", |w| !w.session.pending(Slot::Write));
        }
        let filter = h.w.work.filter.clone().unwrap();
        filter.setStringValue(ns_string!("long"));
        written(&mut h);
        let filter = h.w.work.filter.clone().unwrap();
        assert_eq!(filter.stringValue().to_string(), "long", "late: {late}");
        assert_eq!(h.w.work.query, "long");
        filter.setStringValue(ns_string!(""));
        h.settle();
        touch("unstage", true);
        h.refresh();
    }

    // A lookup that finishes during a refresh waits for it.
    h.w.refresh();
    let s = h.w.snapshot.clone().unwrap();
    let remotes = Answer::Remotes(s, arbor_app::operations::Transfer::Fetch, vec![]);
    h.w.handle(remotes);
    assert!(h.w.work.held.is_some());
    touch("sixth", true);
    h.until("status", |w| !w.session.pending(Slot::Status));
    assert!(h.w.work.held.is_none());
    eprintln!(
        "Verified focus, selections, scrolling, Find, History, scopes, searches, Review, a failed diff, a stale panel and a held lookup across rebuilds."
    );
}
