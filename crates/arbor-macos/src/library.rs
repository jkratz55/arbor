use super::*;
use objc2::AnyThread;
use objc2_foundation::{NSArray, NSData, NSURL};

define_class!(
    // SAFETY: this view owns a pending local URL. AppKit dispatches drag events on the main thread.
    #[unsafe(super=NSView)]
    #[thread_kind=MainThreadOnly]
    #[ivars=RefCell<Option<PathBuf>>]
    pub struct DropZone;
    unsafe impl NSObjectProtocol for DropZone {}
    impl DropZone{
        #[unsafe(method(draggingEntered:))]
        fn entered(&self,_:&ProtocolObject<dyn NSDraggingInfo>)->NSDragOperation{NSDragOperation::Copy}
        #[unsafe(method(performDragOperation:))]
        fn dropped(&self,sender:&ProtocolObject<dyn NSDraggingInfo>)->bool{
            // SAFETY: public AppKit constant for a file URL on the dragging pasteboard.
            let value=sender.draggingPasteboard().stringForType(unsafe{NSPasteboardTypeFileURL});
            let path=value.and_then(|v|NSURL::URLWithString(&v)).filter(|url|url.isFileURL()).and_then(|url|url.path());
            if let Some(path)=path{
                self.ivars().replace(Some(PathBuf::from(path.to_string())));
                true
            }else{false}
        }
    }
);
impl DropZone {
    pub fn take(&self) -> Option<PathBuf> {
        self.ivars().take()
    }
    pub fn new(parent: &NSView) -> Retained<Self> {
        let this = Self::alloc(mt()).set_ivars(RefCell::new(None));
        let size = parent.bounds().size;
        let frame = rect(383., 60., size.width - 430., size.height - 260.);
        // SAFETY: NSView's frame initializer and immutable pasteboard constants.
        let zone: Retained<Self> = unsafe { msg_send![super(this),initWithFrame:frame] };
        zone.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
        place(parent, &zone, frame, WIDE | TALL);
        let bounds = zone.bounds();
        let surface = NSBox::new(mt());
        surface.setBoxType(NSBoxType::Custom);
        surface.setBorderColor(&NSColor::separatorColor());
        surface.setFillColor(&accent().colorWithAlphaComponent(0.035));
        surface.setCornerRadius(16.);
        place(&zone, &surface, bounds, WIDE | TALL);
        let center = Mask::ViewMinYMargin
            | Mask::ViewMaxYMargin
            | Mask::ViewMinXMargin
            | Mask::ViewMaxXMargin;
        let (cx, cy) = (bounds.size.width / 2., bounds.size.height / 2.);
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("folder.badge.plus"),
            Some(ns_string!("Repository folder")),
        ) {
            let folder = NSImageView::imageViewWithImage(&image, mt());
            folder.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            folder.setContentTintColor(Some(&accent()));
            place(&zone, &folder, rect(cx - 36., cy + 14., 72., 64.), center)
        }
        for (title, y, pt, bold) in [
            ("Drop a repository folder here", cy - 40., 22., true),
            (
                "Or choose Open Repository to browse your Mac.",
                cy - 75.,
                15.,
                false,
            ),
        ] {
            let text = label(
                &zone,
                title,
                rect(cx - 210., y, 420., 32.),
                center,
                pt,
                bold,
            );
            text.setAlignment(NSTextAlignment::Center);
            if !bold {
                text.setTextColor(Some(&NSColor::secondaryLabelColor()))
            }
        }
        zone
    }
}
pub fn logo(parent: &NSView, h: f64) {
    let bytes = NSData::with_bytes(include_bytes!("../../../packaging/Arbor.png"));
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &bytes) {
        let icon = NSImageView::imageViewWithImage(&image, mt());
        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        place(parent, &icon, rect(34., h - 173., 112., 112.), TOP)
    }
}

use objc2_foundation::NSUserDefaults;
pub fn reopen_enabled() -> bool {
    NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("ArborRestoreTrusted"))
}

pub fn set_reopening(enabled: bool) {
    let defaults = NSUserDefaults::standardUserDefaults();
    defaults.setBool_forKey(enabled, ns_string!("ArborRestoreTrusted"));
    if !enabled {
        defaults.removeObjectForKey(ns_string!("ArborOpenPaths"))
    }
}

pub(super) fn remember_open(windows: &[Window]) {
    if !reopen_enabled() {
        return;
    }
    let paths = windows
        .iter()
        .filter(|w| w.persisted)
        .filter_map(|w| w.checkout.as_ref()?.root.canonical.to_str().map(ns))
        .take(8)
        .collect::<Vec<_>>();
    let array = NSArray::from_retained_slice(&paths);
    // SAFETY: the array contains only NSString values permitted in preferences.
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&array), ns_string!("ArborOpenPaths"))
    }
}

pub(super) fn saved_paths() -> Vec<PathBuf> {
    if !reopen_enabled() {
        return vec![];
    }
    let Some(paths) =
        NSUserDefaults::standardUserDefaults().stringArrayForKey(ns_string!("ArborOpenPaths"))
    else {
        return vec![];
    };
    paths
        .iter()
        .map(|p| PathBuf::from(p.to_string()))
        .filter(|p| p.is_absolute())
        .take(8)
        .collect()
}

impl Window {
    pub fn remember_branch(&mut self) {
        let Some(s) = &self.snapshot else { return };
        if self.session.pending(arbor_app::Slot::Local) {
            return;
        }
        let Some(bookmark) = self
            .bookmarks
            .iter()
            .find(|b| b.path == s.repo.root.canonical)
        else {
            return;
        };
        let name = s
            .status
            .head
            .as_ref()
            .map_or_else(|| "Bare repository".to_owned(), |h| h.label());
        if bookmark.last_head.as_ref() != Some(&name) {
            self.session
                .request(Query::Local(Local::LastHead(s.repo.clone(), name)))
        }
    }
    pub fn missing_bookmark(&mut self, old: PathBuf, reason: &str) {
        let choice = ask(
            "Could not open this repository",
            &format!(
                "{}\n\n{reason}\n\nLocate a moved checkout or forget this bookmark. Moving a bookmark requires a fresh trust decision.",
                setup::path_text(&old)
            ),
            &["Cancel", "Locate…", "Forget…"],
        );
        if choice == 1 {
            let panel = NSOpenPanel::openPanel(mt());
            panel.setCanChooseDirectories(true);
            panel.setCanChooseFiles(false);
            panel.setAllowsMultipleSelection(false);
            if panel.runModal() == 1
                && let Some(path) = panel.URL().and_then(|u| u.path())
            {
                self.relocating = Some(old);
                self.session
                    .request(Query::Inspect(PathBuf::from(path.to_string())));
            }
        } else if choice == 2
            && ask(
                "Forget the old location?",
                "Removes only the saved bookmark and its trust decision.",
                &["Cancel", "Forget"],
            ) == 1
        {
            if let Some(bookmark) = self.bookmarks.iter().find(|b| b.path == old) {
                self.session
                    .request(Query::Local(Local::Privacy(PrivacyEdit::Forget(
                        bookmark.clone(),
                    ))))
            } else {
                self.session.request(Query::Local(Local::Bookmarks))
            }
        }
    }
}
