//! Resolver text is always plain source. Line numbers and emphasis are
//! drawn from TextKit's actual line fragments and never enter the pasteboard.
use super::*;
use objc2_foundation::{NSArray, NSDictionary, NSUndoManager, NSValue};

#[derive(Clone, Copy)]
pub(super) enum Mark {
    Left,
    Right,
    Decision,
}

struct State {
    undo: Retained<NSUndoManager>,
    // UTF-16 units before and after the active span. Changes within the
    // span shift its end, including edits performed by the native undo stack.
    span: Cell<Option<(usize, usize, Mark)>>,
    first: Cell<usize>,
    starts: RefCell<Vec<usize>>,
}

define_class!(
    // SAFETY: a main-thread NSTextView using its own undo manager and
    // text storage. The overrides keep native text input and layout.
    #[unsafe(super=NSTextView)]
    #[thread_kind=MainThreadOnly]
    #[ivars=State]
    struct ResolutionEditor;
    unsafe impl NSObjectProtocol for ResolutionEditor {}
    impl ResolutionEditor{
        #[unsafe(method_id(undoManager))]
        fn resolution_undo(&self)->Option<Retained<NSUndoManager>>{Some(self.ivars().undo.clone())}

        #[unsafe(method(shouldChangeTextInRange:replacementString:))]
        fn allow_edit(&self,range:NSRange,value:Option<&NSString>)->bool{
            if !self.permits(range){return false.into();}
            // SAFETY: pass AppKit's original range and optional replacement through.
            unsafe {msg_send![super(self),shouldChangeTextInRange:range,replacementString:value]}
        }

        #[unsafe(method(shouldChangeTextInRanges:replacementStrings:))]
        fn allow_batch(&self,ranges:&NSArray<NSValue>,values:Option<&NSArray<NSString>>)->bool{
            for i in 0..ranges.count(){
                // SAFETY: NSTextView supplies NSValues wrapping NSRanges here.
                let range=unsafe {ranges.objectAtIndex(i).rangeValue()};
                if !self.permits(range){return false.into();}
            }
            // SAFETY: original parameters passed unchanged to NSTextView.
            unsafe {msg_send![super(self),shouldChangeTextInRanges:ranges,replacementStrings:values]}
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self,sender:Option<&AnyObject>){
            if let Some((range,Mark::Decision))=self.active(){
                self.setSelectedRange(range);
            }else{
                // SAFETY: preserve the standard action for read-only inputs and final review.
                unsafe{let _:()=msg_send![super(self),selectAll:sender];}
            }
        }

        #[unsafe(method(didChangeText))]
        fn changed(&self){
            // SAFETY: notify the native text system after an edit.
            unsafe{let _:()=msg_send![super(self),didChangeText];}
            self.lines(&self.string().to_string());
        }
        #[unsafe(method(drawViewBackgroundInRect:))]
        fn background(&self,dirty:NSRect){
            // SAFETY: pass through the drawing rectangle in view coordinates.
            unsafe{let _:()=msg_send![super(self),drawViewBackgroundInRect:dirty];}
            self.gutter(dirty);
        }
    }
);

impl ResolutionEditor {
    fn lines(&self, text: &str) {
        let mut starts = vec![0];
        for (n, c) in text.encode_utf16().enumerate() {
            if c == 10 {
                starts.push(n + 1);
            }
        }
        self.ivars().starts.replace(starts);
        self.setNeedsDisplay(true);
    }
    fn active(&self) -> Option<(NSRange, Mark)> {
        let (before, after, kind) = self.ivars().span.get()?;
        let length = self
            .string()
            .length()
            .checked_sub(before.saturating_add(after))?;
        Some((NSRange::new(before, length), kind))
    }
    fn permits(&self, change: NSRange) -> bool {
        if self.ivars().span.get().is_none() {
            return true;
        }
        self.active().is_some_and(|(r, kind)| {
            matches!(kind, Mark::Decision)
                && change.location >= r.location
                && change.location.saturating_add(change.length) <= r.location + r.length
        })
    }

