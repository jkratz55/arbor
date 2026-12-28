//! Native commit fields, multiline paste, and adaptive description layout.
use super::*;

define_class!(
    // SAFETY: both views are main-thread only and belong to one composer.
    #[unsafe(super=NSTextView)]
    #[thread_kind=MainThreadOnly]
    #[ivars=Retained<NSTextView>]
    pub struct SummaryEditor;
    unsafe impl NSObjectProtocol for SummaryEditor {}
    impl SummaryEditor{
        #[unsafe(method(paste:))]
        fn paste_action(&self,sender:Option<&AnyObject>){
            let board=NSPasteboard::generalPasteboard();
            // SAFETY: AppKit's public pasteboard type is an immutable NSString.
            if let Some(value)=board.stringForType(unsafe{NSPasteboardTypeString})
                &&self.paste_multiline(&value.to_string()){return}
            // SAFETY: forward the unmodified standard paste action to the native text view.
            unsafe{let _:()=msg_send![super(self),paste:sender];}
        }
    }
);

define_class!(
    // SAFETY: AppKit field retaining a single native field editor on the main thread.
    #[unsafe(super=NSTextField)]
    #[thread_kind=MainThreadOnly]
    #[ivars=Retained<SummaryEditor>]
    pub struct SummaryField;
    unsafe impl NSObjectProtocol for SummaryField {}
);

impl SummaryEditor {
    pub fn paste_multiline(&self, source: &str) -> bool {
        if !source.contains(['\r', '\n']) || NSTextInputClient::hasMarkedText(&**self) {
            return false;
        }
        let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
        let Some((summary, rest)) = normalized.split_once('\n') else {
            return false;
        };
        let body = self.ivars();
        if NSTextInputClient::hasMarkedText(&**body) {
            return false;
        }
        let empty = self.string().length() == 0;
        let next = if empty {
            ns(summary)
        } else {
            ns(&normalized.replace('\n', " "))
        };
        let tail = rest.strip_prefix('\n').unwrap_or(rest);
        let existing = body.string();
        let prefix = if !empty || tail.is_empty() {
            None
        } else if existing.length() == 0 {
            Some(ns(tail))
        } else {
            Some(ns(&format!("{tail}\n\n")))
        };
        let Some(undo) = self.undoManager() else {
            return false;
        };
        if prefix.is_some() && body.undoManager().as_ref() != Some(&undo) {
            return false;
        }
        self.breakUndoCoalescing();
        body.breakUndoCoalescing();
        undo.beginUndoGrouping();
        let range = NSTextInputClient::selectedRange(&**self);
        let start = NSRange::new(0, 0);
        if self.shouldChangeTextInRange_replacementString(range, Some(&next))
            && prefix
                .as_ref()
                .is_none_or(|p| body.shouldChangeTextInRange_replacementString(start, Some(p)))
        {
            self.replaceCharactersInRange_withString(range, &next);
            self.setSelectedRange(NSRange::new(range.location + next.length(), 0));
            self.didChangeText();
            if let Some(prefix) = prefix {
                body.replaceCharactersInRange_withString(start, &prefix);
                body.didChangeText();
            }
            undo.setActionName(ns_string!("Paste Commit Message"));
        }
        undo.endUndoGrouping();
        self.breakUndoCoalescing();
        body.breakUndoCoalescing();
        true
    }
}

pub fn field(body: &Retained<NSTextView>) -> Retained<NSTextField> {
    let this = SummaryEditor::alloc(mt()).set_ivars(body.clone());
    // SAFETY: initialize the main-thread field editor with the same text layout
    // engine as the body. Its initial frame is zero until set below.
    let editor: Retained<SummaryEditor> =
        unsafe { msg_send![super(this),initUsingTextLayoutManager:false] };
    editor.setFrame(rect(0., 0., 100., 24.));
    editor.setFieldEditor(true);
    editor.setRichText(false);
    editor.setAllowsUndo(true);
    editor.setAutomaticQuoteSubstitutionEnabled(false);
    editor.setAutomaticDashSubstitutionEnabled(false);
    let this = SummaryField::alloc(mt()).set_ivars(editor);
    // SAFETY: designated main-thread frame initializer, ivars set above.
    let field: Retained<SummaryField> =
        unsafe { msg_send![super(this),initWithFrame:rect(0.,0.,100.,24.)] };
    field.setUsesSingleLineMode(true);
    field.setPlaceholderString(Some(ns_string!("Summary")));
    field.setAccessibilityLabel(Some(ns_string!("Commit summary")));
    Retained::into_super(field)
}

define_class!(
    // SAFETY: This main-thread NSTextView subclass only adds a drawing pass.
    #[unsafe(super=NSTextView)]
    #[thread_kind=MainThreadOnly]
    #[ivars=()]
    struct DescriptionView;
    unsafe impl NSObjectProtocol for DescriptionView {}
    impl DescriptionView {
        #[unsafe(method(drawRect:))]
        fn draw(&self,dirty:NSRect) {
            // SAFETY: AppKit supplied the invalidated region for this text view.
            unsafe { let _:()=msg_send![super(self),drawRect:dirty]; }
            if self.string().length()!=0 || NSTextInputClient::hasMarkedText(&**self) {return}
            let Some(font)=self.font() else{return};
            let color=NSColor::secondaryLabelColor();
            let mut origin=self.textContainerOrigin();
            // SAFETY: The view owns its TextKit container on the main thread.
            // Each drawing attribute has its corresponding AppKit value type.
            unsafe {
                if let Some(container)=self.textContainer(){origin.x+=container.lineFragmentPadding();}
                let attributes=objc2_foundation::NSDictionary::from_slices(
                    &[NSFontAttributeName,NSForegroundColorAttributeName],
                    &[&*font as &AnyObject,&*color as &AnyObject]);
                prompt().drawAtPoint_withAttributes(origin,Some(&attributes));
            }
        }
    }
);

