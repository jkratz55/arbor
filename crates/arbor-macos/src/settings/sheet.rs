//! Native settings sheet. The originating window owns it and the session
//! that reads repository configuration. An inactive tab never changes scope.
use super::*;
use arbor_app::Slot;
use std::os::unix::ffi::OsStrExt;

const GENERAL: isize = 300;
const GIT: isize = 301;
const TOOLS: isize = 302;
const PRIVACY: isize = 303;
const DONE: isize = 304;
const STYLE: isize = 305;
const SIZE: isize = 306;
const REOPEN: isize = 307;
const DRAFTS: isize = 308;
const TRUST: isize = 309;
const CLEAR: isize = 310;
const BACKUPS: isize = 311;
const EDITOR: isize = 312;
const MERGER: isize = 313;
const RELOAD: isize = 314;
const FIRST_SETTING: isize = 315;
const LAST_SETTING: isize = 319;
const PAGES: [(&str, &str); 4] = [
    ("General", "gearshape"),
    ("Git", "point.3.connected.trianglepath.dotted"),
    ("Tools", "hammer"),
    ("Privacy", "hand.raised"),
];
const SIZES: [isize; 4] = [12, 14, 16, 18];

fn style() -> isize {
    NSUserDefaults::standardUserDefaults()
        .integerForKey(ns_string!("ArborAppearance"))
        .clamp(0, 2)
}
pub(crate) fn is_preference(tag: isize) -> bool {
    (GENERAL..=LAST_SETTING).contains(&tag)
}

pub(crate) struct Preferences {
    pub(crate) window: Retained<NSWindow>,
    page: isize,
    drafts: Option<bool>,
    rows: Option<Vec<Bookmark>>,
    git: Option<(Arc<Snapshot>, Vec<Setting>)>,
    version: String,
    message: String,
    resize: bool,
    controls: Vec<Retained<NSControl>>,
}

