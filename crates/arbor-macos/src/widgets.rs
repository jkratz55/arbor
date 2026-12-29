//! Small native control constructors. Frames use AppKit's lower-left coordinate system.
use super::*;

pub type Mask = NSAutoresizingMaskOptions;
pub const TOP: Mask = Mask::ViewMinYMargin;
pub const RIGHT: Mask = Mask::ViewMinXMargin;
pub const WIDE: Mask = Mask::ViewWidthSizable;
pub const TALL: Mask = Mask::ViewHeightSizable;
pub const FIXED: Mask = Mask::ViewNotSizable;
pub fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}
pub fn ns(s: &str) -> Retained<NSString> {
    // Foundation drops a leading byte order mark when it decodes UTF-8. The
    // conflict editor saves this text, so decode behind a character and cut it.
    if s.starts_with('\u{feff}') {
        return NSString::from_str(&format!("x{s}")).substringFromIndex(1);
    }
    NSString::from_str(s)
}
#[test]
fn native_strings_keep_every_byte_order_mark() {
    for text in [
        "",
        "\u{feff}",
        "\u{feff}\u{feff}a",
        "\u{feff}using é🔖;\n",
        "a\u{feff}",
    ] {
        let native = ns(text);
        assert_eq!(native.to_string(), text);
        assert_eq!(native.length(), text.encode_utf16().count());
    }
}
pub fn mt() -> MainThreadMarker {
    MainThreadMarker::new().expect("AppKit main thread")
}
pub fn accent() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.055, 0.40, 0.35, 1.)
}