fn prompt() -> &'static NSString {
    ns_string!("Add a description…")
}

pub fn description(parent: &NSView, frame: NSRect) -> Retained<NSTextView> {
    let this = DescriptionView::alloc(mt()).set_ivars(());
    // SAFETY: Designated initializer for a main-thread TextKit 1 view.
    let view: Retained<DescriptionView> =
        unsafe { msg_send![super(this),initUsingTextLayoutManager:false] };
    let text = widgets::mount_editor(
        parent,
        frame,
        WIDE,
        true,
        "Commit description",
        Retained::into_super(view),
    );
    text.setFont(Some(&NSFont::systemFontOfSize(14.)));
    text.setAccessibilityPlaceholderValue(Some(prompt()));
    text.setTextContainerInset(NSSize::new(4., 6.));
    text
}

/// Ask TextKit about visual lines, including the insertion row after a final
/// newline. Request only the area the composer can display before scrolling.
fn description_height(body: &NSTextView, limit: f64) -> f64 {
    if body.string().length() == 0 {
        return 70.;
    }
    // SAFETY: The editor and its TextKit 1 objects stay on the main thread.
    let (Some(layout), Some(container)) = (unsafe { body.layoutManager() }, unsafe {
        body.textContainer()
    }) else {
        return 70.;
    };
    layout.ensureLayoutForBoundingRect_inTextContainer(
        rect(0., 0., body.bounds().size.width, limit),
        &container,
    );
    let used = layout.usedRectForTextContainer(&container);
    let last = layout.extraLineFragmentUsedRect();
    let end = (used.origin.y + used.size.height).max(last.origin.y + last.size.height);
    (end + body.textContainerInset().height * 2. + 4.)
        .ceil()
        .max(70.)
}

pub const SHOW_BODY: isize = 157;
pub struct Layout {
    pub pane: Retained<NSView>,
    pub empty: std::cell::Cell<bool>,
    pub border: Retained<NSBox>,
    pub heading: Retained<NSTextField>,
    pub expand: Retained<NSButton>,
    pub list: Retained<NSScrollView>,
}
/// Undo entries refer to the text they changed. Replaying one after that text
/// was replaced raises an exception and leaves the window's undo stuck.
pub(super) fn forget_undo(view: &NSView) {
    if let Some(manager) = view.undoManager() {
        manager.removeAllActions();
    }
}

impl Compose {
    /// Call only after the draft has been sampled or a session departure
    /// accepted. TextKit may keep detached storage until a later event. Break
    /// the connection to the sampler before emptying the retired controls.
    pub(super) fn retire_fields(&mut self) {
        let subject = self.subject.take();
        let body = self.body.take();
        self.layout = None;
        self.commit = None;
        self.count = None;
        self.buttons.clear();
        if let Some(field) = subject {
            if field.currentEditor().is_some() {
                field.abortEditing();
            }
            forget_undo(&field);
            field.setStringValue(ns_string!(""));
            if let Some(summary) = field.downcast_ref::<SummaryField>() {
                summary.ivars().setString(ns_string!(""));
            }
        }
        if let Some(view) = body {
            forget_undo(&view);
            view.setString(ns_string!(""));
        }
    }

    /// Resize the existing controls in place so a marked input range and undo
    /// groups survive window resizing. Never hide a non-empty description.
    pub fn layout_message(&self) {
        let (Some(area), Some(subject), Some(body), Some(count)) =
            (&self.layout, &self.subject, &self.body, &self.count)
        else {
            return;
        };
        let Some(scroll) = body.enclosingScrollView() else {
            return;
        };
        let height = area.pane.bounds().size.height;
        let empty = body.string().length() == 0;
        if area.empty.replace(empty) != empty {
            body.setNeedsDisplay(true);
        }
        let active = body
            .window()
            .and_then(|w| w.firstResponder())
            .is_some_and(|r| std::ptr::eq(&*r as &AnyObject, &**body as &AnyObject));
        let folded = height < 588. && !self.expanded && !active && empty;
        let y = if folded {
            154.
        } else {
            let cap = (height * 0.45).floor();
            (163. + description_height(body, cap - 163.)).min(cap)
        };
        area.expand.setHidden(!folded);
        scroll.setHidden(folded);
        let list = area.list.frame();
        if (list.origin.y - y).abs() < 0.5 {
            return;
        }
        area.list.setFrame(rect(
            list.origin.x,
            y,
            list.size.width,
            list.size.height + list.origin.y - y,
        ));
        let move_y =
            |v: &NSView, dy: f64| v.setFrameOrigin(NSPoint::new(v.frame().origin.x, y + dy));
        move_y(&area.border, -2.);
        move_y(&area.heading, -35.);
        move_y(&area.expand, -38.);
        move_y(count, -35.);
        move_y(subject, -71.);
        if !folded {
            scroll.setFrameSize(NSSize::new(scroll.frame().size.width, y - 163.));
            body.setMinSize(NSSize::new(0., scroll.contentSize().height));
        }
    }
}
