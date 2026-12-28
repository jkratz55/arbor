//! Workspace navigation and adaptive colors. Keep every command on the same
//! responder chain as its menu and palette equivalent.
use super::*;
use arbor_domain::{Head, Operation, display_bytes};
use std::ptr::NonNull;

pub const SIDEBAR: isize = 140;
pub const LOCAL_REFS: isize = 141;
pub const REMOTE_REFS: isize = 142;
pub const TAG_REFS: isize = 143;
pub const NEW_TAB: isize = 144;
pub const WIDER: isize = 145;
pub const NARROWER: isize = 146;
pub const RESET_DIVIDER: isize = 147;

pub fn adaptive(light: u32, dark: u32) -> Retained<NSColor> {
    let provider = block2::RcBlock::new(move |look: NonNull<NSAppearance>| {
        // SAFETY: AppKit supplies its own borrowed, non-null appearance to
        // the provider. The block captures only integer sRGB constants.
        let name = unsafe { look.as_ref() }.name().to_string();
        let v = if name.contains("Dark") { dark } else { light };
        let channel = |n: u32| ((v >> n) & 255) as f64 / 255.;
        let color =
            NSColor::colorWithSRGBRed_green_blue_alpha(channel(16), channel(8), channel(0), 1.);
        NonNull::new(Retained::autorelease_ptr(color)).unwrap()
    });
    // SAFETY: AppKit copies the escaping provider, which always produces a
    // valid autoreleased NSColor (+0) and never retains the source appearance.
    unsafe { NSColor::colorWithName_dynamicProvider(None, &provider) }
}

pub fn rail_color() -> Retained<NSColor> {
    adaptive(0xeef3f4, 0x202a30)
}
pub fn bar_color() -> Retained<NSColor> {
    adaptive(0xf6f8f9, 0x222d33)
}
pub fn canvas_color() -> Retained<NSColor> {
    adaptive(0xffffff, 0x1a2329)
}
pub fn selected_color() -> Retained<NSColor> {
    adaptive(0xdaf0e9, 0x183f3b)
}
pub fn insert_color() -> Retained<NSColor> {
    adaptive(0x15613d, 0x81d8a4)
}
pub fn remove_color() -> Retained<NSColor> {
    adaptive(0xa13836, 0xff9e98)
}
pub fn action_color() -> Retained<NSColor> {
    adaptive(0x106558, 0x79d8be)
}
pub fn secondary_color() -> Retained<NSColor> {
    adaptive(0x526773, 0xa7b9c1)
}

pub fn tint(
    parent: &NSView,
    frame: NSRect,
    mask: Mask,
    color: &NSColor,
    radius: f64,
) -> Retained<NSBox> {
    let bg = NSBox::new(mt());
    bg.setBoxType(NSBoxType::Custom);
    bg.setBorderWidth(0.);
    bg.setFillColor(color);
    bg.setCornerRadius(radius);
    place(parent, &bg, frame, mask);
    bg
}

fn tool(
    parent: &NSView,
    frame: NSRect,
    mask: Mask,
    tag: isize,
    name: &str,
    icon: &str,
    text: &str,
) -> Retained<NSButton> {
    let b = button(parent, text, frame, mask, tag);
    b.setBordered(false);
    b.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    b.setAccessibilityLabel(Some(&ns(name)));
    b.setToolTip(Some(&ns(name)));
    b.setFont(Some(&NSFont::systemFontOfSize_weight(14., 0.18)));
    if !icon.is_empty() {
        symbol(&b, icon)
    }
    b
}

pub const SIDEBAR_WIDER: isize = 154;
pub const SIDEBAR_NARROWER: isize = 155;
pub const SIDEBAR_RESET: isize = 156;

fn metrics(view: &NSSplitView, sidebar: bool) -> (f64, f64, f64, f64) {
    let size = view.bounds().size;
    let pane = view.subviews().objectAtIndex(0).frame().size;
    if sidebar {
        (
            pane.width,
            180.,
            (size.width - 702.).clamp(180., 320.),
            215.,
        )
    } else if view.isVertical() {
        (
            pane.width,
            260.,
            (size.width - 441.).clamp(260., 480.),
            305.,
        )
    } else {
        (
            pane.height,
            175.,
            (size.height - 181.).max(175.),
            (size.height * 0.64).round(),
        )
    }
}

