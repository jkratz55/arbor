//! File list headings follow the native clip view. Avoid AppKit's floating
//! group layout, which retained scroll edge effects after replacing a table.
use super::*;

const HEIGHT: f64 = 36.;

struct Heading {
    y: f64,
    area: Retained<NSView>,
    action: Option<Retained<NSButton>>,
}

#[derive(Default)]
pub(super) struct Pins {
    headings: RefCell<Vec<Heading>>,
}

define_class!(
    // SAFETY: Main-thread NSScrollView subclass. Owns only native presentation
    // controls. No retained delegate, window, file list, or repository state.
    #[unsafe(super=NSScrollView)]
    #[thread_kind=MainThreadOnly]
    #[ivars=Pins]
    pub(super) struct SectionScroll;
    unsafe impl NSObjectProtocol for SectionScroll {}
    impl SectionScroll {
        #[unsafe(method(reflectScrolledClipView:))]
        fn scrolled(&self, clip:&NSClipView) {
            // SAFETY: Forward AppKit's original viewport event before drawing.
            unsafe {let _:() = msg_send![super(self),reflectScrolledClipView:clip];}
            self.position(clip);
        }
    }
);

impl SectionScroll {
    pub(super) fn make(frame: NSRect) -> Retained<NSScrollView> {
        let this = Self::alloc(mt()).set_ivars(Pins::default());
        // SAFETY: NSScrollView's designated initializer.
        let this: Retained<Self> = unsafe { msg_send![super(this),initWithFrame:frame] };
        Retained::into_super(this)
    }

    pub(super) fn install(&self, table: &NSTableView, groups: &[(usize, Row)]) {
        let old = self.ivars().headings.take();
        for header in old {
            header.area.removeFromSuperview();
        }
        let clip = self.contentView();
        let width = clip.frame().size.width.max(100.);
        let mut headers = Vec::with_capacity(groups.len());
        for (row, group) in groups {
            let Row::Group { title, action, .. } = group else {
                continue;
            };
            let area = view(rect(0., 0., width, HEIGHT));
            area.setClipsToBounds(true);
            area.setHidden(true);
            fill(&area, &canvas_color());
            let extra = if action.is_some() { 122. } else { 0. };
            let name = label(
                &area,
                title,
                rect(9., 8., (width - extra - 16.).max(10.), 20.),
                WIDE,
                12.,
                true,
            );
            name.setToolTip(Some(&ns(title)));
            name.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            let action = action.as_ref().map(|(tag, text)| {
                let b = button(&area, text, rect(width - 128., 2., 122., 32.), RIGHT, *tag);
                b.setBordered(false);
                b.setFont(Some(&NSFont::systemFontOfSize_weight(12., 0.3)));
                b.setContentTintColor(Some(&action_color()));
                b.setAlignment(NSTextAlignment::Right);
                b.setAccessibilityLabel(Some(&ns(&format!("{text} · {title}"))));
                b
            });
            let line = view(rect(10., 0., width - 20., 1.));
            place(&area, &line, line.frame(), WIDE);
            fill(&line, &NSColor::separatorColor());
            self.addSubview(&area);
            headers.push(Heading {
                area,
                y: table.rectOfRow(*row as isize).origin.y,
                action,
            });
        }
        self.ivars().headings.replace(headers);
        self.position(&clip);
    }
    fn position(&self, clip: &NSClipView) {
        // AppKit can synchronously reflect another scroll during layout.
        let Ok(headers) = self.ivars().headings.try_borrow_mut() else {
            return;
        };
        if headers.is_empty() {
            return;
        }
        let top = clip.bounds().origin.y;
        let viewport = clip.frame();
        let n = headers.partition_point(|h| h.y < top);
        let height = headers
            .get(n)
            .map_or(HEIGHT, |h| (h.y - top).clamp(0., HEIGHT));
        for (i, h) in headers.iter().enumerate() {
            let hidden = i + 1 != n || viewport.size.height < HEIGHT + 48. || height < 1.;
            if !hidden {
                let y = if self.isFlipped() {
                    viewport.origin.y
                } else {
                    viewport.origin.y + viewport.size.height - height
                };
                let frame = rect(viewport.origin.x, y, viewport.size.width, height);
                if frame != h.area.frame() {
                    h.area.setFrame(frame);
                }
                if let Some(button) = &h.action {
                    let enabled = height >= HEIGHT;
                    if button.isEnabled() != enabled {
                        button.setEnabled(enabled);
                    }
                }
            }
            if h.area.isHidden() != hidden {
                h.area.setHidden(hidden);
            }
        }
    }
}