pub fn view(frame: NSRect) -> Retained<NSView> {
    NSView::initWithFrame(NSView::alloc(mt()), frame)
}
pub fn place(parent: &NSView, child: &NSView, frame: NSRect, mask: Mask) {
    child.setFrame(frame);
    child.setAutoresizingMask(mask);
    parent.addSubview(child);
}
pub fn fill(parent: &NSView, color: &NSColor) {
    let bg = NSBox::new(mt());
    bg.setBoxType(NSBoxType::Custom);
    bg.setBorderWidth(0.);
    bg.setFillColor(color);
    place(parent, &bg, parent.bounds(), WIDE | TALL);
}
pub fn label(
    parent: &NSView,
    s: &str,
    frame: NSRect,
    mask: Mask,
    size: f64,
    bold: bool,
) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&ns(s), mt());
    l.setFont(Some(&NSFont::systemFontOfSize_weight(
        size,
        if bold { 0.3 } else { 0. },
    )));
    l.setUsesSingleLineMode(true);
    l.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    place(parent, &l, frame, mask);
    l
}
pub fn button(
    parent: &NSView,
    title: &str,
    frame: NSRect,
    mask: Mask,
    tag: isize,
) -> Retained<NSButton> {
    // SAFETY: the app delegate responds to invoke: for both menu items and buttons.
    let b = unsafe {
        NSButton::buttonWithTitle_target_action(&ns(title), None, Some(sel!(invoke:)), mt())
    };
    b.setTag(tag);
    place(parent, &b, frame, mask);
    b
}
pub fn symbol(button: &NSButton, name: &str) {
    if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), None)
    {
        button.setImage(Some(&img));
        button.setImagePosition(NSCellImagePosition::ImageLeading);
    }
}
define_class!(
    // SAFETY: a plain main-thread AppKit text view. Gutter clicks and Space select diff records.
    #[unsafe(super=NSTextView)]
    #[thread_kind=MainThreadOnly]
    #[ivars=gutter::Gutter]
    pub(super) struct CodeView;
    unsafe impl NSObjectProtocol for CodeView {}
    impl CodeView{
        #[unsafe(method(setString:))]
        fn replace_content(&self,text:&NSString){
            gutter::clear(self,true);
            // SAFETY: pass the supplied string to the standard text view.
            unsafe {let _:()=msg_send![super(self),setString:text];}
        }
        #[unsafe(method(copy:))]
        fn copy_selection(&self,sender:Option<&AnyObject>){
            if !gutter::copy(self,false){
                // SAFETY: panels can also show plain descriptions and notices.
                unsafe {let _:()=msg_send![super(self),copy:sender];}
            }
        }
        #[unsafe(method(keyDown:))]
        fn key(&self,event:&NSEvent){
            if !gutter::key(self,event){
                // SAFETY: forward the unmodified event to the native responder.
                unsafe {let _:()=msg_send![super(self),keyDown:event];}
            }
        }
        #[unsafe(method(mouseDown:))]
        fn click(&self,event:&NSEvent){
            let point=self.convertPoint_fromView(event.locationInWindow(),None);
            if point.x<12.+code_size()*6.6 && self.ivars().unified.get() && !self.isEditable(){
                let text=self.string();
                let cursor=self.characterIndexForInsertionAtPoint(point).min(text.length());
                let anchor=if event.modifierFlags().contains(NSEventModifierFlags::Shift){
                    self.ivars().anchor.get().unwrap_or(cursor).min(text.length())
                }else{cursor};
                self.ivars().anchor.set(Some(anchor));
                // A half-open span ending at column zero omits that entire row.
                // Resolve each endpoint on its own, in either selection direction.
                let first=text.lineRangeForRange(NSRange::new(cursor.min(anchor),0));
                let last=text.lineRangeForRange(NSRange::new(cursor.max(anchor),0));
                let range=NSRange::new(first.location,last.location+last.length-first.location);
                if let Some(w)=self.window(){w.makeFirstResponder(Some(self));}
                self.setSelectedRange(range);
                if event.modifierFlags().contains(NSEventModifierFlags::Command) && gutter::available(self) {
                    gutter::toggle(self);
                }
            }else{
                self.ivars().anchor.set(None);
                // SAFETY: forward the original mouse event to AppKit's implementation.
                unsafe{let _:()=msg_send![super(self),mouseDown:event];}
            }
        }
    }
);
define_class!(
    // SAFETY: no extra storage beyond an empty Rust state, main-thread only.
    #[unsafe(super=NSTableView)]
    #[thread_kind=MainThreadOnly]
    #[ivars=()]
    struct KeyTable;
    unsafe impl NSObjectProtocol for KeyTable {}
    impl KeyTable{
        #[unsafe(method(keyDown:))]
        fn key(&self,event:&NSEvent){
            let key=event.keyCode();
            if (self.tag()==FILE&&key==49)||(matches!(self.tag(),EXECUTE|DETAILS|INSPECT_FILE)&&key==36){
                // SAFETY: delegate invoke: accepts any NSControl as its sender.
                unsafe{NSApplication::sharedApplication(mt()).sendAction_to_from(sel!(invoke:),None,Some(self));}
            }else{
                // SAFETY: preserve native selection behavior for other keys.
                unsafe{let _:()=msg_send![super(self),keyDown:event];}
            }
        }
    }
);
pub fn editor(
    parent: &NSView,
    frame: NSRect,
    mask: Mask,
    editable: bool,
    description: &str,
) -> Retained<NSTextView> {
    // Use AppKit's NSLayoutManager-backed initializer. Repeatedly discarding
    // default text views left all four backing stores per navigation cycle
    // alive in the macOS 27.3 benchmark. This initializer starts at zero size.
    let text = NSTextView::initUsingTextLayoutManager(NSTextView::alloc(mt()), false);
    mount_editor(parent, frame, mask, editable, description, text)
}

pub fn patch_editor(
    parent: &NSView,
    frame: NSRect,
    mask: Mask,
    description: &str,
) -> Retained<NSTextView> {
    let this = CodeView::alloc(mt()).set_ivars(gutter::Gutter::default());
    // SAFETY: initialize the allocated main-thread NSTextView subclass.
    let text: Retained<CodeView> =
        unsafe { msg_send![super(this),initUsingTextLayoutManager:false] };
    mount_editor(
        parent,
        frame,
        mask,
        false,
        description,
        Retained::into_super(text),
    )
}

