use super::*;
impl Window {
    pub(crate) fn message_probe(&mut self) {
        use std::time::Duration;
        const AMENDED: &str = "Cap retry delays\n\nLimit the wait to 5 s. 📎";
        const MERGED: &str = "Merge retry logging\n\nInclude the timeout trace.";
        assert!(
            self.probe_start.elapsed() < Duration::from_secs(42),
            "Timeout at message step {}",
            self.ticks
        );
        self.selection_changed();
        let Some(s) = self.snapshot.clone() else {
            return;
        };
        if [
            Slot::Status,
            Slot::Draft,
            Slot::Write,
            Slot::Inventory,
            Slot::Detail,
            Slot::ReviewDraft,
        ]
        .into_iter()
        .any(|v| self.session.pending(v))
        {
            return;
        }
        let is_editing = self.work.message.is_some();
        if matches!(
            self.ticks,
            1220 | 1224 | 1226 | 1230 | 1232 | 1234 | 1237 | 1239 | 1240
        ) {
            if is_editing {
                return;
            }
            if self.ticks > 1220 {
                assert_eq!(self.work.compose.message, "Ordinary draft\n\n");
            }
            match self.ticks {
                1220 => {
                    self.work
                        .compose
                        .subject
                        .as_ref()
                        .unwrap()
                        .setStringValue(ns_string!("Ordinary draft"));
                    assert!(self.allowed(AMEND));
                    self.command(AMEND);
                }
                1224 => {
                    assert!(self.work.committed.is_none());
                    let path = s.repo.root.canonical.clone();
                    self.command(LIBRARY);
                    assert!(self.checkout.is_none());
                    self.session.request(Query::Inspect(path));
                    self.ticks = 1240;
                    return;
                }
                1240 => {
                    self.command(AMEND);
                    self.ticks = 1225;
                    return;
                }
                1226 | 1230 | 1232 => {
                    assert!(self.work.committed.is_some() && self.allowed(MERGE));
                    let name = if self.ticks == 1230 {
                        "refs/heads/docs"
                    } else {
                        "refs/heads/topic"
                    };
                    let tip = s
                        .refs
                        .iter()
                        .find(|r| r.name == name.as_bytes())
                        .unwrap()
                        .tip
                        .clone();
                    self.edit_merge(s, tip);
                }
                1234 | 1237 => {
                    assert!(self.allowed(AMEND));
                    self.command(AMEND);
                }
                1239 => {
                    assert!(s.status.changes.is_empty());
                    self.stop_probe();
                    self.ticks += 1;
                    return;
                }
                _ => unreachable!(),
            }
        } else {
            if self.ticks > 1239 {
                return;
            }
            let Some(edit) = &self.work.message else {
                return;
            };
            let Some(sheet) = &edit.sheet else { return };
            if !sheet.alert.window().isVisible() || sheet.result.get().is_some() {
                return;
            }
            let value = sheet.text.string().to_string();
            let click = |index| {
                let button = sheet.alert.buttons().objectAtIndex(index);
                assert!(button.isEnabled());
                // SAFETY: the button belongs to this active fixture sheet.
                unsafe { button.performClick(None) }
            };
            match self.ticks {
                1221 | 1227 => {
                    if self.ticks == 1221 {
                        assert_eq!(value, "Add a cap")
                    } else {
                        assert!(value.is_empty())
                    }
                    assert!(!self.allowed(COMMIT));
                    sheet.text.setString(ns_string!("Reject this edit"));
                    if self.ticks == 1221 {
                        click(1);
                    }
                }
                1222 | 1228 => {
                    if edit.failure.is_none() {
                        return;
                    }
                    assert_eq!(value, "Reject this edit");
                    assert!(!self.session.pending(Slot::Write));
                    assert_eq!(edit.record.as_ref().unwrap().revision, 0);
                    sheet
                        .text
                        .setString(&ns(if self.ticks == 1222 { AMENDED } else { MERGED }));
                }
                1223 | 1225 | 1229 | 1233 => {
                    let expected = if self.ticks < 1226 { AMENDED } else { MERGED };
                    assert_eq!(value, expected);
                    if edit.record.as_ref().unwrap().message != expected {
                        return;
                    }
                    if matches!(self.ticks, 1225 | 1233) {
                        let content = sheet.alert.window().contentView().unwrap();
                        let bg = NSBox::new(mt());
                        bg.setBoxType(NSBoxType::Custom);
                        bg.setBorderWidth(0.);
                        bg.setFillColor(&NSColor::windowBackgroundColor());
                        bg.setFrame(content.bounds());
                        content.addSubview_positioned_relativeTo(
                            &bg,
                            NSWindowOrderingMode::Below,
                            None,
                        );
                        self.capture_view(
                            if self.ticks == 1225 {
                                "amend-draft"
                            } else {
                                "merge-draft"
                            },
                            &content,
                        );
                        bg.removeFromSuperview();
                    }
                    click(1)
                }
                1235 => {
                    assert_eq!(value, MERGED);
                    sheet.text.setString(ns_string!("Temporary follow-up"));
                }
                1236 => {
                    if edit.record.as_ref().unwrap().message != "Temporary follow-up" {
                        return;
                    }
                    click(2);
                }
                1238 => {
                    assert_eq!(value, MERGED);
                    assert!(edit.record.as_ref().unwrap().message.is_empty());
                    click(0);
                }
                1231 => {
                    assert!(value.is_empty());
                    sheet.text.setString(ns_string!("Merge documentation"));
                    click(0)
                }
                _ => unreachable!(),
            }
        }
        eprintln!("Native message step {} passed", self.ticks);
        self.ticks += 1;
    }
}
