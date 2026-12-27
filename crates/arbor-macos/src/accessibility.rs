//! Explicit feedback for the key window. Leave ordinary text navigation to AppKit.
use super::*;
use arbor_app::{ProgressAnnouncements, Slot, operations::Receipt};
use arbor_domain::{Side, patch::Comparison};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Speech {
    pub(super) pending_index: Option<(Arc<Checkout>, &'static str)>,
    transfer: Option<ProgressAnnouncements>,
    #[cfg(debug_assertions)]
    pub(super) sample: (usize, String),
}

impl Window {
    pub(super) fn announce(&mut self, text: &str) {
        self.post_speech(text, NSAccessibilityPriorityLevel::Medium);
    }

    fn post_speech(&mut self, text: &str, priority: NSAccessibilityPriorityLevel) {
        let app = NSApplication::sharedApplication(mt());
        let message = ns(text);
        let number = objc2_foundation::NSNumber::new_isize(priority.0);
        // SAFETY: The application element and both documented user-info
        // values are alive on the main thread through the notification.
        unsafe {
            let info = objc2_foundation::NSDictionary::from_slices(
                &[NSAccessibilityAnnouncementKey, NSAccessibilityPriorityKey],
                &[&*message as &AnyObject, &*number as &AnyObject],
            );
            #[cfg(debug_assertions)]
            if self.probe {
                assert_eq!(info.count(), 2);
                self.speech.sample.0 += 1;
                self.speech.sample.1 = message.to_string();
                return;
            }
            if !self.window.isKeyWindow() {
                return;
            }
            NSAccessibilityPostNotificationWithUserInfo(
                &app,
                NSAccessibilityAnnouncementRequestedNotification,
                Some(&info),
            );
        }
    }

    pub(super) fn announce_marks(&mut self) {
        let Some(notice) = self.detail.as_deref().and_then(gutter::take_notice) else {
            return;
        };
        let Some(Comparison::Change(change)) = self.work.patch.as_ref().map(|p| &p.comparison)
        else {
            return;
        };
        let verb = if change.side == Side::Staged {
            "unstaging"
        } else {
            "staging"
        };
        match notice {
            gutter::MarkChange::Clear => self.announce("Marks cleared. Using the text selection."),
            gutter::MarkChange::Toggle { total: 0, .. } => {
                self.announce("Unmarked. No lines marked. Press Escape to use the text selection.")
            }
            gutter::MarkChange::Toggle { added, total } => {
                let action = if added { "Marked" } else { "Unmarked" };
                let noun = if total == 1 { "line" } else { "lines" };
                self.announce(&format!("{action}. {total} {noun} marked for {verb}."));
            }
        }
    }

    pub(super) fn announce_receipt(&mut self, r: &Receipt) {
        self.speech.pending_index = None;
        if !r.verified {
            // The verification dialog is the single announcement.
            return;
        }
        if let Some(id) = &r.committed {
            self.announce(&format!(
                "{} complete. {}. Show in History is available.",
                r.action,
                id.short()
            ));
        } else if r.diverged.is_some() {
            self.announce("Fetch complete. Choose how to integrate the branches.");
        } else if matches!(
            r.action,
            "Stage changes" | "Unstage changes" | "Update selected index entries"
        ) && let Some(repo) = self.checkout.clone()
        {
            self.speech.pending_index = Some((repo, r.action));
        } else if r.paused {
            self.announce(&format!("{}. Repository operation paused.", r.action));
        } else {
            self.announce(&format!("{} complete.", r.action));
        }
    }

    pub(super) fn announce_index(&mut self, snapshot: &Snapshot) {
        if let Some((repo, action)) = self.speech.pending_index.take()
            && repo == snapshot.repo
        {
            let staged = snapshot
                .status
                .changes
                .iter()
                .filter(|c| c.side == Side::Staged)
                .count();
            let noun = if staged == 1 { "file" } else { "files" };
            self.announce(&format!("{action} complete. {staged} {noun} staged."));
        }
    }

    pub(super) fn transfer_progress(&mut self) {
        let slot = if self.setup.is_some() {
            Slot::Setup
        } else {
            Slot::Write
        };
        let Some(p) = self.session.progress(slot) else {
            self.speech.transfer = None;
            return;
        };
        let now = Instant::now();
        let timer = self
            .speech
            .transfer
            .get_or_insert_with(|| ProgressAnnouncements::new(now));
        if timer.advance(now, p) {
            let message = match p.percent {
                Some(percent) => format!(
                    "{}. {percent} percent. {}",
                    p.phase,
                    p.amount.map(|s| s.to_string()).unwrap_or_default()
                ),
                None => p.phase.to_owned(),
            };
            self.post_speech(&message, NSAccessibilityPriorityLevel::Low);
        }
    }

    pub(super) fn transfer_ended(&mut self) {
        self.speech.transfer = None;
    }
}