fn resize(split: &NSSplitView, sidebar: bool, tag: isize) {
    let (now, min, max, default) = metrics(split, sidebar);
    let next = match tag {
        WIDER | SIDEBAR_WIDER => now + 8.,
        NARROWER | SIDEBAR_NARROWER => now - 8.,
        RESET_DIVIDER | SIDEBAR_RESET => default,
        _ => now,
    }
    .clamp(min, max);
    if (now - next).abs() > 0.5 {
        split.setPosition_ofDividerAtIndex(next, 0);
    }
}

define_class!(
    // SAFETY: AppKit uses this split view and its weak delegate on the main thread.
    #[unsafe(super=NSSplitView)]
    #[thread_kind=MainThreadOnly]
    #[ivars=bool]
    struct Pane;
    unsafe impl NSObjectProtocol for Pane {}
    unsafe impl NSSplitViewDelegate for Pane {
        #[unsafe(method(splitView:constrainMinCoordinate:ofSubviewAt:))]
        fn min(&self, view: &NSSplitView, min: f64, _: isize) -> f64 {
            min.max(metrics(view,*self.ivars()).1)
        }
        #[unsafe(method(splitView:constrainMaxCoordinate:ofSubviewAt:))]
        fn max(&self, view: &NSSplitView, max: f64, _: isize) -> f64 {
            max.min(metrics(view,*self.ivars()).2)
        }
        #[unsafe(method(splitView:shouldAdjustSizeOfSubview:))]
        fn adjust(&self, view: &NSSplitView, subview: &NSView) -> bool {
            !view.isVertical() || view.subviews().firstObject().as_deref() != Some(subview)
        }
    }
    impl Pane {
        #[unsafe(method(mouseDown:))]
        fn down(&self,event:&NSEvent) {
            if event.clickCount()==2 {
                resize(self,*self.ivars(),RESET_DIVIDER);
            } else {
                // SAFETY: forward the original divider event to NSSplitView.
                unsafe {let _:()=msg_send![super(self),mouseDown:event];}
            }
        }
    }
);

pub fn panes(frame: NSRect, sidebar: bool, vertical: bool) -> Retained<NSSplitView> {
    let this = Pane::alloc(mt()).set_ivars(sidebar);
    // SAFETY: designated AppKit initializer. The delegate is a weak self reference.
    let split: Retained<Pane> = unsafe { msg_send![super(this),initWithFrame:frame] };
    split.setVertical(vertical);
    split.setDividerStyle(NSSplitViewDividerStyle::Thin);
    split.setAutoresizingMask(WIDE | TALL);
    split.setDelegate(Some(ProtocolObject::from_ref(&*split)));
    Retained::into_super(split)
}

#[derive(Default)]
pub struct Chrome {
    pub outer: Option<Retained<NSSplitView>>,
    pub sidebar: Option<bool>,
    pub folded: [bool; 3],
    pub indices: Vec<Option<usize>>,
    pub split: Option<Retained<NSSplitView>>,
    pub fetch: Option<std::time::Instant>,
    pub age: Option<Retained<NSTextField>>,
    pub mixed: Option<Retained<NSButton>>,
    pub back: Option<Retained<NSButton>>,
    pub forward: Option<Retained<NSButton>>,
}

impl Window {
    pub fn chrome_command(&mut self, tag: isize) {
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        match tag {
            SIDEBAR => {
                self.capture_anchor();
                self.work.chrome.sidebar = Some(self.work.compact);
                self.show_changes(s)
            }
            LOCAL_REFS..=TAG_REFS => {
                let ix = (tag - LOCAL_REFS) as usize;
                self.work.chrome.folded[ix] = !self.work.chrome.folded[ix];
                self.group_refs(&s);
            }
            NARROWER | WIDER | RESET_DIVIDER => {
                if let Some(split) = &self.work.chrome.split {
                    resize(split, false, tag);
                }
            }
            SIDEBAR_NARROWER | SIDEBAR_WIDER | SIDEBAR_RESET => {
                if let Some(split) = &self.work.chrome.outer {
                    resize(split, true, tag);
                }
            }
            _ => {}
        }
    }