impl Preferences {
    fn new(git: bool) -> Self {
        // SAFETY: Rust retains the sheet until endSheet. AppKit owns the
        // presentation animation and must not release our retained reference.
        let window = unsafe {
            let sheet = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mt()),
                rect(0., 0., 756., 482.),
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            );
            sheet.setReleasedWhenClosed(false);
            sheet
        };
        window.setTitle(ns_string!("Arbor Settings"));
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        Self {
            window,
            page: if git { GIT } else { GENERAL },
            drafts: None,
            rows: None,
            git: None,
            version: "Checking Git…".into(),
            message: String::new(),
            resize: false,
            controls: vec![],
        }
    }
    fn action(
        &mut self,
        parent: &NSView,
        title: &str,
        y: f64,
        tag: isize,
        enabled: bool,
        help: &str,
    ) {
        let b = button(parent, title, rect(598., y, 132., 34.), FIXED, tag);
        b.setEnabled(enabled);
        b.setAccessibilityLabel(Some(&ns(help)));
        b.setToolTip(Some(&ns(help)));
        self.controls.push(b.into_super());
    }
    fn segments(
        &mut self,
        parent: &NSView,
        tag: isize,
        heading: &str,
        y: f64,
        values: &[&str],
        selected: isize,
    ) {
        let c = NSSegmentedControl::new(mt());
        c.setSegmentCount(values.len() as isize);
        for (i, value) in values.iter().enumerate() {
            c.setLabel_forSegment(&ns(value), i as isize);
            c.setWidth_forSegment(246. / values.len() as f64, i as isize);
        }
        c.setSelectedSegment(selected);
        c.setTag(tag);
        c.setAccessibilityLabel(Some(&ns(heading)));
        // SAFETY: the app delegate handles one NSControl sender on the main thread.
        unsafe { c.setAction(Some(sel!(invoke:))) };
        place(parent, &c, rect(473., y, 260., 32.), FIXED);
        self.controls.push(c.into_super());
    }
    fn render(&mut self, repo: Option<&Checkout>, busy: bool) {
        let parent = view(rect(0., 0., 756., 482.));
        let v = &*parent;
        let focused = self
            .window
            .firstResponder()
            .and_then(|r| r.downcast_ref::<NSControl>().map(|c| c.tag()));
        self.controls.clear();
        fill(v, &canvas_color());
        tint(v, rect(0., 0., 174., 482.), FIXED, &rail_color(), 0.);
        label(v, "Settings", rect(22., 425., 144., 30.), FIXED, 21., true);
        for (i, (name, icon)) in PAGES.iter().enumerate() {
            let tag = GENERAL + i as isize;
            let selected = self.page == tag;
            let y = 371. - i as f64 * 44.;
            if selected {
                tint(v, rect(10., y, 154., 38.), FIXED, &selected_color(), 8.);
            }
            let b = button(v, name, rect(21., y, 137., 38.), FIXED, tag);
            b.setBordered(false);
            symbol(&b, icon);
            b.setAlignment(NSTextAlignment::Left);
            b.setEnabled(!busy);
            b.setAccessibilitySelected(selected);
            b.setFont(Some(&NSFont::systemFontOfSize_weight(
                14.,
                if selected { 0.4 } else { 0.12 },
            )));
            if selected {
                b.setContentTintColor(Some(&action_color()));
            }
            self.controls.push(b.into_super());
        }
        let hint = |text: &str, x, y, w| {
            let t = label(v, text, rect(x, y, w, 20.), FIXED, 12., false);
            t.setTextColor(Some(&secondary_color()));
            t.setToolTip(Some(&ns(text)));
        };
        hint(
            concat!("Arbor  ", env!("CARGO_PKG_VERSION")),
            22.,
            26.,
            140.,
        );
        let title = PAGES[(self.page - GENERAL) as usize].0;
        label(v, title, rect(201., 424., 524., 31.), FIXED, 21., true);
        let line = |name: &str, detail: &str, y| {
            let t = label(v, name, rect(202., y + 16., 385., 23.), FIXED, 14., true);
            t.setToolTip(Some(&ns(name)));
            hint(detail, 202., y - 4., 385.);
        };
        let rule = |y| {
            tint(
                v,
                rect(202., y, 527., 1.),
                FIXED,
                &NSColor::separatorColor(),
                0.,
            );
        };
        match self.page {
            GENERAL => {
                hint(
                    "Appearance and editor preferences apply across repositories.",
                    202.,
                    399.,
                    525.,
                );
                label(
                    v,
                    "Appearance",
                    rect(202., 342., 245., 24.),
                    FIXED,
                    14.,
                    true,
                );
                self.segments(
                    v,
                    STYLE,
                    "Appearance",
                    341.,
                    &["System", "Light", "Dark"],
                    style(),
                );
                rule(318.);
                label(
                    v,
                    "Code and editor text",
                    rect(202., 270., 245., 24.),
                    FIXED,
                    14.,
                    true,
                );
                self.segments(
                    v,
                    SIZE,
                    "Code and editor text",
                    269.,
                    &["12 pt", "14 pt", "16 pt", "18 pt"],
                    SIZES
                        .iter()
                        .position(|s| *s == code_size() as isize)
                        .unwrap_or(1) as isize,
                );
                tint(v, rect(202., 187., 527., 65.), FIXED, &bar_color(), 8.);
                for (y, text, color) in [
                    (217., "−  let timeout = 15;", remove_color()),
                    (190., "+  let timeout = 30;", insert_color()),
                ] {
                    let sample =
                        label(v, text, rect(220., y, 490., 26.), FIXED, code_size(), false);
                    sample.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
                        code_size(),
                        0.,
                    )));
                    sample.setTextColor(Some(&color));
                }
                rule(161.);
                line(
                    "Reopen trusted windows",
                    "Restore up to eight saved checkouts at launch.",
                    106.,
                );
                let on = library::reopen_enabled();
                self.action(
                    v,
                    if on { "Turn Off…" } else { "Turn On…" },
                    107.,
                    REOPEN,
                    true,
                    "Change trusted window restoration",
                );
                hint(
                    if on {
                        "On · Locations are stored in Mac preferences."
                    } else {
                        "Off · Start in Repositories when no path is given."
                    },
                    202.,
                    78.,
                    520.,
                );
            }
            GIT => {
                let read_only = repo.is_some_and(|r| r.bare);
                let path = repo
                    .map(|r| arbor_domain::display_bytes(r.root.canonical.as_os_str().as_bytes()))
                    .unwrap_or_else(|| {
                        "Open a trusted repository to inspect identity and signing.".into()
                    });
                let location = label(v, &path, rect(202., 399., 525., 21.), FIXED, 12., false);
                location.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
                location.setToolTip(Some(&ns(&path)));
                location.setTextColor(Some(&secondary_color()));
                line("/usr/bin/git", &self.version, 343.);
                self.action(
                    v,
                    "Check Again",
                    345.,
                    RELOAD,
                    !busy,
                    "Refresh Git version and configuration",
                );
                rule(322.);
                if let Some((_, items)) = &self.git {
                    let items = items.clone();
                    for (i, item) in items.iter().enumerate() {
                        let y = 278. - i as f64 * 41.;
                        label(v, &item.key, rect(202., y, 126., 23.), FIXED, 13., true);
                        let value = label(
                            v,
                            &item.effective,
                            rect(334., y, 178., 23.),
                            FIXED,
                            13.,
                            false,
                        );
                        let source = item.origin.as_deref().unwrap_or("No configured value");
                        if let Some((scope, _)) = source.split_once(" · ") {
                            let scope = match scope {
                                "local" => "Repository",
                                "global" => "Global",
                                "worktree" => "Worktree",
                                "system" => "System",
                                other => other,
                            };
                            let origin =
                                label(v, scope, rect(513., y, 82., 23.), FIXED, 11.5, true);
                            origin.setTextColor(Some(&action_color()));
                            origin.setToolTip(Some(&ns(source)));
                        }
                        let info = format!("{}    ·    {source}", item.effective);
                        value.setToolTip(Some(&ns(&info)));
                        value.setAccessibilityHelp(Some(&ns(source)));
                        self.action(
                            v,
                            "Inspect…",
                            y - 5.,
                            FIRST_SETTING + i as isize,
                            !busy,
                            &format!("Inspect {}", item.key),
                        );
                    }
                } else if repo.is_some() {
                    hint(
                        if busy {
                            "Reading configuration…"
                        } else {
                            "Configuration unavailable. Check again."
                        },
                        202.,
                        267.,
                        520.,
                    );
                }
                hint(
                    if read_only {
                        "Bare repositories are read-only. Inspect a value to see its source."
                    } else {
                        "Fetch is manual. Inspect a value to see its source and edit its scope."
                    },
                    202.,
                    77.,
                    530.,
                );
            }
            TOOLS => {
                hint(
                    "Open a working file in a Mac application of your choice.",
                    202.,
                    399.,
                    525.,
                );
                for (merge, y) in [(false, 321.), (true, 225.)] {
                    let configured = handoff::tool_name(merge);
                    let name = if merge {
                        "Merge application"
                    } else {
                        "External editor"
                    };
                    line(
                        name,
                        configured.as_deref().unwrap_or("No application selected"),
                        y,
                    );
                    self.action(
                        v,
                        if configured.is_some() {
                            "Manage…"
                        } else {
                            "Choose…"
                        },
                        y + 2.,
                        if merge { MERGER } else { EDITOR },
                        true,
                        &format!("Choose or forget the {name}"),
                    );
                    rule(y - 28.);
                }
                label(
                    v,
                    "What the app receives",
                    rect(202., 142., 500., 24.),
                    FIXED,
                    14.,
                    true,
                );
                hint(
                    "Arbor asks before sending one working file. Review edits here before staging.",
                    202.,
                    117.,
                    532.,
                );
                hint(
                    "A merge app edits the file in place. You decide when to continue.",
                    202.,
                    94.,
                    532.,
                );
            }
            PRIVACY => {
                hint(
                    "Arbor stores data on this Mac and sends no telemetry.",
                    202.,
                    399.,
                    525.,
                );
                let on = self.drafts;
                line(
                    "Save commit drafts",
                    match on {
                        Some(true) => "On · Plaintext, per checkout and branch",
                        Some(false) => "Off · New edits stay in memory",
                        None if busy => "Checking draft policy…",
                        None => "Draft policy unavailable. Refresh to retry.",
                    },
                    335.,
                );
                self.action(
                    v,
                    if on == Some(true) {
                        "Turn Off…"
                    } else {
                        "Turn On…"
                    },
                    336.,
                    DRAFTS,
                    on.is_some() && !busy,
                    "Change storage of saved commit drafts",
                );
                rule(314.);
                let trusted = self
                    .rows
                    .as_ref()
                    .map(|r| r.iter().filter(|b| b.trusted).count());
                let detail = trusted.map_or_else(
                    || {
                        if busy {
                            "Checking saved locations…".into()
                        } else {
                            "Locations unavailable. Refresh to retry.".into()
                        }
                    },
                    |n| format!("{n} trusted · Close a checkout before revoking trust."),
                );
                line("Repository trust", &detail, 260.);
                self.action(
                    v,
                    "Manage…",
                    261.,
                    TRUST,
                    !busy && trusted.is_some_and(|n| n > 0),
                    "Review trusted repository paths",
                );
                rule(239.);
                line(
                    "Recent repositories",
                    "Clears closed, unpinned locations and their saved trust.",
                    185.,
                );
                self.action(
                    v,
                    "Review…",
                    186.,
                    CLEAR,
                    !busy && self.rows.is_some(),
                    "Review locations before clearing recent repositories",
                );
                rule(164.);
                line(
                    "Recovery storage",
                    if repo.is_some() {
                        "Manage protected files and expiry for this checkout."
                    } else {
                        "Open a repository to manage protected files."
                    },
                    110.,
                );
                self.action(
                    v,
                    "Recovery…",
                    111.,
                    BACKUPS,
                    !busy && repo.is_some(),
                    "Inspect recovery storage in the current repository",
                );
                let refresh = button(v, "Refresh", rect(201., 12., 92., 34.), FIXED, RELOAD);
                refresh.setEnabled(!busy);
                self.controls.push(refresh.into_super());
            }
            _ => unreachable!(),
        }
        rule(60.);
        let x = if self.page == PRIVACY { 304. } else { 202. };
        hint(&self.message, x, 18., 596. - x);
        let done = button(v, "Done", rect(633., 12., 98., 34.), FIXED, DONE);
        done.setEnabled(!busy || self.page == GIT);
        done.setKeyEquivalent(ns_string!("\u{1b}"));
        self.controls.push(done.into_super());
        self.window.setContentView(Some(v));
        self.window.recalculateKeyViewLoop();
        if let Some(c) = self
            .controls
            .iter()
            .find(|c| Some(c.tag()) == focused && c.isEnabled())
        {
            self.window.makeFirstResponder(Some(c));
        }
    }
}

