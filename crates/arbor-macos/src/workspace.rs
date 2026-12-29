use super::*;
use arbor_app::Slot;
use arbor_domain::Side;
use arbor_domain::{
    Change, Oid,
    history::{Commit, Lanes},
    patch::{Comparison, Patch},
};

pub const SHOW_COMMITTED: isize = 186;
pub const CHANGES: isize = 10;
pub const HISTORY: isize = 11;
pub const REVIEW: isize = 12;
pub const MORE: isize = 13;
pub const PARENT: isize = 14;
pub const ALL: isize = 15;

#[derive(Default)]
pub struct Workspace {
    pub(super) message: Option<message::Edit>,
    pub(super) merge_record: Option<arbor_app::message::Record>,
    /// A reviewed message that no draft holds, until its commits change.
    pub(super) unsent: Option<(arbor_app::message::Target, String)>,
    pub(super) drafts: arbor_app::drafts::Drafts,
    pub(super) leave: Option<drafts::Leave>,
    pub committed: Option<Oid>,
    pub focus_edits: bool,
    #[cfg(debug_assertions)]
    pub probed_refresh: bool,
    /// A stale Review must never fall through to direct submission.
    pub review_required: bool,
    pub completed_replay: Option<arbor_app::replay::Replay>,
    pub audit: Vec<String>,
    pub compact: bool,
    pub narrow: bool,
    pub chrome: Chrome,
    pub back: Vec<Location>,
    pub trace_restore: Option<TraceLocation>,
    pub restore_history: Option<HistoryAnchor>,
    /// Set while Back or Forward rebuilds the view.
    pub(super) moving: bool,
    /// Lookups repeated in a row because the snapshot kept changing.
    pub(super) repeated: u8,
    /// A finished lookup waiting for the refresh that began meanwhile.
    pub(super) held: Option<Box<Answer>>,
    /// What the views on screen were built for.
    pub(super) shown: Option<Shown>,
    /// What `history_data` holds, if it is complete up to `cursor`.
    pub(super) listed: Option<Listed>,
    pub forward: Vec<Location>,
    pub split: bool,
    pub horizontal: bool,
    pub whitespace: bool,
    pub options: arbor_domain::patch::DiffOptions,
    pub anchor: Option<diff::Anchor>,
    pub sync_y: f64,
    pub other: Option<Retained<NSTextView>>,
    pub stats: Option<Retained<NSTextField>>,
    pub file_info: Option<Retained<NSTextField>>,
    pub mark_hint: Option<Retained<NSTextField>>,
    pub comparison_mode: Option<Retained<NSSegmentedControl>>,
    pub compose: Compose,
    pub document: diff::Document,
    pub(super) headers: hunks::Headers,
    pub(super) folds: hunks::Folds,
    pub history: bool,
    pub review: bool,
    pub patch: Option<Arc<Patch>>,
    pub refs: Option<List>,
    pub current: Option<Change>,
    pub rows: FileRows,
    pub(super) batch: Option<file_action::BatchTarget>,
    pub(super) file_issue: Option<&'static str>,
    pub filter: Option<Retained<NSSearchField>>,
    pub title: Option<Retained<NSTextField>>,
    pub subtitle: Option<Retained<NSTextField>>,
    pub subtitle_text: String,
    pub more: Option<Retained<NSButton>>,
    pub inspector: Option<Inspector>,
    pub hide_remote_labels: bool,
    pub query: String,
    /// The list on screen was the read-only preview of a slow refresh.
    pub(super) previewed: bool,
    /// What the filter field held when it was last read.
    pub(super) sampled: String,
    pub history_data: Vec<Commit>,
    pub cursor: usize,
    pub search_at: Option<std::time::Instant>,
    pub filtered: Vec<usize>,
    pub tips: Vec<Oid>,
    pub scope: Scope,
    pub compare: Option<Oid>,
    pub selected_commit: Option<Oid>,
    pub unavailable_commit: Option<Oid>,
    pub parent: usize,
    pub last_ref: isize,
    pub finished: bool,
}