/// Code reads from left to right whatever its first letter is, and a tab
/// advances to the next multiple of four columns after the line number. The
/// default style starts a new row at every tab beyond its last stop.
pub(super) fn code_rows(style: &NSMutableParagraphStyle, prefix: usize) {
    use objc2::AnyThread;
    use objc2_foundation::NSArray;
    let font = NSFont::monospacedSystemFontOfSize_weight(code_size(), 0.);
    let column = font.maximumAdvancement().width;
    let stops = (1..=128)
        .map(|n| {
            // SAFETY: an empty options dictionary holds no value to check.
            unsafe {
                NSTextTab::initWithTextAlignment_location_options(
                    NSTextTab::alloc(),
                    NSTextAlignment::Left,
                    (prefix + 4 * n) as f64 * column,
                    &objc2_foundation::NSDictionary::new(),
                )
            }
        })
        .collect::<Vec<_>>();
    style.setTabStops(Some(&NSArray::from_retained_slice(&stops)));
    style.setDefaultTabInterval(4. * column);
    style.setBaseWritingDirection(NSWritingDirection::LeftToRight);
}
/// Typed and pasted text takes its style from the text beside it, or from the
/// typing attributes. Set both, or its tabs would not line up.
pub(super) fn code_style(view: &NSTextView) {
    use objc2_foundation::NSMutableCopying;
    let rows = NSMutableParagraphStyle::new();
    code_rows(&rows, 0);
    view.setDefaultParagraphStyle(Some(&rows));
    let typing = view.typingAttributes().mutableCopy();
    // SAFETY: the key takes a paragraph style, and the range covers the text
    // this view owns on the main thread.
    unsafe {
        typing.setObject_forKey(
            &rows,
            ProtocolObject::from_ref(NSParagraphStyleAttributeName),
        );
        view.setTypingAttributes(&typing);
        if let Some(storage) = view.textStorage() {
            let all = NSRange::new(0, storage.length());
            storage.addAttribute_value_range(NSParagraphStyleAttributeName, &rows, all);
        }
    }
}

/// Names on disk can hold characters that hide or reorder the text around them.
pub(super) fn folder_name(repo: &arbor_domain::Checkout) -> String {
    use std::os::unix::ffi::OsStrExt;
    let name = repo.root.canonical.file_name().unwrap_or_default();
    arbor_domain::display_bytes(name.as_bytes())
}
pub(super) fn shown_path(path: &std::path::Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    arbor_domain::display_bytes(path.as_os_str().as_bytes())
}
pub(super) fn mount_editor(
    parent: &NSView,
    frame: NSRect,
    mask: Mask,
    editable: bool,
    description: &str,
    text: Retained<NSTextView>,
) -> Retained<NSTextView> {
    let scroll = NSScrollView::new(mt());
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    place(parent, &scroll, frame, mask);
    let bounds = rect(0., 0., frame.size.width, frame.size.height);
    text.setFrame(bounds);
    text.setMinSize(NSSize::new(0., frame.size.height));
    text.setMaxSize(NSSize::new(1e7, 1e7));
    text.setVerticallyResizable(true);
    text.setHorizontallyResizable(false);
    text.setAutoresizingMask(WIDE);
    text.setEditable(editable);
    text.setSelectable(true);
    text.setAllowsUndo(editable);
    text.setRichText(false);
    text.setAutomaticQuoteSubstitutionEnabled(false);
    text.setAutomaticDashSubstitutionEnabled(false);
    // Pasting a word must not add or remove spaces around it in code.
    text.setSmartInsertDeleteEnabled(false);
    text.setTextContainerInset(NSSize::new(12., 10.));
    text.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
        code_size(),
        0.,
    )));
    text.setAccessibilityLabel(Some(&ns(description)));
    scroll.setDocumentView(Some(&text));
    text
}
pub fn text_lines(editor: &NSTextView, text: &str) {
    editor.setAccessibilityHelp(None);
    gutter::clear(editor, true);
    // Replacing just the string inherits the first diff header's background
    // and paragraph indents, even when displaying a plain availability notice.
    use objc2::AnyThread;
    use objc2_foundation::NSAttributedString;
    let plain = NSAttributedString::initWithString(NSAttributedString::alloc(), &ns(text));
    // SAFETY: Arbor's diff text storage stays on the main thread.
    if let Some(storage) = unsafe { editor.textStorage() } {
        storage.setAttributedString(&plain);
    }
    editor.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
        code_size(),
        0.,
    )));
    editor.setTextColor(Some(&NSColor::textColor()));
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let len = line.encode_utf16().count();
        let color = match line.as_bytes().first() {
            Some(b'+') => Some(insert_color()),
            Some(b'-') => Some(remove_color()),
            Some(b'@') => Some(NSColor::systemBlueColor()),
            _ => None,
        };
        if let Some(color) = color {
            editor.setTextColor_range(Some(&color), NSRange::new(offset, len))
        }
        offset += len;
    }
    editor.scrollRangeToVisible(NSRange::new(0, 0));
}

