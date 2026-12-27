use super::*;
use arbor_app::{
    Setting,
    operations::{Action, Plan},
};

pub const SETTINGS: isize = 50;
pub const AMEND: isize = 51;
pub const DISCARD: isize = 52;
impl Window {
    pub fn settings_command(&mut self, tag: isize) {
        let Some(s) = self.snapshot.clone() else {
            ask(
                "Git settings",
                "Open a trusted repository to see its effective configuration.",
                &["OK"],
            );
            return;
        };
        match tag {
            SETTINGS => self.open_preferences(true),
            AMEND if self.allowed(AMEND) => self.session.request(Query::Amend(s)),
            DISCARD => self.confirm_discard(&s),
            _ => {}
        }
    }
    fn edit_setting(&mut self, s: Arc<Snapshot>, row: Setting) {
        let safe = |value: &Option<String>| {
            value.as_ref().map_or_else(
                || "Unset".to_owned(),
                |v| arbor_domain::display_bytes(v.as_bytes()),
            )
        };
        let desc = format!(
            "Effective    {}\n{}\n\nRepository    {}\nGlobal    {}",
            row.effective,
            row.origin.as_deref().unwrap_or("No value configured"),
            safe(&row.local),
            safe(&row.global)
        );
        if s.repo.bare {
            ask(&row.key, &desc, &["Close"]);
            return;
        }
        let global = match ask(
            &row.key,
            &desc,
            &["Close", "Edit Repository…", "Edit Global…"],
        ) {
            1 => false,
            2 => true,
            _ => return,
        };
        let before = if global {
            row.global.clone()
        } else {
            row.local.clone()
        };
        let scope = if global {
            "Global · affects other repositories"
        } else {
            "This repository"
        };
        let Some(value) = prompt(&row.key, scope, "New value", "Review…") else {
            return;
        };
        let info = format!(
            "{scope}\n{}\nBefore    {}\nAfter    {}",
            row.key,
            safe(&before),
            arbor_domain::display_bytes(value.as_bytes())
        );
        if ask("Update Git configuration?", &info, &["Cancel", "Save"]) == 1 {
            self.end_preferences();
            self.session.request(Query::Write(Plan::new(
                s,
                Action::Setting {
                    global,
                    key: row.key.clone(),
                    before,
                    value,
                },
            )))
        }
    }
}

use objc2_foundation::NSUserDefaults;
pub const PREFERENCES: isize = 95;
thread_local! {
    // Local to the native probe's main thread. Never change the user's defaults.
    pub static PROBE_SIZE: Cell<Option<f64>> = const {Cell::new(None)};
}

pub fn code_size() -> f64 {
    if let Some(size) = PROBE_SIZE.get() {
        return size;
    }
    match NSUserDefaults::standardUserDefaults().integerForKey(ns_string!("ArborCodeSize")) {
        12 => 12.,
        16 => 16.,
        18 => 18.,
        _ => 14.,
    }
}
pub fn apply_appearance() {
    let style = NSUserDefaults::standardUserDefaults().integerForKey(ns_string!("ArborAppearance"));
    // SAFETY: these are AppKit's built-in appearance constants.
    let named = match style {
        1 => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
        2 => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }),
        _ => None,
    };
    NSApplication::sharedApplication(mt()).setAppearance(named.as_deref())
}
mod sheet;
pub(super) use sheet::{Preferences, is_preference};