pub(super) fn reveal(table: &NSTableView, row: isize) {
    if table.tag() != FILE || row < 0 || row >= table.numberOfRows() {
        return;
    }
    let visible = table.visibleRect();
    let item = table.rectOfRow(row);
    if visible.size.height >= HEIGHT + item.size.height && item.origin.y < visible.origin.y + HEIGHT
    {
        table.scrollPoint(NSPoint::new(
            visible.origin.x,
            (item.origin.y - HEIGHT).max(0.),
        ));
    }
}

impl Window {
    pub(super) fn section_button_current(&self, button: &NSButton) -> bool {
        use arbor_domain::Side;
        let Some(list) = &self.files else {
            return false;
        };
        if !button.isEnabled()
            || button.isHiddenOrHasHiddenAncestor()
            || button.window().as_deref() != Some(&self.window)
            || self.work.history
            || self.work.review
            || !self.file_filter_current()
        {
            return false;
        }
        let table = &list.table;
        let Some(scroll) = table
            .enclosingScrollView()
            .and_then(|s| s.downcast::<SectionScroll>().ok())
        else {
            return false;
        };
        if let Ok(headers) = scroll.ivars().headings.try_borrow()
            && headers.iter().any(|h| {
                h.action.as_deref() == Some(button)
                    && !h.area.isHidden()
                    && h.area.frame().size.height >= HEIGHT
            })
        {
            return true;
        }
        // A table may reuse its cell but it replaces the button on each bind.
        let row = table.rowForView(button);
        let Ok(index) = usize::try_from(row) else {
            return false;
        };
        let expected = match button.tag() {
            STAGE_VISIBLE => Side::Unstaged,
            UNSTAGE_VISIBLE => Side::Staged,
            _ => return false,
        };
        self.work.rows.get(index).is_some_and(Option::is_none)
            && self
                .work
                .rows
                .get(index + 1)
                .and_then(Option::as_ref)
                .is_some_and(|c| c.side == expected)
            && table.rectOfRow(row).origin.y >= table.visibleRect().origin.y
            && table
                .viewAtColumn_row_makeIfNecessary(0, row, false)
                .is_some_and(|v| v.subviews().containsObject(button))
    }
}