pub fn ask(title: &str, message: &str, buttons: &[&str]) -> isize {
    let alert = NSAlert::new(mt());
    alert.setMessageText(&ns(title));
    alert.setInformativeText(&ns(message));
    for b in buttons {
        alert.addButtonWithTitle(&ns(b));
    }
    alert.runModal() - 1000
}

// The file list and selection commands share one immutable projection.
// Only format a display path when AppKit requests a visible cell.
pub type FileRows = std::rc::Rc<Vec<Option<arbor_domain::Change>>>;
#[derive(Default)]
struct ListRows {
    ordinary: Vec<Row>,
    files: Option<FileRows>,
    source: Option<Arc<Snapshot>>,
    review: bool,
    headings: Vec<(usize, Row)>,
}
impl ListRows {
    fn len(&self) -> usize {
        self.files
            .as_ref()
            .map_or(self.ordinary.len(), |files| files.len())
    }
    fn group(&self, i: usize) -> bool {
        match &self.files {
            Some(files) => matches!(files.get(i), Some(None)),
            None => matches!(self.ordinary.get(i), Some(Row::Group { .. })),
        }
    }
    fn visible(&self, i: usize) -> Option<Row> {
        let Some(files) = &self.files else {
            return self.ordinary.get(i).cloned();
        };
        match files.get(i)? {
            Some(c) => Some(Row::Path {
                code: c.code as char,
                side: c.side,
                review: self.review,
                target: self.source.as_ref().and_then(|s| {
                    let can_act = !self.review && file_action::FileTarget::available(s, c);
                    can_act.then(|| file_action::FileTarget::new(files, i))
                }),
                path: match &c.original {
                    Some(old) => format!("{} → {}", old.display(), c.path.display()),
                    None => c.path.display(),
                },
            }),
            None => self
                .headings
                .iter()
                .find(|(pos, _)| *pos == i)
                .map(|(_, row)| row.clone()),
        }
    }
}

#[derive(Default)]
struct ListModel {
    rows: RefCell<ListRows>,

    stress_count: Cell<usize>,
    layouts: Cell<usize>,
    allocations: Cell<usize>,
}

define_class!(
    // SAFETY: NSObject has no additional subclass contract. All callbacks are main-thread-only.
    #[unsafe(super=NSObject)]
    #[thread_kind=MainThreadOnly]
    #[ivars=ListModel]
    struct ListDelegate;
    unsafe impl NSObjectProtocol for ListDelegate {}
    unsafe impl NSControlTextEditingDelegate for ListDelegate {}
    unsafe impl NSTableViewDataSource for ListDelegate {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn rows(&self, _: &NSTableView) -> isize {
            self.ivars()
                .stress_count
                .get()
                .max(self.ivars().rows.borrow().len()) as isize
        }
    }
    unsafe impl NSTableViewDelegate for ListDelegate {
        #[unsafe(method(tableView:shouldSelectRow:))]
        fn selectable(&self, _table: &NSTableView, row: isize) -> bool {
            !self.ivars().rows.borrow().group(row as usize)
        }
        #[unsafe(method(tableView:isGroupRow:))]
        fn group(&self, _table: &NSTableView, row: isize) -> bool {
            self.ivars().rows.borrow().group(row as usize)
        }
        #[unsafe(method(tableView:heightOfRow:))]
        fn height(&self, table: &NSTableView, row: isize) -> f64 {
            if self.ivars().rows.borrow().group(row as usize) {
                36.
            } else {
                table.rowHeight()
            }
        }
        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_view(&self, table: &NSTableView, _row: isize) -> Option<Retained<NSTableRowView>> {
            Some(rows::selection_row(table))
        }
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn cell(
            &self,
            table: &NSTableView,
            _col: Option<&NSTableColumn>,
            row: isize,
        ) -> Option<Retained<NSView>> {
            let model = self.ivars();
            model.layouts.set(model.layouts.get() + 1);
            let entry = if model.stress_count.get() > 0 {
                Row::Title(format!("{:06}    Performance sample", row + 1))
            } else {
                model
                    .rows
                    .borrow()
                    .visible(row as usize)
                    .unwrap_or(Row::Title(String::new()))
            };
            let width = _col.map_or(300., |c| c.width());
            let (cell, fresh) = rows::RowView::make(table, &entry, width);
            if fresh {
                model.allocations.set(model.allocations.get() + 1);
            }
            Some(cell)
        }
    }
);