fn divider(parent: &NSView, y: f64, anchor: Mask) -> Retained<NSBox> {
    let line = NSBox::new(mt());
    line.setBoxType(NSBoxType::Separator);
    place(
        parent,
        &line,
        rect(0., y, parent.bounds().size.width, 1.),
        anchor | WIDE,
    );
    line
}
fn search(
    parent: &NSView,
    frame: NSRect,
    mask: Mask,
    placeholder: &str,
) -> Retained<NSSearchField> {
    let filter = NSSearchField::new(mt());
    filter.setPlaceholderString(Some(&ns(placeholder)));
    filter.setAccessibilityLabel(Some(&ns(placeholder)));
    place(parent, &filter, frame, mask);
    filter
}
impl Workspace {
    /// Choosing a scope goes to its newest commit, not to one that is missing
    /// or still being located.
    pub fn forget_commit(&mut self) {
        self.selected_commit = None;
        self.unavailable_commit = None;
        self.restore_history = None;
    }
}
impl Window {
    pub fn workspace_command(&mut self, tag: isize) {
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        match tag {
            CHANGES | HISTORY | REVIEW | ALL => {
                if s.repo.bare && matches!(tag, CHANGES | REVIEW) {
                    return;
                }
                self.begin_navigation();
                self.remember();
                self.work.history = matches!(tag, HISTORY | ALL);
                self.work.review = tag == REVIEW;
                if tag == ALL {
                    self.work.scope = Scope::All;
                    self.work.forget_commit();
                }
                self.work.query.clear();
                self.show_changes(s);
            }
            MORE => self.load_history(),
            PARENT => {
                self.selection_changed();
                if !self.allowed(PARENT) {
                    return;
                }
                self.compare_parent(self.work.parent + 1);
            }
            _ => {}
        }
    }
    /// Build the views again. Everything the reader set up in them, from the
    /// keyboard focus to the place in a long list, survives if they still
    /// show the same thing.
    pub fn show_changes(&mut self, s: Arc<Snapshot>) {
        // A refresh can end while someone types a command. Open the palette
        // again, with what each command can do now.
        let typed = self.palette.as_ref().map(|palette| palette.typed(self));
        self.dismiss();
        let kept = self.kept_view();
        self.rebuild_view(s);
        self.restore_view(kept);
        if let Some(typed) = typed {
            self.open_palette();
            if let Some(palette) = &mut self.palette {
                palette.resume(typed);
            }
        }
    }
    fn rebuild_view(&mut self, s: Arc<Snapshot>) {
        self.dismiss();
        // Back and Forward bring their own commit.
        let locating = self.work.restore_history.take().map(|target| target.id);
        let unavailable = locating.or(self.work.unavailable_commit.take());
        let unavailable = unavailable.filter(|_| !self.work.moving);
        self.work.parent = 0;
        self.prepare_compose(&s);
        self.session.invalidate(Slot::Detail);
        self.session.invalidate(Slot::History);
        self.session.invalidate(Slot::CommitInfo);
        self.work.headers.clear();
        self.work.clear_patch();
        self.selected = -1;
        self.frozen.clear();
        self.frozen_status = None;
        let v = self.canvas();
        fill(&v, &NSColor::windowBackgroundColor());
        let size = v.bounds().size;
        let (w, h) = (size.width, size.height);
        let name = folder_name(&s.repo);
        let branch = s
            .status
            .head
            .as_ref()
            .map_or_else(|| "Bare repository".into(), |head| head.label());
        self.window.setTitle(&ns(&format!("{name} — {branch}")));
        if s.repo.bare {
            self.work.history = true;
        }
        let missing = s.operation == arbor_domain::Operation::MissingIndex;
        if missing {
            self.work.review = false;
            self.work.review_required = true;
            self.work.compose.notice = None;
        }
        let history = self.work.history;
        let review = self.work.review;
        let body_h = h - 92.;
        self.work.narrow = w < 1150.;
        let sidebar = self.chrome(&v, &s, &name, &branch);
        divider(&v, h - 60., TOP);
        divider(&v, 31., FIXED);
        let width = w - sidebar;
        let x = if sidebar > 0. { sidebar } else { 0. };
        let y = if sidebar > 0. { 0. } else { 32. };
        let frame = rect(x, y, width, body_h);
        if missing && !history {
            self.show_missing_index(&v, s, frame);
            return;
        }
        let split = panes(frame, false, !history);
        if let Some(outer) = &self.work.chrome.outer {
            outer.addSubview(&split);
            if !self.probe {
                outer.setAutosaveName(Some(ns_string!("Arbor.Sidebar")));
            }
            outer.adjustSubviews();
        } else {
            v.addSubview(&split);
        }
        let width = split.bounds().size.width;
        let base = self
            .work
            .chrome
            .split
            .as_ref()
            .filter(|old| old.isVertical())
            .map_or(305., |old| {
                old.subviews().objectAtIndex(0).frame().size.width
            })
            .clamp(260., (width - 441.).clamp(260., 480.));
        let (primary, secondary) = if history {
            let top = (body_h * 0.64).round().min(body_h - 181.);
            (
                view(rect(0., 0., width, top)),
                view(rect(0., top + 1., width, body_h - top - 1.)),
            )
        } else {
            (
                view(rect(0., 0., base, body_h)),
                view(rect(base + 1., 0., width - base - 1., body_h)),
            )
        };
        split.addSubview(&primary);
        split.addSubview(&secondary);
        self.work.chrome.split = Some(split.clone());
        fill(&primary, &canvas_color());
        fill(&secondary, &canvas_color());
        let NSSize {
            width: pw,
            height: ph,
        } = primary.bounds().size;
        let dh = secondary.bounds().size.height;
        let filter;
        let files;
        self.work.inspector = None;
        let mut inspector_layout = None;
        self.work.more = None;
        if history {
            label(
                &primary,
                "History",
                rect(18., ph - 44., 110., 30.),
                TOP,
                21.,
                true,
            );
            self.work.tips = self.work.scope.tips(s.status.head.as_ref(), &s.refs);
            let (title, help) = match &self.work.scope {
                Scope::All => ("All branches".into(), "All branches, tags and HEAD".into()),
                Scope::Current => ("Current HEAD".into(), format!("Current HEAD · {branch}")),
                Scope::Pinned(id) => (id.short().to_owned(), format!("Commit {}", id.full())),
                Scope::Named(name) => {
                    let full = arbor_domain::display_bytes(name);
                    let short = full
                        .strip_prefix("refs/heads/")
                        .or_else(|| full.strip_prefix("refs/"))
                        .unwrap_or(&full);
                    if self.work.tips.is_empty() {
                        (
                            format!("Missing · {short}"),
                            format!("Missing reference · {full}"),
                        )
                    } else {
                        (
                            short.to_owned(),
                            format!("{full} · {}", self.work.tips[0].full()),
                        )
                    }
                }
            };
            let scope = button(
                &primary,
                &title,
                rect(132., ph - 45., 135., 32.),
                TOP,
                SCOPE_HISTORY,
            );
            scope.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            scope.setToolTip(Some(&ns(&help)));
            scope.setAccessibilityLabel(Some(&ns(&format!("History scope · {help}"))));
            filter = search(
                &primary,
                rect(281., ph - 43., pw - 422., 29.),
                TOP | WIDE,
                "Search history · author:  id:  since:  until:  path:",
            );
            filter.setToolTip(Some(ns_string!("Search messages or combine author, id, since, until and path filters. Dates use YYYY-MM-DD. Put phrases in quotes.")));
            self.work.more = Some(button(
                &primary,
                "Load more",
                rect(pw - 128., ph - 45., 112., 32.),
                TOP | RIGHT,
                MORE,
            ));
            files = List::new(
                &primary,
                rect(0., 0., pw, ph - 95.),
                WIDE | TALL,
                "Commit history",
            );
            files.table.setTag(DETAILS);
            files.table.setAllowsMultipleSelection(true);
            files.table.setRowHeight(40.);
            let (inspector, info, right) = Inspector::install(&primary, &secondary);
            inspector.clear();
            self.work.inspector = Some(inspector);
            inspector_layout = Some((info, right));
        } else {
            label(
                &primary,
                if review { "Review staged" } else { "Changes" },
                rect(16., ph - 44., 160., 30.),
                TOP,
                21.,
                true,
            );
            let staged = s
                .status
                .changes
                .iter()
                .filter(|c| c.side == Side::Staged)
                .count();
            if staged == 0 {
                self.work.review_required = false;
            }
            let needs_review = self.work.review_required && !review;
            let title = if review {
                "Back".into()
            } else if needs_review {
                "Review again".into()
            } else {
                format!("Review {staged}")
            };
            let b = button(
                &primary,
                &title,
                rect(pw - 118., ph - 45., 104., 32.),
                TOP | RIGHT,
                if review && !self.work.back.is_empty() {
                    BACK
                } else if review {
                    CHANGES
                } else {
                    REVIEW
                },
            );
            b.setEnabled(review || staged > 0);
            if review {
                b.setKeyEquivalent(ns_string!("\u{1b}"));
                b.setKeyEquivalentModifierMask(NSEventModifierFlags::empty());
            }
            filter = search(
                &primary,
                rect(14., ph - 90., pw - 28., 29.),
                TOP | WIDE,
                "Filter changed files",
            );
            filter.setHidden(review);
            files = List::changes(
                &primary,
                rect(0., 233., pw, ph - if review { 288. } else { 333. }),
                WIDE | TALL,
            );
            files.table.setTag(FILE);
            if !review {
                files.table.setAllowsMultipleSelection(true)
            }
            let border = divider(&primary, 231., FIXED);
            let identity = s.identity.as_ref().map_or_else(
                || "Set Git identity…".to_owned(),
                |id| {
                    format!(
                        "Signing {}   ·   {}",
                        if id.signing_enabled() { "on" } else { "off" },
                        id.author
                    )
                },
            );
            let who = button(
                &primary,
                &identity,
                rect(10., 52., pw - 20., 28.),
                WIDE,
                SETTINGS,
            );
            who.setBordered(false);
            who.setFont(Some(&NSFont::systemFontOfSize(12.)));
            who.setAlignment(NSTextAlignment::Left);
            who.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            let help = s.identity.as_ref().map_or_else(
                || identity.clone(),
                |id| {
                    format!(
                        "Author {}\nCommitter {}\nCommit signing {}. Open Git settings.",
                        id.author,
                        id.committer,
                        if id.signing_enabled() {
                            "enabled"
                        } else {
                            "disabled"
                        }
                    )
                },
            );
            who.setToolTip(Some(&ns(&help)));
            who.setAccessibilityLabel(Some(&ns(&help)));
            self.work.compose.count = Some(label(
                &primary,
                "",
                rect(pw - 80., 198., 70., 22.),
                RIGHT,
                12.,
                false,
            ));
            let expand = button(
                &primary,
                "",
                rect(pw - 114., 195., 32., 28.),
                RIGHT,
                composer::SHOW_BODY,
            );
            expand.setBordered(false);
            symbol(&expand, "text.badge.plus");
            expand.setAccessibilityLabel(Some(ns_string!("Add a commit description")));
            expand.setToolTip(Some(ns_string!("Add a commit description")));
            let caption = if staged > 99 {
                format!("Staged · {staged}")
            } else {
                format!("Commit · {staged} staged")
            };
            let heading = label(
                &primary,
                &caption,
                rect(14., 198., pw - 126., 22.),
                WIDE,
                12.,
                true,
            );
            let body = composer::description(&primary, rect(14., 83., pw - 28., 70.));
            if let Some(scroll) = body.enclosingScrollView() {
                scroll.setBorderType(NSBorderType::BezelBorder);
            }
            body.setToolTip(Some(ns_string!("Optional commit description")));
            let subject = composer::field(&body);
            place(&primary, &subject, rect(14., 162., pw - 28., 30.), WIDE);
            self.work.compose.subject = Some(subject);
            self.work.compose.body = Some(body);
            self.work.compose.restore();
            self.work.compose.layout = Some(composer::Layout {
                pane: primary.clone(),
                empty: std::cell::Cell::new(true),
                heading,
                border,
                expand,
                list: files.table.enclosingScrollView().unwrap(),
            });
            self.work.compose.layout_message();
            let caption = if needs_review {
                "Review staged changes first".to_owned()
            } else {
                format!("Commit to {branch}")
            };
            let commit = button(
                &primary,
                &caption,
                rect(9., 11., pw - 18., 37.),
                WIDE,
                COMMIT,
            );
            commit.setEnabled(false);
            self.work.compose.commit = Some(commit.clone());
            let hint = if needs_review {
                ns(&format!(
                    "Review again before committing {staged} files to {branch}. The previous review is out of date."
                ))
            } else {
                ns(&format!(
                    "Commit all staged changes to {branch} ({staged} files)"
                ))
            };
            commit.setToolTip(Some(&hint));
            commit.setAccessibilityLabel(Some(&hint));
            commit.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            commit.setBezelColor(None);
        }
        filter.setStringValue(&ns(&self.work.query));
        self.work.sampled.clone_from(&self.work.query);
        self.work.filter = Some(filter);
        let (info, secondary) = inspector_layout.unwrap_or_else(|| (secondary.clone(), secondary));
        let dw = secondary.bounds().size.width;
        let iw = info.bounds().size.width;
        self.work.title = Some(label(
            &info,
            "",
            rect(
                18.,
                dh - 37.,
                iw - if review || history { 36. } else { 318. },
                24.,
            ),
            TOP | WIDE,
            15.,
            true,
        ));
        let subtitle = label(
            &info,
            "",
            rect(
                18.,
                dh - 62.,
                iw - if history || review { 36. } else { 170. },
                22.,
            ),
            TOP | WIDE,
            13.,
            false,
        );
        subtitle.setTextColor(Some(&NSColor::secondaryLabelColor()));
        self.work.subtitle = Some(subtitle);
        let header_height = if history {
            52.
        } else if review {
            76.
        } else {
            99.
        };
        if !history {
            divider(&secondary, dh - header_height + 1., TOP);
        }
        self.work.file_info = (!history && !review).then(|| {
            let field = label(
                &secondary,
                "",
                rect(18., dh - 87., dw - 36., 20.),
                TOP | WIDE,
                12.,
                false,
            );
            field.setTextColor(Some(&NSColor::secondaryLabelColor()));
            field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            field
        });
        let footer = if history || review { 0. } else { 50. };
        self.work.chrome.mixed = None;
        if footer > 0. {
            tint(&secondary, rect(0., 0., dw, footer), WIDE, &bar_color(), 0.);
            let mixed = button(
                &secondary,
                "View staged diff",
                rect(dw - 190., 8., 179., 34.),
                RIGHT,
                OTHER_SIDE,
            );
            mixed.setBordered(false);
            mixed.setContentTintColor(Some(&action_color()));
            mixed.setAlignment(NSTextAlignment::Right);
            mixed.setHidden(true);
            self.work.chrome.mixed = Some(mixed);
            divider(&secondary, 49., FIXED);
            for (i, (tag, title)) in [
                (FILE, "Stage File"),
                (HUNK, "Stage Hunk"),
                (LINES, "Stage Lines"),
            ]
            .into_iter()
            .enumerate()
            {
                let b = button(
                    &secondary,
                    title,
                    if i == 0 {
                        rect(dw - 140., dh - 42., 128., 34.)
                    } else {
                        rect(9. + (i - 1) as f64 * 120., 8., 120., 34.)
                    },
                    if i == 0 { TOP | RIGHT } else { FIXED },
                    tag,
                );
                if tag == LINES {
                    b.setToolTip(Some(ns_string!("In a unified text diff, press Space or Command-click a line number to mark changes. Escape clears marks.")));
                }
                b.setEnabled(false);
                self.work.compose.buttons.push(b);
            }
        }
        self.work.other = None;
        self.work.sync_y = 0.;
        self.work.stats = None;
        self.work.mark_hint = None;
        self.work.comparison_mode = None;
        if footer > 0. {
            self.work.stats = Some(label(
                &secondary,
                "",
                rect(dw - 144., dh - 66., 128., 23.),
                TOP | RIGHT,
                13.,
                true,
            ));
            self.work
                .stats
                .as_ref()
                .unwrap()
                .setAlignment(NSTextAlignment::Right);
            let hint = label(
                &secondary,
                "",
                rect(261., 16., (dw - 274.).max(1.), 18.),
                WIDE,
                12.,
                false,
            );
            hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
            hint.setAlignment(NSTextAlignment::Right);
            self.work.mark_hint = Some(hint);
            self.work
                .title
                .as_ref()
                .unwrap()
                .setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            let mode = NSSegmentedControl::new(mt());
            mode.setSegmentCount(2);
            mode.setLabel_forSegment(ns_string!("Unified"), 0);
            mode.setLabel_forSegment(ns_string!("Split"), 1);
            mode.setWidth_forSegment(74., 0);
            mode.setWidth_forSegment(54., 1);
            mode.setTag(TOGGLE_SPLIT);
            mode.setAccessibilityLabel(Some(ns_string!("Diff layout")));
            // SAFETY: The application delegate accepts one native control sender.
            unsafe { mode.setAction(Some(sel!(invoke:))) };
            place(
                &secondary,
                &mode,
                rect(dw - 292., dh - 42., 144., 34.),
                TOP | RIGHT,
            );
            self.work.comparison_mode = Some(mode);
            self.update_comparison_mode(dw >= 640.);
        }
        let detail = if footer > 0. && self.work.split && dw >= 640. {
            let panes = NSSplitView::initWithFrame(
                NSSplitView::alloc(mt()),
                rect(0., footer, dw, dh - header_height - footer),
            );
            panes.setVertical(true);
            panes.setDividerStyle(NSSplitViewDividerStyle::Thin);
            panes.setAutoresizingMask(WIDE | TALL);
            secondary.addSubview(&panes);
            let width = (dw - 1.) / 2.;
            let left = view(rect(0., 0., width, panes.bounds().size.height));
            let right = view(rect(width + 1., 0., width, panes.bounds().size.height));
            panes.addSubview(&left);
            panes.addSubview(&right);
            let before = patch_editor(&left, left.bounds(), WIDE | TALL, "Before changes");
            let after = patch_editor(&right, right.bounds(), WIDE | TALL, "After changes");
            self.work.other = Some(after);
            before
        } else {
            patch_editor(
                &secondary,
                rect(0., footer, dw, dh - header_height - footer),
                WIDE | TALL,
                "Diff",
            )
        };
        for side in std::iter::once(&detail).chain(self.work.other.iter()) {
            side.setUsesFindBar(true);
            side.setIncrementalSearchingEnabled(true);
            if self.work.horizontal || self.work.other.is_some() {
                side.setHorizontallyResizable(true);
                side.setAutoresizingMask(FIXED);
                // SAFETY: both text views own their containers and run on the main thread.
                if let Some(container) = unsafe { side.textContainer() } {
                    container.setWidthTracksTextView(false);
                    container.setContainerSize(NSSize::new(1e7, 1e7));
                }
                if let Some(scroll) = side.enclosingScrollView() {
                    scroll.setHasHorizontalScroller(true)
                }
            }
        }
        if !self.probe {
            split.setAutosaveName(Some(if history {
                ns_string!("Arbor.History")
            } else if self.work.compact {
                ns_string!("Arbor.Compact")
            } else {
                ns_string!("Arbor.Changes")
            }));
        }
        split.adjustSubviews();
        files.table.setBackgroundColor(&canvas_color());
        detail.setBackgroundColor(&canvas_color());
        if let Some(other) = &self.work.other {
            other.setBackgroundColor(&canvas_color());
        }
        self.files = Some(files);
        self.detail = Some(detail);
        let mut reserved = 230.;
        if !history
            && !review
            && let Some(id) = &self.work.committed
        {
            let title = format!("Show {} in History", id.short());
            let show = button(
                &v,
                &title,
                rect(w - 425., 0., 213., 31.),
                RIGHT,
                SHOW_COMMITTED,
            );
            show.setToolTip(Some(&ns(&format!("Show commit {} in History", id.full()))));
            show.setAccessibilityLabel(Some(&ns(&title)));
            reserved += 225.;
        }
        self.status = label(&v, "", rect(20., 5., w - reserved, 22.), WIDE, 13., false);
        self.status
            .setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        self.status.setTextColor(Some(&secondary_color()));
        self.snapshot = Some(s.clone());
        self.status_summary();

        if self.probe
            && self.ticks < 14
            && std::env::args_os()
                .nth(1)
                .is_some_and(|arg| arg == "--ui-probe")
        {
            let files = self.files.as_ref().unwrap();
            let detail = self.detail.as_ref().unwrap();
            files.stress();
            files.select(0);
            let sample = (0..400)
                .map(|i| format!("@@ Sample {i} @@\n-    before\n+    after\n"))
                .collect::<String>();
            text_lines(detail, &sample);
            detail.setEditable(true);
            detail.setAllowsUndo(true);
        } else if history {
            self.work.search_at = None;
            let listed = Listed {
                tips: self.work.tips.clone(),
                query: self.work.query.clone(),
                shallow: s.features.shallow,
                replacements: s.features.replacements,
            };
            if self.work.listed.as_ref() == Some(&listed) {
                // The same commits. Most refreshes only follow a file edit.
                // Select nothing while an older commit is still being located.
                self.work.unavailable_commit = unavailable;
                if let Some(more) = &self.work.more {
                    more.setEnabled(!self.work.finished)
                }
                self.filter_history();
            } else {
                self.work.filtered.clear();
                self.work.history_data.clear();
                self.work.cursor = 0;
                self.work.finished = false;
                self.work.listed = None;
                self.load_history();
            }
        } else {
            self.filter_files();
            if std::mem::take(&mut self.work.focus_edits) && !review {
                self.status_summary();
                if !self.work.rows.is_empty()
                    && let Some(files) = &self.files
                {
                    self.window.makeFirstResponder(Some(&files.table));
                }
            }
            if review {
                self.request_patch(
                    Comparison::Staged,
                    "Review staged",
                    &format!(
                        "HEAD → Index    ·    {} included    ·    {} unstaged edits excluded",
                        s.status
                            .changes
                            .iter()
                            .filter(|c| c.side == Side::Staged)
                            .count(),
                        s.status
                            .changes
                            .iter()
                            .filter(|c| c.side == Side::Unstaged)
                            .count()
                    ),
                );
            }
        }
    }
    /// While Git writes, this line belongs to that operation. Nothing else
    /// says that it is still running.
    pub(super) fn tell(&self, text: &NSString) {
        if !self.session.pending(Slot::Write) {
            self.status.setStringValue(text);
        }
    }
    pub fn status_summary(&self) {
        if self.session.pending(Slot::Write) {
            return;
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.operation == arbor_domain::Operation::MissingIndex)
        {
            self.status.setStringValue(if self.work.history {
                ns_string!(
                    "Read-only    ·    Git index missing    ·    Open Changes for recovery steps"
                )
            } else {
                ns_string!(
                    "Read-only    ·    Select Index missing above to see the expected index path"
                )
            });
            return;
        }
        if let Some((time, msg)) = &self.work.compose.notice
            && time.elapsed().as_secs() < 6
        {
            if self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.features.assumed.is_some())
            {
                self.status.setStringValue(&ns(&format!(
                    "Git may hide local edits    ·    Save Stash disabled    ·    {msg}"
                )));
            } else {
                self.status.setStringValue(&ns(msg));
            }
            return;
        }
        if let Some(s) = &self.snapshot {
            let staged = s
                .status
                .changes
                .iter()
                .filter(|c| c.side == Side::Staged)
                .count();
            let phase = if !self.work.audit.is_empty() {
                format!("Check View → Recovery ({})", self.work.audit.len())
            } else if self.session.watch_failed() {
                "Watcher unavailable · Checking every 10 s".into()
            } else if s.operation != arbor_domain::Operation::Idle {
                let note = if s.status.untracked_unknown {
                    " · Untracked files not listed"
                } else {
                    ""
                };
                format!("{:?} in progress{note}", s.operation)
            } else if self.work.compose.moved().is_some() {
                "Branch moved · Review earlier draft before committing".into()
            } else if s.status.untracked_unknown {
                "Untracked files not listed · Some actions unavailable".into()
            } else if s.features.assumed.is_some() {
                "Git may hide local edits".into()
            } else {
                "Up to date with disk".into()
            };
            let counts = if s.repo.bare {
                "Bare repository    ·    Read-only".to_owned()
            } else {
                let paths = s.status.paths();
                let unit = if paths == 1 { "path" } else { "paths" };
                format!("{paths} changed {unit}    ·    {staged} staged")
            };
            self.status.setStringValue(&ns(&format!(
                "{counts}    ·    {phase}    {}",
                s.features.summary()
            )));
        }
    }
    fn filter_files(&mut self) {
        let (Some(s), Some(list)) = (&self.snapshot, &self.files) else {
            return;
        };
        let mut titles = Vec::with_capacity(3);
        let q = self.work.query.to_lowercase();
        let mut rows = Vec::with_capacity(if q.is_empty() || self.work.review {
            s.status.changes.len() + 3
        } else {
            0
        });
        let groups = if self.work.review {
            [
                (Side::Staged, "Included"),
                (Side::Unstaged, "Excluded edits"),
                (Side::Conflict, "Conflicts"),
            ]
        } else {
            [
                (Side::Conflict, "Conflicts"),
                (Side::Unstaged, "Unstaged"),
                (Side::Staged, "Staged"),
            ]
        };
        for (side, name) in groups {
            let paths: Vec<_> = s
                .status
                .changes
                .iter()
                .filter(|c| {
                    c.side == side
                        && (self.work.review
                            || q.is_empty()
                            || c.path.display().to_lowercase().contains(&q))
                })
                .collect();
            if paths.is_empty() {
                continue;
            }
            rows.push(None);
            let total = s.status.changes.iter().filter(|c| c.side == side).count();
            let count = if paths.len() != total {
                format!("{}/{total}", paths.len())
            } else {
                total.to_string()
            };
            let action = if self.work.review
                || side == Side::Conflict
                || paths.len() > 100
                || paths
                    .iter()
                    .any(|c| s.features.stage_limit(c, false).is_some())
                || s.operation != arbor_domain::Operation::Idle
            {
                None
            } else {
                let (tag, verb) = if side == Side::Staged {
                    (UNSTAGE_VISIBLE, "Unstage")
                } else {
                    (STAGE_VISIBLE, "Stage")
                };
                Some((
                    tag,
                    if q.is_empty() {
                        format!("{verb} all")
                    } else {
                        format!("{verb} visible ({})", paths.len())
                    },
                ))
            };
            titles.push((
                rows.len() - 1,
                Row::Group {
                    title: format!("{name}  {count}"),
                    toggle: None,
                    action,
                },
            ));
            rows.extend(paths.into_iter().cloned().map(Some));
        }
        let selected = if self.work.review {
            rows.iter().position(|row| {
                row.as_ref().is_some_and(|c| {
                    c.side == Side::Staged
                        && self
                            .work
                            .current
                            .as_ref()
                            .is_some_and(|prior| prior.path == c.path)
                })
            })
        } else {
            arbor_domain::next_selection(&self.work.rows, &rows, self.work.current.as_ref())
        }
        .unwrap_or(1);
        if !self.work.review && !q.is_empty() {
            let visible = rows
                .iter()
                .flatten()
                .map(|c| &c.path)
                .collect::<std::collections::HashSet<_>>()
                .len();
            let hidden = s.status.paths().saturating_sub(visible);
            let staged = s
                .status
                .changes
                .iter()
                .filter(|c| c.side == Side::Staged)
                .count();
            self.tell(&ns(&format!("{visible} visible paths    ·    {hidden} hidden    ·    {staged} staged in total    ·    Review includes every staged change.")));
        } else if !self.work.review {
            self.status_summary()
        }
        self.work.rows = std::rc::Rc::new(rows);
        list.table.setRowHeight(48.);
        list.paths(self.work.rows.clone(), titles, s.clone(), self.work.review);
        list.select(selected);
        self.selected = -1;
        if self.work.rows.is_empty() && !self.work.review {
            if let Some(button) = &self.work.chrome.mixed {
                button.setHidden(true)
            }
            if let Some(label) = &self.work.stats {
                label.setStringValue(ns_string!(""))
            }
            if let Some(other) = &self.work.other {
                text_lines(other, "")
            }
            self.session.invalidate(Slot::Detail);
            self.work.headers.clear();
            self.work.clear_patch();
            let hidden = s.features.assumed.as_ref().filter(|_| q.is_empty());
            let title = if !q.is_empty() {
                "No paths match"
            } else if hidden.is_some() {
                "Git may hide local edits"
            } else if s.status.untracked_unknown {
                "Untracked files not listed"
            } else {
                "Working tree clean"
            };
            self.work.title.as_ref().unwrap().setStringValue(&ns(title));
            self.work
                .subtitle
                .as_ref()
                .unwrap()
                .setStringValue(ns_string!(""));
            let empty = || {
                if q.is_empty() && s.status.untracked_unknown {
                    format!(
                        "No tracked changes found.\n\n{}",
                        arbor_domain::Status::UNTRACKED_UNKNOWN
                    )
                } else {
                    String::new()
                }
            };
            let note = hidden.map_or_else(empty, |path| format!(
                "Git marks this path as assume-unchanged\n\n{}\n\nStatus can omit edits to flagged files. Saving a stash could erase those edits, so Arbor has disabled Save Stash.\n\nTo check all flagged files, run git ls-files -v in the repository. Look for lowercase letters at the start of each line.\n\nBack up your local files before clearing the flags in Git. Refresh Changes to review the edits.",
                path.display()
            ));
            text_lines(self.detail.as_ref().unwrap(), &note);
        }
    }
    fn load_history(&mut self) {
        if self.work.finished || self.session.pending(Slot::History) {
            return;
        }
        if let Some(more) = &self.work.more {
            more.setEnabled(false);
        }
        if let Err(message) = arbor_domain::history::Search::parse(&self.work.query) {
            self.work.finished = true;
            self.work.restore_history = None;
            self.work
                .title
                .as_ref()
                .unwrap()
                .setStringValue(ns_string!("Check the search filter"));
            text_lines(self.detail.as_ref().unwrap(), message);
            self.tell(&ns(message));
            return;
        }
        if let Some(s) = &self.snapshot {
            self.session.request(Query::History(
                s.repo.clone(),
                self.work.tips.clone(),
                self.work.cursor,
                self.work.query.clone(),
            ));
        }
    }
    pub fn history_page(&mut self, data: arbor_domain::history::Page, skip: usize) {
        if skip != self.work.cursor || !self.work.history {
            return;
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.features.shallow != data.shallow)
        {
            // An external fetch can expose extra parents without changing
            // the scope tips. Never append these rows to the old traversal.
            self.refresh();
            return;
        }
        self.work.finished = data.finished;
        self.work.cursor = data.next;
        self.work.history_data.extend(data.commits);
        self.work.listed = self.snapshot.as_ref().map(|s| Listed {
            tips: self.work.tips.clone(),
            query: self.work.query.clone(),
            shallow: s.features.shallow,
            replacements: s.features.replacements,
        });
        let anchor = self.work.restore_history.take();
        self.place_history(anchor, data.next > skip);
    }
    /// Return to a commit now if its page is already here, else once it is.
    pub(super) fn seek_history(&mut self, anchor: Option<HistoryAnchor>) {
        if self.work.history && self.work.listed.is_some() && !self.session.pending(Slot::History) {
            self.place_history(anchor, true);
        } else {
            self.work.restore_history = anchor;
        }
    }
    fn place_history(&mut self, anchor: Option<HistoryAnchor>, progress: bool) {
        let (next, finished) = (self.work.cursor, self.work.finished);
        let mut origin = None;
        let mut several = Vec::new();
        if let Some(target) = anchor {
            let found = self.work.history_data.iter().any(|c| c.id == target.id);
            let need_more = if let Some(inspected) = target.inspected {
                next < inspected || !found && next < inspected.saturating_add(2000)
            } else {
                !found && next < 10_000
            };
            if !finished && need_more && progress {
                self.work.restore_history = Some(target);
                self.tell(&ns(&format!("Locating commit…    {next} inspected")));
                self.load_history();
                return;
            }
            if found {
                self.work.unavailable_commit = None;
                self.work.selected_commit = Some(target.id);
                self.work.parent = target.parent;
                origin = target.origin;
                several = target.several;
                self.status_summary();
            } else if target.inspected.is_none()
                && !self.work.tips.is_empty()
                && let Some(s) = self.snapshot.clone()
            {
                // Bound the automatic graph scan. A path-filtered result can be
                // arbitrarily far back in the unfiltered repository.
                self.work.scope = Scope::Pinned(target.id.clone());
                self.work.selected_commit = Some(target.id);
                self.show_changes(s);
                self.status.setStringValue(ns_string!("Showing history from the selected commit. Choose All branches for the complete graph."));
                return;
            } else {
                // The last ref to a selected commit may have disappeared.
                // Do not silently retarget commit commands to the new first row.
                self.work.unavailable_commit = Some(target.id);
                self.status_summary();
            }
        }
        if !self.work.query.is_empty() {
            self.tell(&ns(&format!(
                "{} {}    ·    {} {} inspected    ·    {}",
                self.work.history_data.len(),
                if self.work.history_data.len() == 1 {
                    "match"
                } else {
                    "matches"
                },
                next,
                if next == 1 { "commit" } else { "commits" },
                if finished {
                    "Search complete"
                } else {
                    "Load more to continue"
                }
            )))
        }
        if let Some(more) = &self.work.more {
            more.setEnabled(!self.work.finished)
        }
        self.filter_history();
        let Some(files) = &self.files else { return };
        let w = &self.work;
        let index: std::collections::HashMap<_, _> = w
            .filtered
            .iter()
            .enumerate()
            .filter(|_| several.len() > 1 || origin.is_some())
            .map(|(row, &i)| (&w.history_data[i].id, row))
            .collect();
        let row = |id: &Oid| index.get(id).copied();
        // The commit whose details were shown comes last, so it stays current.
        if several.len() > 1
            && let Some(rows) = several.iter().map(row).collect::<Option<Vec<_>>>()
        {
            select_rows(&files.table, &rows);
        }
        if let Some(port) = origin
            && let Some(i) = row(&port.key)
        {
            port.apply(&files.table, i);
        }
    }
    pub fn filter_history(&mut self) {
        let q = self.work.query.to_lowercase();
        let mut lanes = Lanes::default();
        let mut rows = Vec::new();
        self.work.filtered.clear();
        let mut max_lanes = 0;
        let digits = arbor_domain::history::graph_digits(&self.work.history_data);
        let mut labels: std::collections::HashMap<&Oid, Vec<String>> =
            std::collections::HashMap::new();
        if let Some(s) = &self.snapshot {
            for r in &s.refs {
                if self.work.hide_remote_labels && r.name.starts_with(b"refs/remotes/") {
                    continue;
                }
                let name = arbor_domain::display_bytes(&r.name);
                let short = name
                    .strip_prefix("refs/heads/")
                    .or_else(|| name.strip_prefix("refs/remotes/"))
                    .or_else(|| name.strip_prefix("refs/tags/"))
                    .unwrap_or(&name);
                labels.entry(&r.tip).or_default().push(short.to_owned())
            }
        }
        for (i, c) in self.work.history_data.iter().enumerate() {
            let node = q.is_empty().then(|| lanes.advance(&c.id, &c.parents));
            if let Some(n) = &node {
                max_lanes = max_lanes.max(n.column + 1).max(lanes.0.len());
            }
            let ancestry = match c.parents.as_slice() {
                [] if c.shallow => "Shallow boundary. Parent unavailable in this clone.".to_owned(),
                [] => "Root commit".to_owned(),
                [parent] => format!("Parent {}", parent.short()),
                parents => format!(
                    "{} parents. {}",
                    parents.len(),
                    parents
                        .iter()
                        .map(Oid::short)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            let mut badges = labels.remove(&c.id).unwrap_or_default();
            if c.shallow {
                badges.insert(0, "Shallow".to_owned());
            }
            rows.push(Row::Commit {
                ancestry,
                node,
                graph_width: 0.,
                date: c.date.clone(),
                subject: c.subject.clone(),
                labels: badges.join(" · "),
                author: c.author.clone(),
                hash: c.id.full()[..digits.min(c.id.full().len())].to_owned(),
            });
            self.work.filtered.push(i);
        }
        let width = (max_lanes as f64 * 18. + 12.).max(if q.is_empty() { 65. } else { 10. });
        if let Some(inspector) = &self.work.inspector {
            inspector.set_columns(width, digits, !q.is_empty());
        }
        for row in &mut rows {
            if let Row::Commit { graph_width, .. } = row {
                *graph_width = width
            }
        }
        if let Some(list) = &self.files {
            if let Some(scroll) = list.table.enclosingScrollView() {
                scroll.setHasHorizontalScroller(true);
                let col = list.table.tableColumns().objectAtIndex(0);
                let minimum = width + 680. + inspector::hash_extra(digits);
                col.setMinWidth(minimum);
                col.setWidth(minimum.max(scroll.contentSize().width - 20.));
            }
            let wanted = self
                .work
                .unavailable_commit
                .as_ref()
                .or(self.work.selected_commit.as_ref());
            let found = self
                .work
                .filtered
                .iter()
                .position(|&i| Some(&self.work.history_data[i].id) == wanted);
            list.rows(rows);
            if let Some(inspector) = &self.work.inspector {
                inspector.align_columns(&list.table);
            }
            self.selected = -1;
            if found.is_some() {
                self.work.unavailable_commit = None;
            }
            if self.work.unavailable_commit.is_none() && !self.work.filtered.is_empty() {
                list.select(found.unwrap_or(0));
            } else {
                // SAFETY: AppKit accepts nil as the sender for deselectAll:.
                unsafe {
                    list.table.deselectAll(None);
                }
                self.session.invalidate(Slot::Detail);
                self.session.invalidate(Slot::CommitInfo);
                self.work.headers.clear();
                self.work.clear_patch();
                self.work.selected_commit = None;
                if let Some(inspector) = &self.work.inspector {
                    inspector.clear()
                }
                let more = !self.work.finished && self.work.cursor > 0;
                let (title, explanation) = if self.work.tips.is_empty()
                    && matches!(self.work.scope, Scope::Named(_))
                {
                    (
                        "Reference unavailable".into(),
                        "This branch or tag is missing. Choose another history scope or refresh if the reference has been restored.",
                    )
                } else if self.work.tips.is_empty() && self.work.scope == Scope::Current {
                    (
                        "No current commit".into(),
                        "Choose another scope to inspect history from other branches.",
                    )
                } else if let Some(id) = &self.work.unavailable_commit {
                    (
                        format!("{} is outside this list", id.short()),
                        if more {
                            "The previous selection is missing from the loaded history. Load more or select another commit."
                        } else {
                            "The previous selection is no longer in this history. Check the branch or filter, or select another commit."
                        },
                    )
                } else if more {
                    (
                        "No matches yet".to_owned(),
                        "Choose Load more to keep searching older commits.",
                    )
                } else {
                    ("No matching commits".to_owned(), "")
                };
                let heading = self.work.title.as_ref().unwrap();
                heading.setStringValue(&ns(&title));
                heading.setToolTip(None);
                let subtitle = self.work.subtitle.as_ref().unwrap();
                subtitle.setStringValue(ns_string!(""));
                subtitle.setToolTip(None);
                text_lines(self.detail.as_ref().unwrap(), explanation);
            }
        }
    }
    fn request_commit(&mut self) {
        let Some(&idx) = self.work.filtered.get(self.selected as usize) else {
            self.session.invalidate(Slot::Detail);
            self.session.invalidate(Slot::CommitInfo);
            self.work.headers.clear();
            self.work.clear_patch();
            self.work.selected_commit = None;
            if let Some(inspector) = &self.work.inspector {
                inspector.clear();
            }
            if let Some(title) = &self.work.title {
                title.setStringValue(ns_string!("Select a commit"));
                title.setToolTip(None);
            }
            if let Some(sub) = &self.work.subtitle {
                sub.setStringValue(ns_string!(""));
                sub.setToolTip(None);
            }
            if let Some(detail) = &self.detail {
                text_lines(detail, "");
            }
            return;
        };
        self.work.unavailable_commit = None;
        let c = &self.work.history_data[idx];
        if self.work.selected_commit.as_ref() != Some(&c.id) {
            self.work.parent = 0;
        }
        self.work.selected_commit = Some(c.id.clone());
        self.work.parent %= c.parents.len().max(1);
        if let Some(inspector) = &self.work.inspector {
            inspector.body.setString(ns_string!("Loading commit…"));
            inspector.hash.setHidden(false);
            inspector.hash.setTitle(&ns(&format!(
                "  {}",
                &c.id.full()[..c.abbreviation_len.min(c.id.full().len())]
            )));
            inspector.hash.setToolTip(Some(&ns(c.id.full())));
            inspector
                .hash
                .setAccessibilityLabel(Some(&ns(&format!("Copy commit ID {}", c.id.full()))));
            inspector.files.setEnabled(self.history_target().is_some());
            if let Some(repo) = &self.checkout {
                self.session
                    .request(Query::CommitInfo(repo.clone(), c.id.clone()))
            }
        }
        self.request_parent_patch(idx);
    }
    pub(super) fn compare_parent(&mut self, index: usize) {
        let Some(c) = self.history_target() else {
            return;
        };
        if c.parents.len() < 2 || self.work.selected_commit.as_ref() != Some(&c.id) {
            return;
        }
        let next = index % c.parents.len();
        if self.work.parent == next {
            return;
        }
        let row = self.files.as_ref().unwrap().table.selectedRow();
        let idx = self.work.filtered[row as usize];
        self.work.parent = next;
        self.request_parent_patch(idx);
    }
    fn request_parent_patch(&mut self, idx: usize) {
        let c = &self.work.history_data[idx];
        if let Some(inspector) = &self.work.inspector {
            inspector.bind_parent(c, self.work.parent, self.allowed(PARENT));
            inspector.stats.setStringValue(ns_string!("Loading patch…"));
        }
        let parent = c.parents.get(self.work.parent).cloned();
        let title = c.subject.clone();
        let sub = format!("{}    ·    {}", c.author, c.date);
        self.request_patch(
            Comparison::Commit {
                target: c.id.clone(),
                parent,
            },
            &title,
            &sub,
        )
    }
    pub fn request_patch(&mut self, comparison: Comparison, title: &str, subtitle: &str) {
        self.work.title.as_ref().unwrap().setStringValue(&ns(title));
        self.work
            .title
            .as_ref()
            .unwrap()
            .setToolTip(Some(&ns(title)));
        self.work.subtitle_text = subtitle.to_owned();
        self.work
            .subtitle
            .as_ref()
            .unwrap()
            .setToolTip(Some(&ns(subtitle)));
        self.work
            .subtitle
            .as_ref()
            .unwrap()
            .setStringValue(&ns(subtitle));
        self.work.headers.clear();
        self.work.clear_patch();
        if let Some(other) = &self.work.other {
            other.setString(ns_string!(""))
        }
        if let Some(stats) = &self.work.stats {
            stats.setStringValue(ns_string!(""))
        }
        text_lines(self.detail.as_ref().unwrap(), "Loading…");
        let repo = self.snapshot.as_ref().unwrap().repo.clone();
        self.session.request(if self.work.history {
            Query::HistoryPatch(repo, comparison)
        } else {
            Query::Patch(
                repo,
                comparison,
                if self.work.review {
                    Default::default()
                } else {
                    self.work.options
                },
            )
        })
    }
    pub fn selection_changed(&mut self) {
        // A completed write retires the old snapshot before Git delivers its
        // successor. Queued table events must not issue reads for the old view.
        // Until then reading goes on, also during a long fetch.
        if self.snapshot.is_none() || self.stale_banner.is_some() {
            return;
        }
        if let (Some(a), Some(b)) = (&self.detail, &self.work.other)
            && let (Some(left), Some(right)) = (a.enclosingScrollView(), b.enclosingScrollView())
        {
            let (l, r) = (left.contentView(), right.contentView());
            let (pa, pb) = (l.bounds().origin, r.bounds().origin);
            if (pa.y - pb.y).abs() > 0.5 {
                if (pa.y - self.work.sync_y).abs() > 0.5 {
                    r.scrollToPoint(NSPoint::new(pb.x, pa.y));
                    self.work.sync_y = pa.y;
                } else {
                    l.scrollToPoint(NSPoint::new(pa.x, pb.y));
                    self.work.sync_y = pb.y;
                }
            }
        }
        self.layout_hunks();
        self.pin_review_path();
        self.describe_diff_line();
        self.announce_marks();
        let marks = self.detail.as_deref().and_then(gutter::count);
        if let Some(hint) = &self.work.mark_hint {
            let text = if marks.is_some() {
                ns_string!("Space toggles · Esc clears")
            } else if self.detail.as_deref().is_some_and(gutter::available) {
                ns_string!("Space or ⌘-click to mark")
            } else {
                ns_string!("")
            };
            if &*hint.stringValue() != text {
                hint.setStringValue(text);
            }
        }
        let selected_count = self.detail.as_deref().map_or(0, gutter::selection_count);
        for (i, b) in self.work.compose.buttons.iter().enumerate() {
            let Some(p) = &self.work.patch else {
                b.setEnabled(false);
                continue;
            };
            if let Comparison::Change(c) = &p.comparison {
                if i == 1 {
                    if marks.is_some() {
                        b.setTag(gutter::CLEAR_MARKS);
                        b.setTitle(ns_string!("Clear Marks"));
                        b.setEnabled(true);
                        continue;
                    }
                    b.setTag(HUNK);
                }
                if i == 0 {
                    b.setTag(if c.side == Side::Conflict {
                        RESOLVE
                    } else {
                        FILE
                    })
                }
                if c.side == Side::Conflict {
                    b.setTitle(&ns(["Resolve…", "Stage Hunk", "Stage Lines"][i]));
                    b.setEnabled(i == 0 && self.allowed(RESOLVE));
                    continue;
                }
                let verb = if c.side == Side::Staged {
                    "Unstage"
                } else {
                    "Stage"
                };
                let label = if i == 2 && selected_count > 0 {
                    format!(
                        "{verb} {selected_count} {}",
                        if selected_count == 1 { "Line" } else { "Lines" }
                    )
                } else if i == 0
                    && let Some(files) = &self.files
                    && files.table.numberOfSelectedRows() > 1
                {
                    format!("{verb} {} Files", files.table.numberOfSelectedRows())
                } else {
                    format!("{verb} {}", ["File", "Hunk", "Lines"][i])
                };
                b.setTitle(&ns(&label));
                b.setEnabled(match i {
                    0 => p.disk.is_some() && self.allowed(FILE),
                    1 => self.allowed(HUNK),
                    _ => selected_count > 0 && self.allowed(LINES),
                });
            }
        }
        // Another scope builds the whole view again. A commit still needs the
        // composer that holds its message.
        let writing = self.session.pending(Slot::Write);
        if let Some(refs) = &self.work.refs
            && writing
            && refs.table.selectedRow() != self.work.last_ref
        {
            // Never mark a branch whose history is not the one on screen.
            if self.work.last_ref < 0 {
                // SAFETY: AppKit accepts nil as the sender of deselectAll:.
                unsafe { refs.table.deselectAll(None) };
            } else {
                refs.select(self.work.last_ref as usize);
            }
        } else if let Some(refs) = &self.work.refs {
            let row = refs.table.selectedRow();
            if row != self.work.last_ref {
                self.work.last_ref = row;
                if let Some(r) = self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.refs.get((*self.work.chrome.indices.get(row as usize)?)?))
                {
                    if let Some(state) = self.snapshot.clone() {
                        self.open_scope(Scope::Named(r.name.clone()), state);
                    }
                    return;
                }
            }
        }
        if self.work.history
            && self
                .work
                .search_at
                .is_some_and(|time| time.elapsed().as_millis() >= 300)
        {
            self.work.search_at = None;
            self.load_history();
        }
        if let Some(filter) = &self.work.filter {
            let query = filter.stringValue().to_string();
            self.work.sampled.clone_from(&query);
            if query != self.work.query {
                self.work.query = query;
                self.work.restore_history = None;
                self.work.unavailable_commit = None;
                if self.work.history {
                    self.session.invalidate(Slot::History);
                    self.work.cursor = 0;
                    self.work.finished = false;
                    self.work.listed = None;
                    self.work.history_data.clear();
                    self.work.headers.clear();
                    self.work.clear_patch();
                    self.work.selected_commit = None;
                    if let Some(more) = &self.work.more {
                        more.setEnabled(false);
                    }
                    self.work.search_at = Some(std::time::Instant::now());
                    self.filter_history();
                    self.work
                        .title
                        .as_ref()
                        .unwrap()
                        .setStringValue(ns_string!("Searching history…"));
                } else {
                    self.filter_files()
                }
            }
        }
        let Some(files) = &self.files else { return };
        let i = files.table.selectedRow();
        if let Some(inspector) = &self.work.inspector {
            inspector.compare.setEnabled(self.allowed(COMPARE));
            inspector.files.setEnabled(self.history_target().is_some());
            inspector.enable_parent(self.allowed(PARENT));
            inspector.align_columns(&files.table);
        }
        if i == self.selected {
            return;
        }
        self.selected = i;
        file_sections::reveal(&files.table, i);
        if let Some(issue) = self.work.file_issue.take()
            && self.status.stringValue().to_string() == issue
        {
            self.status_summary();
        }
        if self.work.history {
            self.request_commit();
            return;
        }
        if self.work.review {
            if let Some(Some(c)) = self.work.rows.get(i as usize) {
                if c.side != Side::Staged {
                    self.tell(&ns(&format!("{}    ·    These working tree edits are excluded. Only the staged version is committed.",c.path.display())));
                } else if let (Some(_), Some(editor)) = (&self.work.patch, &self.detail) {
                    self.status_summary();
                    if let Some((start, _)) = self
                        .work
                        .document
                        .files
                        .iter()
                        .find(|(_, path)| path.as_ref() == Some(&c.path))
                    {
                        let cursor = NSRange::new(*start, 0);
                        editor.setSelectedRange(cursor);
                        editor.scrollRangeToVisible(cursor);
                        // A freshly replaced text storage can leave the caret at
                        // EOF. Publish the actual file jump in this same tick.
                        self.pin_review_path();
                    }
                } else {
                    self.selected = -1;
                }
            }
            return;
        }
        if let Some(Some(c)) = self.work.rows.get(i as usize).cloned() {
            let subtitle = match c.side {
                Side::Conflict => "Conflict    ·    Unmerged index entries",
                Side::Staged => "Staged    ·    HEAD → Index",
                Side::Unstaged => "Unstaged    ·    Index → Working tree",
            };
            let subtitle = if let Some(reason) = self
                .snapshot
                .as_ref()
                .and_then(|s| s.features.stage_limit(&c, false))
            {
                reason
            } else if self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.features.large_files.contains(&c.path))
            {
                "Git LFS · Whole file only · Use git lfs pull externally to download assets"
            } else {
                subtitle
            };
            let name = c.path.display();
            let mixed = self.snapshot.as_ref().is_some_and(|s| {
                s.status
                    .changes
                    .iter()
                    .any(|other| other.side != c.side && other.path == c.path)
            });
            // The alternate-side action and keyboard hint share one footer slot.
            if let Some(hint) = &self.work.mark_hint {
                hint.setHidden(mixed);
            }
            if let Some(b) = &self.work.chrome.mixed {
                b.setHidden(!mixed);
                b.setTitle(if c.side == Side::Staged {
                    ns_string!("View remaining edits")
                } else {
                    ns_string!("View staged diff")
                })
            }
            let subtitle = if mixed {
                format!(
                    "{subtitle}    ·    Also {}",
                    if c.side == Side::Staged {
                        "unstaged"
                    } else {
                        "staged"
                    }
                )
            } else {
                subtitle.to_owned()
            };
            let options = self.work.options;
            let subtitle = if options != Default::default() {
                format!(
                    "{} · {}{} · Whole file only",
                    if c.side == Side::Staged {
                        "Staged"
                    } else {
                        "Unstaged"
                    },
                    if options.expanded { "30 lines " } else { "" },
                    if options.ignore_space {
                        "Ignoring whitespace"
                    } else {
                        "context"
                    }
                )
            } else {
                subtitle
            };
            self.work.current = Some(c.clone());
            self.request_patch(Comparison::Change(c), &name, &subtitle);
        }
    }
}
