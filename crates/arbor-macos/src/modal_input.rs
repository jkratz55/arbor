//! Capture exactly what the user approves, before AppKit detaches the
//! field editor. A marked input candidate must never become a Git argument.
use super::*;

pub(super) fn field(panel: &NSAlert, input: &Retained<NSTextField>) -> Option<String> {
    run(panel, Input::Field(input.clone()), None)
}

pub(super) fn text(panel: &NSAlert, input: &Retained<NSTextView>) -> Option<String> {
    run(panel, Input::Text(input.clone()), None)
}

pub(super) fn branch(
    panel: &NSAlert,
    input: &Retained<NSTextField>,
    hint: &Retained<NSTextField>,
    optional: bool,
) -> Option<String> {
    run(
        panel,
        Input::Field(input.clone()),
        Some(Branch {
            normal: hint.stringValue(),
            hint: hint.clone(),
            optional,
        }),
    )
}

enum Input {
    Field(Retained<NSTextField>),
    Text(Retained<NSTextView>),
}

struct Branch {
    hint: Retained<NSTextField>,
    normal: Retained<NSString>,
    optional: bool,
}

struct State {
    input: Input,
    branch: Option<Branch>,
    accept: Retained<NSButton>,
    approved: RefCell<Option<String>>,
}

define_class!(
    // SAFETY: the controls and their weak target/delegate live for a single
    // synchronous modal session, all on AppKit's main thread.
    #[unsafe(super=NSObject)]
    #[thread_kind=MainThreadOnly]
    #[ivars=State]
    struct Approval;
    unsafe impl NSObjectProtocol for Approval {}
    unsafe impl NSTextFieldDelegate for Approval {}
    unsafe impl NSControlTextEditingDelegate for Approval {
        #[unsafe(method(controlTextDidBeginEditing:))]
        fn began(&self, _: &NSNotification) {
            self.configure_editor();
            self.update();
        }
        #[unsafe(method(controlTextDidChange:))]
        fn changed(&self, _: &NSNotification) { self.update(); }
        #[unsafe(method(controlTextDidEndEditing:))]
        fn ended(&self, _: &NSNotification) { self.update(); }
    }
    impl Approval {
        #[unsafe(method(approveText:))]
        fn approve(&self, sender: &NSButton) {
            let app = NSApplication::sharedApplication(mt());
            if app.modalWindow().is_none() || sender.window() != app.modalWindow() {
                return;
            }
            if let Some(value) = self.read() {
                self.ivars().approved.replace(Some(value));
                app.stopModalWithCode(NSAlertSecondButtonReturn);
            } else if self.ivars().branch.is_none() {
                NSBeep();
            }
        }
    }
);

impl Approval {
    fn configure_editor(&self) {
        if let Input::Field(field) = &self.ivars().input
            && let Some(text) = field.currentEditor()
            && let Some(editor) = text.downcast_ref::<NSTextView>()
        {
            editor.setAutomaticQuoteSubstitutionEnabled(false);
            editor.setAutomaticDashSubstitutionEnabled(false);
            editor.setAutomaticSpellingCorrectionEnabled(false);
            editor.setAutomaticTextReplacementEnabled(false);
            editor.setAutomaticTextCompletionEnabled(false);
        }
    }

    fn update(&self) {
        if self.ivars().branch.is_some() {
            self.read();
        }
    }

    fn read(&self) -> Option<String> {
        let state = self.ivars();
        let field = match &state.input {
            Input::Text(editor) => {
                return (!NSTextInputClient::hasMarkedText(&**editor))
                    .then(|| editor.string().to_string());
            }
            Input::Field(field) => field,
        };
        let (marked, value) = if let Some(active) = field.currentEditor() {
            let view = active.downcast_ref::<NSTextView>()?;
            (NSTextInputClient::hasMarkedText(view), view.string())
        } else {
            (false, field.stringValue())
        };
        let Some(branch) = &state.branch else {
            return (!marked).then(|| value.to_string());
        };
        let name = value.to_string();
        let error = if marked {
            Some("Finish composing the branch name before continuing.")
        } else if name.is_empty() && branch.optional {
            None
        } else {
            arbor_domain::branch::validate(&name).err()
        };
        let note = error.map(ns).unwrap_or_else(|| branch.normal.clone());
        branch.hint.setStringValue(&note);
        branch.hint.setToolTip(Some(&note));
        field.setAccessibilityHelp(Some(&note));
        let color = if error.is_some() {
            remove_color()
        } else {
            secondary_color()
        };
        branch.hint.setTextColor(Some(&color));
        // Unmarking can finish without another edit notification. Re-read
        // on every click, including after committing a candidate unchanged.
        state.accept.setEnabled(error.is_none() || marked);
        error.is_none().then_some(name)
    }
}

fn run(panel: &NSAlert, input: Input, branch: Option<Branch>) -> Option<String> {
    let accept = panel.buttons().objectAtIndex(1);
    let this = Approval::alloc(mt()).set_ivars(State {
        input,
        branch,
        accept: accept.clone(),
        approved: RefCell::new(None),
    });
    // SAFETY: NSObject's designated initializer, with initialized ivars.
    let target: Retained<Approval> = unsafe { msg_send![super(this), init] };
    let state = target.ivars();
    // SAFETY: target lives until after both callbacks are detached.
    // approveText: takes one button and returns void.
    unsafe {
        if let Input::Field(field) = &state.input {
            field.setAutomaticTextCompletionEnabled(false);
            field.setDelegate(Some(ProtocolObject::from_ref(&*target)));
        }
        accept.setTarget(Some(&target));
        accept.setAction(Some(sel!(approveText:)));
    }
    target.update();
    let result = panel.runModal();
    // SAFETY: disconnect the weak callbacks before releasing the target.
    unsafe {
        if let Input::Field(field) = &state.input {
            field.setDelegate(None);
        }
        accept.setAction(None);
        accept.setTarget(None);
    }
    if result == NSAlertSecondButtonReturn {
        state.approved.take()
    } else {
        None
    }
}
