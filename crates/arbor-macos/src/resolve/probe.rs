use super::*;
use objc2_foundation::{NSArray, NSValue};

impl Window {
    pub(super) fn probe_context_editing(&mut self) {
        let r = self.resolver.as_ref().unwrap();
        let text = r.controls.result.clone();
        let context = r.context.clone().unwrap();
        let current = r.decisions.text().unwrap().to_string();
        let content = || text.string().to_string();
        let initial = context.display(&current);
        assert_eq!(content(), initial);
        assert!(!context.before.is_empty() && !context.after.is_empty());
        assert!(r.data.sources[1].starts_with(&r.controls.inputs[0].string().to_string()));
        let region = code::selection(&text).unwrap();
        assert_eq!(region.location, context.before.encode_utf16().count());
        assert_eq!(region.length, current.encode_utf16().count());
        let end = region.location + region.length;
        let ranges = [
            NSRange::new(0, 1),
            NSRange::new(region.location - 1, 2),
            NSRange::new(end, 1),
            NSRange::new(end + 1, 0),
        ];
        for range in ranges {
            assert!(!text.shouldChangeTextInRange_replacementString(range, Some(ns_string!("x"))));
        }
        // SAFETY: these are real ranges in the presented string, wrapped for the
        // NSTextView multi-replacement API. No clipboard interaction.
        unsafe {
            let batch = NSArray::from_retained_slice(&[
                NSValue::valueWithRange(ranges[0]),
                NSValue::valueWithRange(region),
            ]);
            let values = NSArray::from_slice(&[ns_string!("forbidden"), ns_string!("replacement")]);
            assert!(!text.shouldChangeTextInRanges_replacementStrings(&batch, Some(&values)));
            text.selectAll(None);
        }
        assert_eq!(NSTextInputClient::selectedRange(&*text), region);
        assert!(self.allowed(ACCEPT_REGION) && !self.allowed(SAVE_RESULT));
        let menu = NSApplication::sharedApplication(mt())
            .mainMenu()
            .unwrap()
            .itemArray()
            .iter()
            .filter_map(|i| i.submenu())
            .find_map(|m| m.itemWithTag(RESOLUTION_MENU).and_then(|i| i.submenu()))
            .unwrap();
        assert!(self.validate_item(&menu.itemWithTag(ACCEPT_REGION).unwrap()));
        assert!(!self.validate_item(&menu.itemWithTag(SAVE_RESULT).unwrap()));
        self.command(PALETTE);
        self.check_resolution_palette(ACCEPT_REGION, SAVE_RESULT);
        self.command(DISMISS);
        assert_eq!(NSTextInputClient::selectedRange(&*text), region);
        let replace = |value: &str| {
            let active = code::selection(&text).unwrap();
            let string = ns(value);
            assert!(text.shouldChangeTextInRange_replacementString(active, Some(&string)));
            text.replaceCharactersInRange_withString(active, &string);
            text.didChangeText();
            assert_eq!(content(), context.display(value));
        };
        replace("手動 🦀\nsecond line\n");
        self.command(NEXT);
        self.command(PREVIOUS);
        assert_eq!(content(), context.display("手動 🦀\nsecond line\n"));
        replace("");
        assert_eq!(code::selection(&text).unwrap().length, 0);
        self.capture("resolve-empty");
        replace("edited without newline");
        self.command(BOTH);
        let pair = &self.resolver.as_ref().unwrap().data.proposal.regions[0];
        let both = pair.materialize(Choice::Both);
        let reverse = pair.materialize(Choice::Reverse);
        assert_eq!(content(), context.display(&both));
        self.command(REVERSE);
        assert_eq!(content(), context.display(&reverse));
        self.command(TAKE_LEFT);
        assert_eq!(content(), initial);
        self.window.makeFirstResponder(Some(&text));
        // SAFETY: use an NSString and insert a temporary, two-unit marked
        // selection at the start of the writable region.
        unsafe {
            NSTextInputClient::setMarkedText_selectedRange_replacementRange(
                &*text,
                ns_string!("試験"),
                NSRange::new(2, 0),
                NSRange::new(region.location, 0),
            );
        }
        assert!(self.composing() && !self.allowed(ACCEPT_REGION));
        self.command(ACCEPT_REGION);
        assert_eq!(self.resolver.as_ref().unwrap().decisions.remaining(), 2);
        NSTextInputClient::unmarkText(&*text);
        self.command(TAKE_LEFT);
        self.command(NEXT);
        self.command(PREVIOUS);
        assert_eq!(content(), initial);
        eprintln!(
            "Resolver protected context, multi-range refusal, Select All, Unicode navigation, empty region, both orders, marked text, menus and command palette passed."
        );
    }
}

impl Window {
    pub(super) fn probe_resolution_stop(
        &mut self,
        stop: &arbor_app::operations::ResolutionStop,
        alert: &NSAlert,
    ) {
        use arbor_app::operations::ResolutionState;
        assert_eq!(self.ticks, 325);
        let (state, name) = match std::env::var("ARBOR_RESOLUTION_EXIT").unwrap().as_str() {
            "before" => (ResolutionState::Unresolved, "resolve-save-only"),
            "after" => (ResolutionState::Unconfirmed, "resolve-check-index"),
            _ => panic!("Unexpected interruption"),
        };
        assert_eq!(stop.state, state);
        alert.layout();
        assert!(
            alert
                .informativeText()
                .to_string()
                .contains(state.summary())
        );
        self.capture_alert(name, alert);
        recovery::probe_press(alert, 0, "Keep Draft Open");
        assert_eq!(alert.runModal(), 1000);
        let r = self.resolver.as_mut().unwrap();
        assert!(r.stale && r.controls.result.isEditable() && !r.controls.save.isEnabled());
        assert!(
            r.controls
                .operation
                .stringValue()
                .to_string()
                .contains("Reload to check Git status")
        );
        assert_eq!(
            r.controls.files_title.stringValue().to_string(),
            "Files at opening"
        );
        assert_eq!(r.controls.status.stringValue().to_string(), state.summary());
        assert_eq!(
            r.draft(),
            std::fs::read_to_string(r.s.repo.root.canonical.parent().unwrap().join("draft.txt"))
                .unwrap()
        );
        assert!(self.allowed(EXPORT_DRAFT) && self.allowed(REFRESH) && !self.allowed(SAVE_RESULT));
        self.command(SAVE_RESULT);
        assert!(!self.session.pending(Slot::Write));
        self.capture(&format!("{name}-draft"));
        eprintln!(
            "Verified {state:?} after the working file save. Kept the draft, blocked repeat writes and allowed export."
        );
        // The exported draft is already verified above. Leave the editor to inspect Git.
        self.resolver = None;
        self.session.invalidate(Slot::Inventory);
        self.snapshot = None;
        self.ticks = 348;
        self.refresh();
    }
}