    fn gutter(&self, dirty: NSRect) {
        if self.ivars().starts.borrow().is_empty() {
            return;
        }
        // SAFETY: this subclass owns its TextKit 1 managers on the main thread.
        let (Some(layout), Some(container)) = (unsafe { self.layoutManager() }, unsafe {
            self.textContainer()
        }) else {
            return;
        };
        let origin = self.textContainerOrigin();
        let region = self.active();
        let visible = layout.glyphRangeForBoundingRect_inTextContainer(
            rect(
                0.,
                dirty.origin.y - origin.y,
                self.bounds().size.width,
                dirty.size.height,
            ),
            &container,
        );
        let mut index = visible.location;
        let end = index
            .saturating_add(visible.length)
            .min(layout.numberOfGlyphs());
        let font = NSFont::monospacedDigitSystemFontOfSize_weight((code_size() - 2.).max(10.), 0.);
        let color = NSColor::secondaryLabelColor();
        // SAFETY: the font and color objects match the two AppKit attribute keys.
        let attributes = unsafe {
            NSDictionary::from_slices(
                &[NSFontAttributeName, NSForegroundColorAttributeName],
                &[&*font as &AnyObject, &*color as &AnyObject],
            )
        };
        if self.ivars().first.get() == 0 && self.string().length() == 0 {
            // SAFETY: this is a visual hint. No placeholder enters source text.
            unsafe {
                ns_string!("No lines on this side")
                    .drawAtPoint_withAttributes(origin, Some(&attributes));
            }
        }
        if let Some((r, Mark::Decision)) = region
            && r.length == 0
        {
            // An insertion point has no glyph to shade. Draw a rule before
            // the next protected line or at the end of the document.
            let y = if r.location < self.string().length() {
                let i = layout.glyphIndexForCharacterAtIndex(r.location);
                // SAFETY: the character exists. No out pointer is required.
                unsafe {
                    layout.lineFragmentRectForGlyphAtIndex_effectiveRange(i, std::ptr::null_mut())
                }
                .origin
                .y
            } else {
                layout.extraLineFragmentRect().origin.y
            };
            NSColor::systemOrangeColor().setFill();
            NSBezierPath::fillRect(rect(0., y + origin.y - 1., self.bounds().size.width, 2.));
        }
        while index < end {
            let mut run = NSRange::new(0, 0);
            // SAFETY: index is a valid glyph and run is writable for this call.
            let frame =
                unsafe { layout.lineFragmentRectForGlyphAtIndex_effectiveRange(index, &mut run) };
            let next = run.location.saturating_add(run.length);
            if next <= index || run.length == 0 {
                break;
            }
            index = next;
            let pos = layout.characterIndexForGlyphAtIndex(run.location);
            let y = frame.origin.y + origin.y;
            if let Some((r, kind)) = region
                && pos >= r.location
                && pos < r.location + r.length
            {
                let tint = match kind {
                    Mark::Left => NSColor::systemBlueColor(),
                    Mark::Right => NSColor::systemTealColor(),
                    Mark::Decision => NSColor::systemOrangeColor(),
                };
                tint.colorWithAlphaComponent(0.15).setFill();
                let stop = r.location + r.length;
                let width = if stop < self.string().length()
                    && layout.glyphIndexForCharacterAtIndex(stop) < next
                {
                    origin.x
                        + frame.origin.x
                        + layout
                            .locationForGlyphAtIndex(layout.glyphIndexForCharacterAtIndex(stop))
                            .x
                } else {
                    self.bounds().size.width
                };
                NSBezierPath::fillRect(rect(0., y, width, frame.size.height));
                tint.setFill();
                NSBezierPath::fillRect(rect(0., y, 3., frame.size.height));
            }
            let Ok(line) = self.ivars().starts.borrow().binary_search(&pos) else {
                continue;
            };
            if self.ivars().first.get() == 0 {
                continue;
            }
            let number = ns(&(self.ivars().first.get() + line).to_string());
            // SAFETY: drawing in a live view using the matching attributes above.
            unsafe {
                let size = number.sizeWithAttributes(Some(&attributes));
                number.drawAtPoint_withAttributes(
                    NSPoint::new(
                        origin.x - size.width - 8.,
                        y + (frame.size.height - size.height) / 2.,
                    ),
                    Some(&attributes),
                );
            }
        }
    }
}

pub(super) fn mount(
    parent: &NSView,
    frame: NSRect,
    editable: bool,
    label: &str,
) -> Retained<NSTextView> {
    let undo = NSUndoManager::new(mt());
    undo.setLevelsOfUndo(100);
    let this = ResolutionEditor::alloc(mt()).set_ivars(State {
        undo,
        span: Cell::new(None),
        first: Cell::new(1),
        starts: RefCell::new(Vec::new()),
    });
    // SAFETY: initialize the main-thread subclass with its own TextKit 1 stack.
    let text: Retained<ResolutionEditor> =
        unsafe { msg_send![super(this),initUsingTextLayoutManager:false] };
    let view = mount_editor(
        parent,
        frame,
        WIDE | TALL,
        editable,
        label,
        Retained::into_super(text),
    );
    view.setUsesFindBar(true);
    code_style(&view);
    view
}

/// Typed and pasted text takes its style from the text beside it, or from the
/// typing attributes. Set both, or its tabs would not line up.
fn code_style(view: &NSTextView) {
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

pub(super) fn present(view: &NSTextView, text: &str, first: usize, span: Option<(NSRange, Mark)>) {
    let v = view
        .downcast_ref::<ResolutionEditor>()
        .expect("resolver editor");
    v.ivars().span.set(None);
    v.setString(&ns(text));
    code_style(view);
    v.ivars().first.set(first);
    v.lines(text);
    let digits = (first + v.ivars().starts.borrow().len())
        .to_string()
        .len()
        .max(3);
    v.setTextContainerInset(NSSize::new((digits as f64) * code_size() * 0.64 + 16., 10.));
    if let Some((r, kind)) = span {
        // A span outside the text leaves no part of it editable.
        let end = r.location.saturating_add(r.length);
        let suffix = v.string().length().checked_sub(end).unwrap_or(usize::MAX);
        v.ivars().span.set(Some((r.location, suffix, kind)));
    }
    let mut range = span.map_or(NSRange::new(0, 0), |(r, _)| r);
    range.location = range.location.min(v.string().length());
    v.setSelectedRange(NSRange::new(range.location, 0));
    v.scrollRangeToVisible(NSRange::new(0, 0));
    v.scrollRangeToVisible(NSRange::new(range.location, 0));
    v.setNeedsDisplay(true);
}

pub(super) fn selection(view: &NSTextView) -> Option<NSRange> {
    view.downcast_ref::<ResolutionEditor>()?
        .active()
        .map(|(r, _)| r)
}
