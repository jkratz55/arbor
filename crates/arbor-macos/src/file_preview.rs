//! Read-only file previews shared by resolution and recovery.
use super::*;
use arbor_domain::conflict::Version;

fn preview(buf: &[u8]) -> String {
    if buf.len() <= 2 * 1024 * 1024 && !buf.contains(&0) {
        let shown = arbor_domain::visible::characters;
        return match std::str::from_utf8(buf) {
            Ok(text) => shown(text).collect(),
            // Legacy text is still worth reading, above all for markers.
            Err(_) => format!(
                "Not UTF-8. Unreadable bytes appear as \u{fffd}.\n\n{}",
                shown(&String::from_utf8_lossy(buf)).collect::<String>()
            ),
        };
    }
    use std::fmt::Write;
    let mut out = format!("First {} bytes in hex\n\n", buf.len().min(512));
    for row in buf[..buf.len().min(512)].chunks(12) {
        for b in row {
            let _ = write!(out, "{b:02x} ");
        }
        out.push('\n')
    }
    out
}

pub(super) struct Pane<'a> {
    pub(super) title: &'a str,
    pub(super) detail: String,
    pub(super) bytes: Option<&'a [u8]>,
    pub(super) absent: &'a str,
}
impl<'a> Pane<'a> {
    pub(super) fn disk(title: &'a str, v: Option<Version<'a>>, absent: &'a str) -> Self {
        Self {
            title,
            detail: v.map_or_else(
                || "Absent".into(),
                |v| {
                    format!(
                        "{} bytes  ·  {:04o} on disk  ·  Git {:06o}",
                        v.bytes.len(),
                        v.mode & 0o777,
                        v.git_mode()
                    )
                },
            ),
            bytes: v.map(|v| v.bytes),
            absent,
        }
    }
    pub(super) fn draw(&self, area: &NSView, frame: NSRect) {
        let card = view(frame);
        area.addSubview(&card);
        let w = frame.size.width;
        let h = frame.size.height;
        label(
            &card,
            self.title,
            rect(2., h - 24., w - 4., 21.),
            TOP,
            13.,
            true,
        )
        .setToolTip(Some(&ns(self.title)));
        let meta = label(
            &card,
            &self.detail,
            rect(2., h - 44., w - 4., 20.),
            TOP,
            11.5,
            false,
        );
        meta.setTextColor(Some(&NSColor::secondaryLabelColor()));
        meta.setToolTip(Some(&ns(&self.detail)));
        let surface = NSBox::new(mt());
        surface.setBoxType(NSBoxType::Custom);
        surface.setBorderColor(&NSColor::separatorColor());
        surface.setFillColor(&NSColor::controlBackgroundColor());
        surface.setCornerRadius(7.);
        place(&card, &surface, rect(0., 0., w, h - 50.), FIXED);
        let content = rect(3., 3., w - 6., h - 56.);
        if let Some(bytes) = self.bytes.filter(|b| !b.is_empty()) {
            let text = editor(&card, content, FIXED, false, self.title);
            text.setString(&ns(&preview(bytes)));
            code_style(&text);
        } else {
            let missing = view(content);
            card.addSubview(&missing);
            let (icon, caption) = if self.bytes.is_some() {
                ("doc", "Empty file (0 bytes)")
            } else {
                ("minus.circle", self.absent)
            };
            if let Some(image) =
                NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(icon), None)
            {
                let symbol = NSImageView::imageViewWithImage(&image, mt());
                symbol.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                symbol.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
                place(
                    &missing,
                    &symbol,
                    rect((w - 34.) / 2., (h - 54.) / 2., 28., 28.),
                    FIXED,
                );
            }
            let message = label(
                &missing,
                caption,
                rect(10., (h - 110.) / 2., w - 26., 20.),
                FIXED,
                13.,
                false,
            );
            message.setAlignment(NSTextAlignment::Center);
            message.setTextColor(Some(&NSColor::secondaryLabelColor()));
        }
    }
}