pub struct List {
    pub table: Retained<NSTableView>,
    delegate: Retained<ListDelegate>,
}
impl List {
    pub fn new(parent: &NSView, frame: NSRect, mask: Mask, name: &str) -> Self {
        Self::with_scroll(parent, frame, mask, name, NSScrollView::new(mt()))
    }
    pub fn changes(parent: &NSView, frame: NSRect, mask: Mask) -> Self {
        Self::with_scroll(
            parent,
            frame,
            mask,
            "Changed files",
            file_sections::SectionScroll::make(frame),
        )
    }
    fn with_scroll(
        parent: &NSView,
        frame: NSRect,
        mask: Mask,
        name: &str,
        scroll: Retained<NSScrollView>,
    ) -> Self {
        let this = ListDelegate::alloc(mt()).set_ivars(ListModel::default());
        // SAFETY: NSObject.init is the designated initializer, and the list retains its delegate.
        let delegate: Retained<ListDelegate> = unsafe { msg_send![super(this), init] };
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        place(parent, &scroll, frame, mask);
        let this = KeyTable::alloc(mt()).set_ivars(());
        let bounds = rect(0., 0., frame.size.width, frame.size.height);
        // SAFETY: use NSTableView's frame initializer and retain the same instance.
        let raw: Retained<KeyTable> = unsafe { msg_send![super(this),initWithFrame:bounds] };
        let table = Retained::into_super(raw);
        table.setStyle(NSTableViewStyle::Inset);
        table.setHeaderView(None);
        // Keep section rows in the list. On macOS 27.3 floating group
        // rows left scroll edge effects alive across content replacement.
        // Review's pinned file header is a separate control.
        table.setFloatsGroupRows(false);
        table.setIntercellSpacing(NSSize::new(0., 0.));
        table.setRowHeight(36.);
        table.setAccessibilityLabel(Some(&ns(name)));
        let column =
            NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mt()), ns_string!("title"));
        column.setWidth(frame.size.width - 20.);
        table.addTableColumn(&column);
        table.setColumnAutoresizingStyle(
            NSTableViewColumnAutoresizingStyle::LastColumnOnlyAutoresizingStyle,
        );
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(&*delegate)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*delegate)))
        };
        scroll.setDocumentView(Some(&table));
        Self { table, delegate }
    }
    pub fn load(&self, rows: Vec<String>) {
        self.rows(rows.into_iter().map(Row::Title).collect())
    }
    pub fn rows(&self, rows: Vec<Row>) {
        self.delegate.ivars().rows.replace(ListRows {
            ordinary: rows,
            ..Default::default()
        });
        self.table.reloadData();
    }
    pub fn paths(
        &self,
        files: FileRows,
        headings: Vec<(usize, Row)>,
        source: Arc<Snapshot>,
        review: bool,
    ) {
        self.delegate.ivars().rows.replace(ListRows {
            files: Some(files),
            source: Some(source),
            review,
            headings,
            ..Default::default()
        });
        self.table.reloadData();
        if let Some(scroll) = self
            .table
            .enclosingScrollView()
            .and_then(|v| v.downcast::<file_sections::SectionScroll>().ok())
        {
            let headings = self.delegate.ivars().rows.borrow().headings.clone();
            scroll.install(&self.table, &headings);
        }
    }
    pub fn select(&self, row: usize) {
        if row < self.table.numberOfRows() as usize {
            self.table
                .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
            self.table.scrollRowToVisible(row as isize);
            file_sections::reveal(&self.table, row as isize);
        }
    }
    pub fn stress(&self) {
        self.delegate.ivars().stress_count.set(100_000);
        self.table.reloadData();
    }
    pub fn counts(&self) -> (usize, usize) {
        let m = self.delegate.ivars();
        (m.layouts.get(), m.allocations.get())
    }
}
impl Drop for List {
    fn drop(&mut self) {
        // SAFETY: disconnect both weak callbacks before the Rust owner goes away.
        unsafe {
            self.table.setDelegate(None);
            self.table.setDataSource(None)
        }
    }
}