    pub(super) fn update_comparison_mode(&self, enough: bool) {
        let Some(mode) = &self.work.comparison_mode else {
            return;
        };
        let active = isize::from(self.work.split && enough);
        if mode.selectedSegment() != active {
            mode.setSelectedSegment(active);
        }
        if mode.isEnabledForSegment(1) != enough {
            mode.setEnabled_forSegment(enough, 1);
            let hint=(!enough).then(||if self.work.split{
                ns_string!("Split resumes when the diff reaches 640 points. Choose Unified to keep this layout.")
            }else{
                ns_string!("Widen the diff to 640 points to enable Split.")
            });
            mode.setToolTip(hint);
            mode.setAccessibilityHelp(hint);
        }
    }

    pub fn layout_changed(&self) -> bool {
        if let Some(outer) = &self.work.chrome.outer {
            resize(outer, true, 0)
        }
        let Some(split) = &self.work.chrome.split else {
            return false;
        };
        resize(split, false, 0);
        let enough = split.subviews().objectAtIndex(1).frame().size.width >= 640.;
        self.update_comparison_mode(enough);
        !self.work.history
            && !self.work.review
            && self.work.split
            && self.work.other.is_some() != enough
    }

    pub fn chrome(&mut self, v: &NSView, s: &Snapshot, name: &str, branch: &str) -> f64 {
        let size = v.bounds().size;
        let (w, h) = (size.width, size.height);
        let small = w < 1150.;
        let bare = s.repo.bare;
        let idle = s.operation == Operation::Idle;
        let clean = s.status.clean();
        let history = self.work.history;
        let compact = !self.work.chrome.sidebar.unwrap_or(!small);
        self.work.compact = compact;
        let previous = self
            .work
            .chrome
            .outer
            .take()
            .map_or(215., |view| metrics(&view, true).0);
        let sidebar = if compact {
            0.
        } else {
            previous.clamp(180., (w - 702.).clamp(180., 320.))
        };
        let start = if small || compact { 132. } else { 222. };
        tint(v, rect(0., h - 60., w, 60.), TOP | WIDE, &bar_color(), 0.);
        tint(v, rect(0., 0., w, 32.), WIDE, &bar_color(), 0.);
        if !small && !compact {
            tint(v, rect(0., h - 60., sidebar, 60.), TOP, &rail_color(), 0.);
        }
        tool(
            v,
            rect(start - 48., h - 48., 36., 35.),
            TOP,
            SIDEBAR,
            if compact {
                "Show sidebar"
            } else {
                "Hide sidebar"
            },
            "sidebar.left",
            "",
        );
        self.work.chrome.back = Some(tool(
            v,
            rect(start, h - 48., 30., 35.),
            TOP,
            BACK,
            "Back",
            "chevron.left",
            "",
        ));
        self.work.chrome.forward = Some(tool(
            v,
            rect(start + 30., h - 48., 30., 35.),
            TOP,
            FORWARD,
            "Forward",
            "chevron.right",
            "",
        ));
        self.work
            .chrome
            .back
            .as_ref()
            .unwrap()
            .setEnabled(!self.work.back.is_empty());
        self.work
            .chrome
            .forward
            .as_ref()
            .unwrap()
            .setEnabled(!self.work.forward.is_empty());

        let repo_w = if small { 110. } else { 134. };
        let repo = tool(
            v,
            rect(start + 66., h - 48., repo_w, 35.),
            TOP,
            LIBRARY,
            &format!("Repositories · {name}"),
            "books.vertical",
            &format!("  {name}  ﹀"),
        );
        repo.setFont(Some(&NSFont::systemFontOfSize_weight(15., 0.35)));
        repo.setAlignment(NSTextAlignment::Left);
        let bx = start + repo_w + 72.;
        let branch_w = if small { 138. } else { 166. };
        let title = if matches!(s.status.head, Some(Head::Unborn(_))) {
            format!("Initial · {branch}")
        } else {
            branch.to_owned()
        };
        let switch = tool(
            v,
            rect(bx, h - 48., branch_w, 35.),
            TOP,
            SWITCH,
            &format!("Switch branch · {title}"),
            "arrow.triangle.branch",
            &format!("  {title}  ﹀"),
        );
        switch.setAlignment(NSTextAlignment::Left);
        switch.setEnabled(!bare && idle && clean);
        if !clean {
            switch.setToolTip(Some(ns_string!(
                "Commit or stash changes before switching branches."
            )))
        }
        let missing = s.operation == Operation::MissingIndex;
        let tracking = if missing {
            "Index missing".into()
        } else if !idle {
            format!("{:?} paused", s.operation)
        } else if let Some((a, b)) = s.status.divergence {
            format!("↑ {a}    ↓ {b}")
        } else if bare {
            String::new()
        } else if s.status.upstream.is_none() {
            "No upstream".into()
        } else {
            "↑ —    ↓ —".into()
        };
        let full = if let Some((a, b)) = s.status.divergence {
            format!(
                "{a} ahead, {b} behind {}",
                display_bytes(s.status.upstream.as_deref().unwrap_or_default())
            )
        } else {
            tracking.clone()
        };
        let frame = rect(
            bx + branch_w + 5.,
            h - 42.,
            if small { 100. } else { 127. },
            22.,
        );
        if idle {
            let info = label(v, &tracking, frame, TOP, 13., false);
            info.setTextColor(Some(&secondary_color()));
            info.setToolTip(Some(&ns(&full)));
            info.setAccessibilityLabel(Some(&ns(&full)));
        } else {
            let progress = s
                .sequence_step
                .filter(|_| !missing)
                .map_or(tracking, |(i, n)| format!("{:?}  {i} / {n}", s.operation));
            let state = button(v, &progress, frame, TOP, OPERATION_INFO);
            state.setBordered(false);
            state.setContentTintColor(Some(&action_color()));
            state.setToolTip(Some(&ns(if missing {
                Operation::MISSING_INDEX_REASON
            } else {
                "Inspect the active Git operation"
            })));
            state.setAccessibilityLabel(Some(&ns(&format!("Inspect {progress}"))));
        }
        let unknown = s.status.untracked_unknown;
        let mut end = w - 10.;
        let mut add =
            |tag, title: &str, icon: &str, width: f64, show: bool, enabled: bool, help: &str| {
                end -= width;
                let text = if show {
                    format!("  {title}")
                } else {
                    String::new()
                };
                let b = tool(
                    v,
                    rect(end, h - 48., width, 35.),
                    RIGHT | TOP,
                    tag,
                    title,
                    icon,
                    &text,
                );
                b.setEnabled(enabled);
                if !enabled && !help.is_empty() {
                    b.setToolTip(Some(&ns(help)))
                }
            };
        add(
            PALETTE,
            "Command palette",
            "ellipsis.circle",
            37.,
            false,
            true,
            "",
        );
        add(
            FIND,
            "Find",
            "magnifyingglass",
            if small { 36. } else { 70. },
            !small,
            !self.work.review && (!missing || history),
            if missing {
                Operation::MISSING_INDEX_REASON
            } else {
                "Review includes every staged file."
            },
        );
        add(REFRESH, "Refresh", "arrow.clockwise", 38., false, true, "");
        if small {
            if history {
                add(
                    CHANGES,
                    "Changes",
                    "doc.text",
                    38.,
                    false,
                    !bare,
                    "History only",
                )
            } else {
                add(HISTORY, "History", "clock", 38., false, true, "")
            }
        }
        if matches!(
            s.operation,
            Operation::Merge | Operation::Rebase | Operation::Revert | Operation::CherryPick
        ) {
            add(
                ABORT,
                "Abort",
                "xmark.circle",
                80.,
                true,
                !unknown,
                arbor_domain::Status::UNTRACKED_UNKNOWN,
            );
            if matches!(s.operation, Operation::Rebase | Operation::CherryPick) {
                add(
                    SKIP,
                    "Skip",
                    "forward.end",
                    68.,
                    true,
                    s.skip_allowed(),
                    "Inspect the active operation to check this stop.",
                )
            }
            add(
                CONTINUE,
                "Continue",
                "play",
                100.,
                true,
                s.continue_allowed(),
                s.rebase_stop
                    .as_ref()
                    .and_then(|r| r.blocked)
                    .unwrap_or_else(|| s.continue_issue()),
            );
        } else if !bare && !missing {
            if !small {
                add(
                    SAVE_STASH,
                    "Stash",
                    "archivebox",
                    82.,
                    true,
                    !clean && !unknown && idle && s.features.stash_save_limit().is_none(),
                    if unknown {
                        arbor_domain::Status::UNTRACKED_UNKNOWN
                    } else {
                        s.features
                            .stash_save_limit()
                            .unwrap_or("No local changes available to stash.")
                    },
                )
            }
            let publish = s.status.upstream.is_none();
            add(
                if publish { PUBLISH } else { PUSH },
                if publish { "Publish" } else { "Push" },
                "arrow.up",
                if publish { 89. } else { 75. },
                true,
                idle && matches!(s.status.head, Some(Head::Attached(..))),
                "Select a local branch with commits first.",
            );
            add(
                PULL,
                "Pull",
                "arrow.down",
                if small { 37. } else { 68. },
                !small,
                idle && clean && !publish,
                if unknown {
                    arbor_domain::Status::UNTRACKED_UNKNOWN
                } else {
                    "Pull requires a clean branch with an upstream."
                },
            );
            add(
                FETCH,
                "Fetch",
                "arrow.triangle.2.circlepath",
                if small { 37. } else { 84. },
                !small,
                idle,
                "Finish the current operation first.",
            );
        }
        self.work.chrome.age = Some(label(
            v,
            "",
            rect(w - 204., 5., 186., 22.),
            RIGHT,
            12.,
            false,
        ));
        let age = self.work.chrome.age.as_ref().unwrap();
        age.setTextColor(Some(&secondary_color()));
        age.setAlignment(NSTextAlignment::Right);
        self.fetch_age();
        if compact {
            self.work.refs = None;
            return 0.;
        }
        let rh = h - 92.;
        let outer = panes(rect(0., 32., w, rh), true, true);
        v.addSubview(&outer);
        let rail = view(rect(0., 0., sidebar, rh));
        outer.addSubview(&rail);
        self.work.chrome.outer = Some(outer);
        fill(&rail, &rail_color());
        for (idx, (tag, title, icon)) in [
            (CHANGES, "Changes", "doc.text"),
            (HISTORY, "History", "clock"),
            (TREES, "Worktrees", "rectangle.on.rectangle"),
            (ACTIVITY, "Activity", "clock.arrow.circlepath"),
            (STASHES, "Stashes", "archivebox"),
        ]
        .into_iter()
        .enumerate()
        {
            let y = rh - 45. - idx as f64 * 37.;
            let active = tag == if history { HISTORY } else { CHANGES };
            if active {
                tint(
                    &rail,
                    rect(9., y, sidebar - 18., 34.),
                    TOP | WIDE,
                    &selected_color(),
                    8.,
                );
            }
            let b = tool(
                &rail,
                rect(17., y, sidebar - 34., 34.),
                TOP | WIDE,
                tag,
                title,
                icon,
                &format!("  {title}"),
            );
            b.setAlignment(NSTextAlignment::Left);
            b.setEnabled(!bare || matches!(tag, HISTORY | ACTIVITY));
            if active {
                b.setContentTintColor(Some(&action_color()));
                b.setFont(Some(&NSFont::systemFontOfSize_weight(14., 0.35)))
            }
            let count = match tag {
                CHANGES if !bare && !missing => Some(s.status.paths()),
                STASHES if !bare => Some(s.status.stashes),
                _ => None,
            };
            if let Some(count) = count {
                let num = label(
                    &rail,
                    &count.to_string(),
                    rect(sidebar - 74., y + 6., 50., 20.),
                    TOP | RIGHT,
                    13.,
                    true,
                );
                num.setAlignment(NSTextAlignment::Right);
                let color = if active {
                    action_color()
                } else {
                    secondary_color()
                };
                num.setTextColor(Some(&color));
                b.setAccessibilityLabel(Some(&ns(&format!("{title}, {count}"))));
            }
        }
        let refs = List::new(
            &rail,
            rect(3., 75., sidebar - 6., rh - 278.),
            TALL | WIDE,
            "Branches, remotes and tags",
        );
        refs.table.setRowHeight(34.);
        refs.table.setBackgroundColor(&rail_color());
        self.work.refs = Some(refs);
        self.group_refs(s);
        let identity = if bare {
            "Git Settings"
        } else {
            s.identity
                .as_ref()
                .map_or("Set Git identity", |v| v.author.as_str())
        };
        let author = identity.split_once(" <").map_or(identity, |(n, _)| n);
        tint(
            &rail,
            rect(13., 12., sidebar - 26., 54.),
            WIDE,
            &bar_color(),
            9.,
        );
        let user = tool(
            &rail,
            rect(20., 23., sidebar - 40., 33.),
            WIDE,
            SETTINGS,
            &if bare {
                "Inspect Git settings".into()
            } else {
                format!("Git settings · {identity}")
            },
            if bare {
                "gearshape"
            } else {
                "person.crop.circle"
            },
            &format!("   {author}"),
        );
        user.setAlignment(NSTextAlignment::Left);
        sidebar + 1.
    }

