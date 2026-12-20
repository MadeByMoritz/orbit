// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The language of the desktop, in one place for all of its programs.
//!
//! Every program calls [`apply`] at its start and again when the settings
//! watcher reports a change, and rebuilds its texts when the answer is
//! `true`. Programs of others learn the choice through the variable
//! `LANGUAGE`, which gettext, GTK, Qt and Chromium read.

use std::sync::Once;

use orbit_i18n as i18n;
use orbit_xdg::Env;

use crate::sections::{DesktopSettings, Language};
use crate::store::Store;

/// The variable that names the wanted languages of messages.
pub const VARIABLE: &str = "LANGUAGE";

/// Switch this process to the language of the settings; `true` when that
/// is another one than before.
pub fn apply(store: &Store) -> bool {
    apply_settings(&store.load::<DesktopSettings>().value)
}

/// [`apply`] for settings that are loaded already.
pub fn apply_settings(desktop: &DesktopSettings) -> bool {
    static CATALOG: Once = Once::new();
    CATALOG.call_once(|| i18n::add_catalog(crate::CATALOG_EN));
    let language = i18n::resolve_from_env(desktop.locale.language.as_str());
    let changed = language != i18n::language();
    i18n::set_language(language);
    changed
}

/// What [`VARIABLE`] has to be for a setting. `"system"` leaves the choice
/// to the locale, which an empty value does as well as none.
pub fn variable(setting: Language) -> &'static str {
    match setting {
        Language::System => "",
        Language::De => "de",
        Language::En => "en",
    }
}

/// The environment of this process with the language and the proxy of the
/// settings, for reading the names of programs and for starting them.
pub fn environment(store: &Store) -> Env {
    let mut env = Env::from_process();
    let desktop = store.load::<DesktopSettings>().value;
    env.set(VARIABLE, variable(desktop.locale.language));
    desktop.proxy.apply(&mut env);
    env
}

/// Debian's GNOME Keyring 48 may request its UI from the default gettext
/// domain. Only the activation environment uses this extra catalog fallback.
/// The ordinary German domains (including GCR) always have priority.
pub fn activation_language(setting: Language) -> &'static str {
    match i18n::resolve_from_env(setting.as_str()) {
        i18n::Language::German => "de:de@orbit",
        i18n::Language::English => "en",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activation_locales() {
        assert_eq!(activation_language(Language::De), "de:de@orbit");
        assert_eq!(activation_language(Language::En), "en");
        assert_eq!(variable(Language::De), "de");
    }
}