fn location(b: &Bookmark) -> String {
    arbor_domain::display_bytes(b.path.as_os_str().as_bytes())
}

impl Window {
    pub(crate) fn open_preferences(&mut self, git: bool) {
        if self.preferences.is_some()
            || self.window.attachedSheet().is_some()
            || self.session.pending(Slot::Library)
            || self.composing()
        {
            return;
        }
        self.preferences = Some(Preferences::new(git));
        self.request_preferences();
        self.window
            .beginSheet_completionHandler(&self.preferences.as_ref().unwrap().window, None);
    }
    fn request_preferences(&mut self) {
        let Some(sheet) = &mut self.preferences else {
            return;
        };
        sheet.message.clear();
        match sheet.page {
            PRIVACY => {
                sheet.drafts = None;
                sheet.rows = None;
                self.session.request(Query::DraftPolicy(None));
                self.session
                    .request(Query::Local(Local::Privacy(PrivacyEdit::Inspect)));
            }
            GIT => {
                sheet.git = None;
                sheet.version = "Checking Git…".into();
                self.session.request(Query::Probe);
                if let Some(s) = &self.snapshot {
                    self.session.request(Query::Settings(s.clone()));
                }
            }
            _ => {}
        }
        self.render_preferences();
    }
    fn pref_busy(&self) -> bool {
        [
            Slot::Preferences,
            Slot::Privacy,
            Slot::Version,
            Slot::Configuration,
        ]
        .iter()
        .any(|slot| self.session.pending(*slot))
    }
    pub(crate) fn render_preferences(&mut self) {
        let busy = self.pref_busy();
        if let Some(sheet) = self.preferences.as_mut() {
            sheet.render(self.checkout.as_deref(), busy)
        }
    }
    pub(crate) fn end_preferences(&mut self) {
        let Some(sheet) = self.preferences.take() else {
            return;
        };
        self.session.invalidate(Slot::Configuration);
        self.window.endSheet(&sheet.window);
        if self.checkout.is_none() {
            self.session.request(Query::Local(Local::Bookmarks));
        } else if sheet.resize
            && self.stale_banner.is_none()
            && let Some(s) = self.snapshot.clone()
        {
            self.capture_anchor();
            self.show_changes(s);
        }
    }
    pub(crate) fn preference_error(&mut self, slot: Slot, reason: &str) -> bool {
        let Some(p) = &mut self.preferences else {
            return false;
        };
        match slot {
            Slot::Preferences => p.drafts = None,
            Slot::Privacy => p.rows = None,
            Slot::Configuration if p.page == GIT => p.git = None,
            Slot::Version => p.version = "Git unavailable".into(),
            _ => return false,
        }
        p.message = reason.into();
        self.render_preferences();
        true
    }
    pub(crate) fn got_settings(&mut self, s: Arc<Snapshot>, rows: Vec<Setting>) {
        if let Some(p) = &mut self.preferences
            && p.page == GIT
            && self.checkout.as_ref() == Some(&s.repo)
        {
            p.git = Some((s, rows));
            self.render_preferences();
        }
    }
    pub(crate) fn got_version(&mut self, version: String) {
        if let Some(p) = &mut self.preferences {
            p.version = version;
            self.render_preferences();
        } else if self.checkout.is_none()
            && &*self.status.stringValue() == ns_string!("Looking for Git…")
        {
            // A late probe must not replace the outcome of an Open or Create action.
            self.status.setStringValue(&ns(&version))
        }
    }
    pub(crate) fn got_drafts(&mut self, enabled: bool, updated: bool) {
        if let Some(p) = &mut self.preferences {
            p.drafts = Some(enabled);
            if updated {
                p.message = "Draft preferences saved.".into();
            }
            self.render_preferences();
        }
    }
    pub(crate) fn got_privacy(&mut self, rows: Vec<Bookmark>) {
        if let Some(p) = &mut self.preferences {
            if p.rows.is_some() {
                p.message = "Saved locations updated.".into();
            }
            p.rows = Some(rows);
            self.render_preferences();
        } else if self.checkout.is_none() {
            self.handle(Answer::Bookmarks(rows));
        }
    }
    fn closed_rows(&self, clear: bool) -> Vec<Bookmark> {
        self.preferences
            .iter()
            .filter_map(|p| p.rows.as_ref())
            .flatten()
            .filter(|b| {
                (if clear { !b.pinned } else { b.trusted })
                    && !self.siblings.iter().any(|(path, _)| *path == b.path)
                    && !self
                        .checkout
                        .as_ref()
                        .is_some_and(|r| r.root.canonical == b.path)
            })
            .cloned()
            .collect()
    }
    fn review_recents(&mut self) {
        let closed = self.closed_rows(true);
        if closed.is_empty() {
            ask(
                "No recent repositories to clear",
                "Open and pinned repositories are kept.",
                &["OK"],
            );
            return;
        }
        let list = closed
            .iter()
            .map(|b| {
                format!(
                    "{}    {}",
                    if b.trusted {
                        "Saved trust"
                    } else {
                        "Ask to trust"
                    },
                    location(b)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let noun = if closed.len() == 1 {
            "location"
        } else {
            "locations"
        };
        let alert = confirmation(
            &format!("Clear {} recent {noun}?", closed.len()),
            "Remove the listed bookmarks, last branch labels and saved trust from Arbor. Open and pinned locations stay. Repository files, drafts, Activity, recovery copies and old backups stay on disk.",
            &list,
            "Clear Recents",
        );
        #[cfg(debug_assertions)]
        if self.settings_fixture() {
            assert_eq!(self.ticks, 955);
            assert_eq!(closed.len(), 1);
            assert!(closed[0].path.ends_with("saved"));
            assert!(list.ends_with("/saved"));
            assert!(!list.contains("/favorite") && !list.contains("/atlas"));
            probe_confirm(&alert, "Clear Recents");
        }
        if alert.runModal() == 1001 {
            self.session
                .request(Query::Local(Local::Privacy(PrivacyEdit::ClearRecents(
                    closed,
                ))));
        }
    }
    fn review_trust(&mut self) {
        let Some(rows) = self.preferences.as_ref().and_then(|p| p.rows.as_ref()) else {
            return;
        };
        let saved = rows.iter().filter(|b| b.trusted).collect::<Vec<_>>();
        let closed = self.closed_rows(false);
        let labels = saved
            .iter()
            .map(|b| {
                format!(
                    "{}{}",
                    if closed.contains(b) { "" } else { "Open · " },
                    location(b)
                )
            })
            .collect::<Vec<_>>();
        let Some(i) = choose(
            "Trusted repositories",
            "Inspect a saved location to revoke its trust. Open repositories must be closed first.",
            &labels,
            "Inspect",
        ) else {
            return;
        };
        let Some(b) = saved.get(i) else { return };
        if !closed.contains(b) {
            ask(
                "Repository in use",
                &format!(
                    "{}\nClose the repository and manage trust from Repositories.",
                    location(b)
                ),
                &["OK"],
            );
        } else if ask(
            "Revoke trust?",
            &format!(
                "{}\nArbor will ask before running Git here again. The bookmark and files stay in place.",
                location(b)
            ),
            &["Cancel", "Revoke Trust"],
        ) == 1
        {
            self.session
                .request(Query::Local(Local::Privacy(PrivacyEdit::Revoke(
                    (*b).clone(),
                ))));
        }
    }
    pub(crate) fn preference_action(&mut self, sender: &NSControl) {
        let tag = sender.tag();
        let Some(sheet) = self.preferences.as_ref() else {
            return;
        };
        if !sender.isEnabled()
            || !sheet.controls.iter().any(|c| std::ptr::eq(&**c, sender))
            || sender.window().as_ref() != Some(&sheet.window)
            || self.window.attachedSheet().as_ref() != Some(&sheet.window)
        {
            return;
        }
        if self.pref_busy() && !(tag == DONE && sheet.page == GIT) {
            return;
        }
        if self.probe && !matches!(tag, GENERAL..=DONE | RELOAD | SIZE) {
            #[cfg(debug_assertions)]
            if tag != CLEAR || !self.settings_fixture() || self.ticks != 955 {
                return;
            }
            #[cfg(not(debug_assertions))]
            return;
        }
        match tag {
            GENERAL..=PRIVACY | RELOAD => {
                if tag != RELOAD {
                    self.preferences.as_mut().unwrap().page = tag;
                }
                self.request_preferences();
                return;
            }
            DONE => {
                self.end_preferences();
                return;
            }
            STYLE | SIZE => {
                let Some(c) = sender.downcast_ref::<NSSegmentedControl>() else {
                    return;
                };
                let i = c.selectedSegment();
                if tag == STYLE && (0..=2).contains(&i) {
                    NSUserDefaults::standardUserDefaults()
                        .setInteger_forKey(i, ns_string!("ArborAppearance"));
                    apply_appearance();
                } else if tag == SIZE
                    && let Some(size) = SIZES.get(i as usize)
                {
                    if self.probe {
                        PROBE_SIZE.set(Some(*size as f64));
                    } else {
                        NSUserDefaults::standardUserDefaults()
                            .setInteger_forKey(*size, ns_string!("ArborCodeSize"));
                    }
                    let sheet = self.preferences.as_mut().unwrap();
                    sheet.resize = true;
                    sheet.message = "Other windows update when refreshed.".into();
                }
            }
            REOPEN => {
                let on = library::reopen_enabled();
                let (message, verb) = if on {
                    (
                        "Stop reopening repositories and remove saved open paths from Mac preferences?",
                        "Turn Off",
                    )
                } else {
                    (
                        "Store up to eight open trusted paths in Mac preferences on quit? Arbor checks identity and trust again at launch. Trust Once locations are excluded.",
                        "Turn On",
                    )
                };
                if ask("Reopen trusted windows", message, &["Cancel", verb]) == 1 {
                    library::set_reopening(!on)
                }
            }
            DRAFTS => {
                let Some(on) = sheet.drafts else { return };
                let (message, verb) = if on {
                    (
                        "Delete saved drafts for all repositories and stop saving edits? Open editors retain their text until you leave the checkout or branch. Old backups may contain drafts.",
                        "Delete Saved Drafts",
                    )
                } else {
                    (
                        "Save future draft edits as local plaintext, separately for each checkout and branch?",
                        "Save Drafts",
                    )
                };
                if ask("Draft privacy", message, &["Cancel", verb]) == 1 {
                    self.session.request(Query::DraftPolicy(Some(!on)))
                }
            }
            TRUST => self.review_trust(),
            CLEAR => self.review_recents(),
            BACKUPS => {
                if self.stale_banner.is_none() && self.snapshot.is_some() {
                    self.end_preferences();
                    self.command(RECOVERY);
                    return;
                }
            }
            EDITOR | MERGER => self.configure_tool(tag == MERGER),
            FIRST_SETTING..=LAST_SETTING => {
                if let Some((s, rows)) = &sheet.git
                    && let Some(row) = rows.get((tag - FIRST_SETTING) as usize)
                {
                    if self.stale_banner.is_some()
                        || self.snapshot.as_ref() != Some(s)
                        || self.session.pending(Slot::Write)
                    {
                        ask(
                            "Repository changed",
                            "Refresh before editing configuration.",
                            &["OK"],
                        );
                    } else {
                        self.edit_setting(s.clone(), row.clone());
                    }
                }
            }
            _ => return,
        }
        self.render_preferences();
    }
}

#[cfg(debug_assertions)]
mod probe;