#[cfg(debug_assertions)]
impl Window {
    pub(super) fn section_probe(&mut self) {
        use arbor_app::Slot;
        assert!(
            self.probe_start.elapsed().as_secs() < 35,
            "File navigation stalled at {}",
            self.ticks
        );
        self.selection_changed();
        if self.snapshot.is_none()
            || self.ticks < 1100
            || [
                Slot::Detail,
                Slot::History,
                Slot::CommitInfo,
                Slot::Status,
                Slot::Inventory,
                Slot::Write,
                Slot::Draft,
            ]
            .into_iter()
            .any(|s| self.session.pending(s))
        {
            return;
        }
        let table = self.files.as_ref().unwrap().table.clone();
        match self.ticks {
            1109 => {
                assert!(self.work.history);
                assert!(self.window.makeFirstResponder(Some(&table)));
                self.command(BACK);
                self.ticks += 1;
                return;
            }
            1111 => {
                assert!(self.work.history);
                assert!(std::ptr::eq(
                    &*self.window.firstResponder().unwrap(),
                    &*table as &NSResponder
                ));
                eprintln!(
                    "Verified filtered Changes, exact side, Review path, list and patch scroll, field editor selection and History focus through Back and Forward."
                );
                self.command(BACK);
                self.ticks += 1;
                return;
            }
            1114 => {
                let s = self.snapshot.as_ref().unwrap();
                if !s
                    .repo
                    .root
                    .canonical
                    .parent()
                    .unwrap()
                    .join("edited-index")
                    .exists()
                {
                    return;
                }
                if !s
                    .status
                    .changes
                    .iter()
                    .any(|c| c.path.bytes() == b"src/http/request_10_extra.rs")
                {
                    self.command(REFRESH);
                    return;
                }
                assert!(self.work.history);
                self.command(BACK);
                self.ticks += 1;
                return;
            }
            _ => {}
        }
        let scroll = table
            .enclosingScrollView()
            .unwrap()
            .downcast::<SectionScroll>()
            .unwrap();
        let window = self.window.clone();
        let move_to = |y| {
            table.scrollPoint(NSPoint::new(0., y));
            window.displayIfNeeded();
            let pins = scroll.ivars().headings.borrow();
            assert!(pins.iter().filter(|h| !h.area.isHidden()).count() <= 1);
            pins.iter().position(|h| !h.area.isHidden())
        };
        let action = |i: usize| scroll.ivars().headings.borrow()[i].action.clone().unwrap();
        assert!(!table.floatsGroupRows());
        match self.ticks {
            1100 => {
                assert_eq!(table.numberOfRows(), 52);
                assert_eq!(move_to(0.), None);
                let inline = table
                    .viewAtColumn_row_makeIfNecessary(0, 0, true)
                    .unwrap()
                    .subviews()
                    .iter()
                    .find_map(|v| v.downcast::<NSButton>().ok())
                    .unwrap();
                assert!(self.section_button_current(&inline));
                let first = action(0);
                assert!(!self.section_button_current(&first));
                assert_eq!(move_to(table.rectOfRow(8).origin.y + 8.), Some(0));
                assert!(!self.section_button_current(&inline));
                assert!(self.section_button_current(&first));
                assert_eq!(first.title().to_string(), "Stage all");
                self.capture("sections-unstaged");
                let boundary = table.rectOfRow(25).origin.y;
                assert_eq!(move_to(boundary - 18.), Some(0));
                assert!(!first.isEnabled() && !self.section_button_current(&first));
                assert_eq!(move_to(boundary), None);
                assert_eq!(move_to(boundary + 200.), Some(1));
                let second = action(1);
                assert!(self.section_button_current(&second));
                assert_eq!(second.title().to_string(), "Unstage all");
                assert!(!self.section_button_current(&first));
                self.capture("sections-staged");
                self.files.as_ref().unwrap().select(8);
                self.selection_changed();
                self.ticks += 1;
            }
            1101 => {
                assert_eq!(move_to(table.rectOfRow(7).origin.y), Some(0));
                assert!(self.window.makeFirstResponder(Some(&table)));
                let up = ns("\u{f700}");
                let event=NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    NSEventType::KeyDown,NSPoint::new(0.,0.),NSEventModifierFlags::empty(),0.,self.window.windowNumber(),None,&up,&up,false,126).unwrap();
                table.keyDown(&event);
                self.selection_changed();
                assert_eq!(table.selectedRow(), 7);
                assert!(table.rectOfRow(7).origin.y >= table.visibleRect().origin.y + HEIGHT);
                let old = action(0);
                assert!(self.section_button_current(&old));
                self.work
                    .filter
                    .as_ref()
                    .unwrap()
                    .setStringValue(ns_string!("request_1"));
                assert!(!self.section_button_current(&old));
                self.selection_changed();
                assert!(!self.section_button_current(&old));
                assert!(old.window().is_none());
                self.ticks += 1;
            }
            1102 => {
                assert_eq!(table.numberOfRows(), 22);
                assert_eq!(move_to(table.rectOfRow(3).origin.y), Some(0));
                let filtered = action(0);
                assert_eq!(filtered.title().to_string(), "Stage visible (10)");
                assert!(self.section_button_current(&filtered));
                let split = self.work.chrome.split.as_ref().unwrap();
                split.setPosition_ofDividerAtIndex(260., 0);
                window.displayIfNeeded();
                assert_eq!(move_to(table.rectOfRow(3).origin.y + 1.), Some(0));
                let header = scroll.ivars().headings.borrow()[0].area.clone();
                let label = header
                    .subviews()
                    .iter()
                    .find_map(|v| v.downcast::<NSTextField>().ok())
                    .unwrap();
                assert_eq!(label.stringValue().to_string(), "Unstaged  10/24");
                assert!(header.frame().size.width <= 260.);
                let composer = &self.work.compose.layout.as_ref().unwrap().heading;
                let unstage = action(1);
                // Bring the second heading onscreen to update its resized controls.
                assert_eq!(move_to(table.rectOfRow(12).origin.y), Some(1));
                assert!(self.section_button_current(&unstage));
                assert_eq!(move_to(table.rectOfRow(3).origin.y), Some(0));
                for (text, width, fit) in [
                    (
                        "composer",
                        composer.frame().size.width,
                        composer.fittingSize().width,
                    ),
                    (
                        "unstage",
                        unstage.frame().size.width,
                        unstage.fittingSize().width,
                    ),
                    ("label", label.frame().size.width, label.fittingSize().width),
                    (
                        "button",
                        filtered.frame().size.width,
                        filtered.fittingSize().width,
                    ),
                ] {
                    assert!(width >= fit, "{text}: {width} < {fit}");
                }
                self.capture("sections-filtered");
                split.setPosition_ofDividerAtIndex(305., 0);
                self.workspace_command(REVIEW);
                assert!(!self.section_button_current(&filtered));
                self.ticks += 1;
            }
            1103 => {
                assert!(self.work.review);
                assert_eq!(table.numberOfRows(), 52);
                assert_eq!(move_to(table.rectOfRow(8).origin.y), Some(0));
                assert!(
                    scroll
                        .ivars()
                        .headings
                        .borrow()
                        .iter()
                        .all(|h| h.action.is_none())
                );
                assert_eq!(move_to(table.rectOfRow(31).origin.y), Some(1));
                let title = self.work.title.as_ref().unwrap().clone();
                assert!(
                    title.stringValue().to_string().ends_with("request_10.rs"),
                    "{}",
                    title.stringValue()
                );
                let ed = self.detail.clone().unwrap();
                ed.scrollPoint(NSPoint::new(0., 0.));
                self.pin_review_path();
                assert!(title.stringValue().to_string().ends_with("request_01.rs"));
                ed.scrollPoint(NSPoint::new(0., 625.));
                self.pin_review_path();
                assert!(
                    title.stringValue().to_string().ends_with("request_07.rs"),
                    "{}",
                    title.stringValue()
                );
                self.capture("sections-review");
                self.command(BACK);
                self.ticks += 1;
            }
            1104 => {
                assert!(!self.work.review && !self.work.history);
                assert_eq!(self.work.query, "request_1");
                self.files.as_ref().unwrap().select(17);
                self.selection_changed();
                assert_eq!(move_to(table.rectOfRow(13).origin.y + 6.), Some(1));
                assert!(self.window.makeFirstResponder(Some(&table)));
                self.command(REVIEW);
                self.ticks += 1;
            }
            1105 => {
                assert!(self.work.review);
                self.files.as_ref().unwrap().select(20);
                self.selection_changed();
                assert_eq!(move_to(table.rectOfRow(17).origin.y + 9.), Some(0));
                let ed = self.detail.as_ref().unwrap();
                assert!(self.window.makeFirstResponder(Some(ed)));
                let start = self.work.document.files[19].0;
                ed.setSelectedRange(NSRange::new(start, 0));
                ed.scrollRangeToVisible(NSRange::new(start, 0));
                ed.scrollPoint(NSPoint::new(0., 1548.));
                self.command(BACK);
                self.ticks += 1;
            }
            1106 => {
                assert_eq!(self.work.query, "request_1");
                assert_eq!(table.selectedRow(), 17);
                assert_eq!(
                    self.work.current.as_ref().unwrap().side,
                    arbor_domain::Side::Staged
                );
                let expected = table.rectOfRow(13).origin.y + 6.;
                assert!(
                    (table.visibleRect().origin.y - expected).abs() < 1.1,
                    "Changes scrolled to {} instead of {expected}",
                    table.visibleRect().origin.y
                );
                assert!(std::ptr::eq(
                    &*self.window.firstResponder().unwrap(),
                    &*table as &NSResponder
                ));
                self.capture("back-changes");
                self.command(FORWARD);
                self.ticks += 1;
            }
            1107 => {
                assert!(self.work.review);
                assert_eq!(table.selectedRow(), 20);
                assert!(
                    (table.visibleRect().origin.y - table.rectOfRow(17).origin.y - 9.).abs() < 1.1
                );
                let ed = self.detail.as_ref().unwrap();
                assert!(std::ptr::eq(
                    &*self.window.firstResponder().unwrap(),
                    &**ed as &NSResponder
                ));
                assert!(
                    (ed.visibleRect().origin.y - 1548.).abs() < 1.1,
                    "Review diff scrolled to {}",
                    ed.visibleRect().origin.y
                );
                self.capture("forward-review");
                self.command(BACK);
                self.command(FORWARD);
                assert!(self.session.pending(Slot::Detail));
                self.files.as_ref().unwrap().select(8);
                self.ticks = 1118;
            }
            1118 => {
                assert!(self.work.review && table.selectedRow() == 8);
                assert!(
                    self.work
                        .title
                        .as_ref()
                        .unwrap()
                        .stringValue()
                        .to_string()
                        .ends_with("request_08.rs")
                );
                self.command(BACK);
                self.ticks = 1108;
            }
            1108 => {
                self.command(FIND);
                let editor = self.work.filter.as_ref().unwrap().currentEditor().unwrap();
                editor.setSelectedRange(NSRange::new(3, 2));
                self.command(HISTORY);
                self.ticks += 1;
            }
            1110 => {
                let editor = self
                    .work
                    .filter
                    .as_ref()
                    .unwrap()
                    .currentEditor()
                    .expect("Filter focus lost");
                assert_eq!(editor.selectedRange(), NSRange::new(3, 2));
                self.command(FORWARD);
                self.ticks += 1;
            }
            1112 => {
                let field = self.work.compose.subject.as_ref().unwrap().clone();
                field.setStringValue(ns_string!("Keep 🔖 notes"));
                assert!(self.window.makeFirstResponder(Some(&field)));
                field
                    .currentEditor()
                    .unwrap()
                    .setSelectedRange(NSRange::new(5, 2));
                assert!(self.allowed(COMMIT));
                self.command(REVIEW);
                self.ticks += 1;
            }
            1113 => {
                assert!(self.work.review && self.allowed(COMMIT));
                self.command(HISTORY);
                let root = &self.snapshot.as_ref().unwrap().repo.root.canonical;
                std::fs::write(root.parent().unwrap().join("edit-index"), []).unwrap();
                self.ticks += 1;
            }
            1115 => {
                assert!(
                    !self.work.review
                        && !self.work.history
                        && self.work.review_required
                        && !self.allowed(COMMIT)
                );
                self.capture("back-stale-review");
                self.command(BACK);
                self.ticks += 1;
            }
            1116 => {
                assert_eq!(self.work.query, "request_1");
                assert_eq!(table.selectedRow(), 18);
                let c = self.work.current.as_ref().unwrap();
                assert_eq!(c.path.bytes(), b"src/http/request_15.rs");
                assert_eq!(c.side, arbor_domain::Side::Staged);
                let expected = table.rectOfRow(14).origin.y + 6.;
                assert!(
                    (table.visibleRect().origin.y - expected).abs() < 1.1,
                    "After insertion {} vs {expected}",
                    table.visibleRect().origin.y
                );
                assert!(self.work.review_required && !self.allowed(COMMIT));
                let field = self.work.compose.subject.as_ref().unwrap();
                assert_eq!(field.stringValue().to_string(), "Keep 🔖 notes");
                assert_eq!(
                    field
                        .currentEditor()
                        .expect("Composer focus lost")
                        .selectedRange(),
                    NSRange::new(5, 2)
                );
                self.capture("back-insert");
                self.command(REVIEW);
                self.ticks += 1;
            }
            1117 => {
                assert!(self.work.review && self.allowed(COMMIT));
                assert!(self.work.patch.as_ref().unwrap().text().contains("910;"));
                eprintln!(
                    "External index and list changes invalidated Review, preserved the top file, staged side and Unicode draft selection, and required a new review."
                );
                self.stop_probe();
            }
            _ => unreachable!(),
        }
    }
}