    pub fn fetch_age(&self) {
        if let (Some(field), Some(at)) = (&self.work.chrome.age, self.work.chrome.fetch) {
            let minutes = at.elapsed().as_secs() / 60;
            let text = match minutes {
                0 => "Fetched just now".to_owned(),
                1..60 => format!("Fetched {minutes} min ago"),
                _ => format!("Fetched {} h ago", minutes / 60),
            };
            if field.stringValue().to_string() != text {
                field.setStringValue(&ns(&text))
            }
        }
    }

    fn group_refs(&mut self, s: &Snapshot) {
        let Some(list) = &self.work.refs else { return };
        let mut titles = Vec::new();
        let mut indices = Vec::new();
        for (i, (name, prefix, icon, action)) in [
            ("Branches", "refs/heads/", "arrow.triangle.branch", BRANCH),
            ("Remotes", "refs/remotes/", "network", REMOTES),
            ("Tags", "refs/tags/", "tag", TAGS),
        ]
        .into_iter()
        .enumerate()
        {
            let group = s
                .refs
                .iter()
                .enumerate()
                .filter_map(|(index, r)| Some((index, r.name.strip_prefix(prefix.as_bytes())?)))
                .collect::<Vec<_>>();
            let closed = self.work.chrome.folded[i];
            titles.push(Row::Group {
                title: format!("{name}   {}", group.len()),
                toggle: Some(([LOCAL_REFS, REMOTE_REFS, TAG_REFS][i], closed)),
                action: (!s.repo.bare && s.operation == Operation::Idle)
                    .then(|| (action, "+".into())),
            });
            indices.push(None);
            if closed {
                continue;
            }
            for (index, raw) in group {
                let checked =
                    i == 0 && matches!(&s.status.head,Some(Head::Attached(n,_)) if n==raw);
                titles.push(Row::Reference {
                    title: display_bytes(raw),
                    icon,
                    checked,
                });
                indices.push(Some(index));
            }
        }
        self.work.chrome.indices = indices;
        self.work.last_ref = -1;
        // SAFETY: nil is the standard optional action sender.
        unsafe { list.table.deselectAll(None) };
        list.rows(titles);
        if self.work.history
            && let Scope::Named(name) = &self.work.scope
            && let Some(row) = self
                .work
                .chrome
                .indices
                .iter()
                .position(|index| index.is_some_and(|i| &s.refs[i].name == name))
        {
            list.select(row);
            self.work.last_ref = list.table.selectedRow();
        }
    }
}
