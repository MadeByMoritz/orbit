// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The typed settings and the files they live in.
//!
//! | File | Sections |
//! |---|---|
//! | `desktop.toml` | `[appearance]`, `[locale]`, `[panel]`, `[notifications]`, `[idle]`, `[default-apps]` |
//! | `input.toml` | `[keyboard]`, `[pointer]` |
//! | `background.toml` | `[background]` |
//!
//! The background has a file of its own because it is changed often from the
//! desktop itself (context menu, IPC), and every programmatic save rewrites
//! the whole file.
//!
//! Only settings that a part of the desktop reads (or will read according to
//! the plan in `docs/DESIGN.md`) exist here. Out of range values are clamped
//! or replaced by their default with a warning.

use orbit_i18n::{mark, tr, tr_text};
use serde::{Deserialize, Serialize};

use crate::access::{Access, ACCESS_DOCS};
use crate::background::{Background, BACKGROUND_DOCS};
use crate::color::Rgb;
use crate::corners::{Corners, CORNERS_DOCS};
use crate::document::{take_section, Schema};
use crate::night::{Night, NIGHT_DOCS};
use crate::notify::{Notifications, Sounds, NOTIFICATIONS_DOCS, SOUNDS_DOCS};
use crate::proxy::{Proxy, PROXY_DOCS};
use crate::search::{Search, SEARCH_DOCS};
use crate::touchpad::{Gestures, Touchpad, GESTURES_DOCS, TOUCHPAD_DOCS};

/// A settings file with typed sections.
pub trait SettingsFile: Sized + Default + Clone + PartialEq {
    const SCHEMA: Schema;

    /// Build the settings from a migrated document. Consumed sections are
    /// removed from `doc`; problems are added to `notes`.
    fn from_table(doc: &mut toml::Table, notes: &mut Vec<String>) -> Self;

    /// The complete file text with explanatory comments.
    fn to_text(&self) -> Result<String, toml::ser::Error>;
}

/// Render one section with a comment above every key.
pub(crate) fn write_section<T: Serialize>(
    out: &mut String,
    name: &str,
    value: &T,
    docs: &[(&str, &str)],
) -> Result<(), toml::ser::Error> {
    let table = toml::Table::try_from(value)?;
    out.push_str(&format!("\n[{name}]\n"));
    for (key, doc) in docs {
        for line in tr_text(doc).lines() {
            out.push_str("# ");
            out.push_str(line);
            out.push('\n');
        }
        if let Some(v) = table.get(*key) {
            out.push_str(&format!("{key} = {v}\n"));
        }
    }
    for (key, v) in &table {
        if !docs.iter().any(|(k, _)| k == key) {
            out.push_str(&format!("{key} = {v}\n"));
        }
    }
    Ok(())
}

pub(crate) fn file_header(title: &str, version: i64) -> String {
    tr!(
        "# PinkStarOS: {title}\n#\n# Änderungen gelten sofort nach dem Speichern. Ist ein Abschnitt fehlerhaft,\n# gelten dort die Standardwerte. Speichert der Desktop selbst eine Einstellung,\n# schreibt er die Datei mit diesen Kommentaren neu.\n\nversion = {version}\n",
        title = title,
        version = version
    )
}

/// Files without `version` are hand written drafts of the first format.
fn v0_unchanged(_: &mut toml::Table, _: &mut Vec<String>) {}

fn warn_unknown(doc: &toml::Table, notes: &mut Vec<String>) {
    for key in doc.keys() {
        notes.push(format!("unknown setting '{key}' ignored"));
    }
}

pub(crate) fn clamp_u32(
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    what: &str,
    notes: &mut Vec<String>,
) {
    if !range.contains(value) {
        let clamped = (*value).clamp(*range.start(), *range.end());
        notes.push(format!(
            "{what} = {value} is out of range {}..={}, using {clamped}",
            range.start(),
            range.end()
        ));
        *value = clamped;
    }
}

pub(crate) fn clamp_f64(
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    default: f64,
    what: &str,
    notes: &mut Vec<String>,
) {
    if !value.is_finite() {
        notes.push(format!("{what} is not a number, using {default}"));
        *value = default;
    } else if !range.contains(value) {
        let clamped = value.clamp(*range.start(), *range.end());
        notes.push(format!(
            "{what} = {value} is out of range {}..={}, using {clamped}",
            range.start(),
            range.end()
        ));
        *value = clamped;
    }
}

/// The surfaces of windows and the panel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Graphite.
    #[default]
    Classic,
    /// Black, for OLED screens and dark rooms.
    Oled,
}

impl ThemeChoice {
    /// Name of the theme for GTK and Qt with these surfaces.
    pub fn toolkit_name(self) -> &'static str {
        match self {
            ThemeChoice::Classic => "PinkStarOS",
            ThemeChoice::Oled => "PinkStarOS-OLED",
        }
    }
}

/// Look of the whole desktop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Appearance {
    pub theme: ThemeChoice,
    /// Accent colour (focus line, selection, switches).
    pub accent: Rgb,
    /// Short transitions in the compositor and the shell.
    pub animations: bool,
    /// Factor on all font sizes of the shell.
    pub font_scale: f64,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            accent: Rgb::new(0xFF, 0x3D, 0x81),
            animations: true,
            font_scale: 1.0,
        }
    }
}

impl Appearance {
    fn validate(&mut self, notes: &mut Vec<String>) {
        clamp_f64(
            &mut self.font_scale,
            0.5..=3.0,
            1.0,
            "[appearance] font_scale",
            notes,
        );
    }
}

const APPEARANCE_DOCS: &[(&str, &str)] = &[
    (
        "theme",
        mark("Flächen: \"classic\" (Graphit) oder \"oled\" (Schwarz)."),
    ),
    (
        "accent",
        mark("Akzentfarbe als #RRGGBB (Fokuslinie, Auswahl, Schalter)."),
    ),
    (
        "animations",
        mark("Kurze Übergänge in Compositor und Oberfläche."),
    ),
    (
        "font_scale",
        mark("Faktor auf alle Schriftgrößen, 0.5 bis 3.0."),
    ),
];

/// Language of the desktop's own programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Follow `LC_MESSAGES` and `LANG` of the session.
    #[default]
    System,
    De,
    En,
}

impl Language {
    /// The value as written in the file, which is also what
    /// `orbit-i18n` resolves.
    pub fn as_str(self) -> &'static str {
        match self {
            Language::System => "system",
            Language::De => "de",
            Language::En => "en",
        }
    }
}

/// Language and regional conventions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Locale {
    pub language: Language,
}

const LOCALE_DOCS: &[(&str, &str)] = &[(
    "language",
    mark(
        "Sprache der PinkStarOS-Programme: \"system\" (wie LC_MESSAGES/LANG), \"de\" oder \"en\".",
    ),
)];

/// Edge of the screen that holds the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelPosition {
    #[default]
    Bottom,
    Top,
}

/// The panel with start button, task list, tray and clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Panel {
    pub position: PanelPosition,
    /// Shows only while the pointer is at its edge.
    pub auto_hide: bool,
    /// Height in logical pixels.
    pub height: u32,
    /// 24 hour clock instead of AM/PM.
    pub clock_24h: bool,
    pub clock_seconds: bool,
    /// Date below the time.
    pub clock_date: bool,
    /// The search field next to the start button.
    pub show_search: bool,
    /// The desktop switcher next to the start button.
    pub show_desktops: bool,
    /// Window titles in the window list; off shows icons only.
    pub task_titles: bool,
    /// Programs whose symbols are always visible, in this order. The others
    /// are behind the arrow.
    pub tray: Vec<String>,
    /// The charge in percent next to the battery.
    pub battery_percent: bool,
    /// First day of the week in the calendar.
    pub week_starts: WeekStart,
}

/// First day of a week.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WeekStart {
    #[default]
    Monday,
    Saturday,
    Sunday,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            position: PanelPosition::Bottom,
            auto_hide: false,
            height: 36,
            clock_24h: true,
            clock_seconds: false,
            clock_date: true,
            show_search: true,
            show_desktops: true,
            task_titles: true,
            // The phone belongs to the desktop like the battery does: the
            // symbol of StarSync is in the bar while a phone is connected,
            // unless the user moves it behind the arrow.
            tray: vec!["starsync".to_owned()],
            battery_percent: false,
            week_starts: WeekStart::Monday,
        }
    }
}

impl Panel {
    fn validate(&mut self, notes: &mut Vec<String>) {
        clamp_u32(&mut self.height, 24..=64, "[panel] height", notes);
    }
}

const PANEL_DOCS: &[(&str, &str)] = &[
    (
        "auto_hide",
        mark("Leiste ausblenden, solange der Zeiger nicht an ihrem Rand ist."),
    ),
    (
        "position",
        mark("Bildschirmkante der Leiste: \"bottom\" oder \"top\"."),
    ),
    ("height", mark("Höhe in Pixeln, 24 bis 64.")),
    ("clock_24h", mark("Uhr im 24-Stunden-Format.")),
    ("clock_seconds", mark("Sekunden anzeigen.")),
    ("clock_date", mark("Datum unter der Uhrzeit.")),
    ("show_search", mark("Suchfeld neben dem Startknopf.")),
    (
        "show_desktops",
        mark("Desktop-Umschalter neben dem Startknopf."),
    ),
    (
        "task_titles",
        mark("Fenstertitel in der Fensterliste; false zeigt nur Symbole."),
    ),
    (
        "tray",
        mark("Programme, deren Symbole immer sichtbar sind; die anderen stehen hinter dem Pfeil."),
    ),
    (
        "battery_percent",
        mark("Akkustand in Prozent neben dem Symbol."),
    ),
    (
        "week_starts",
        mark("Erster Tag der Woche im Kalender: \"monday\", \"saturday\" oder \"sunday\"."),
    ),
];

/// The desktops windows are spread over, the same number on every screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Desktops {
    pub count: u32,
}

impl Desktops {
    /// As many as there are number keys.
    pub const COUNTS: std::ops::RangeInclusive<u32> = 1..=9;

    fn validate(&mut self, notes: &mut Vec<String>) {
        clamp_u32(&mut self.count, Self::COUNTS, "[desktops] count", notes);
    }
}

impl Default for Desktops {
    fn default() -> Self {
        Self {
            count: *Self::COUNTS.end(),
        }
    }
}

const DESKTOPS_DOCS: &[(&str, &str)] = &[(
    "count",
    mark("Anzahl der Desktops je Bildschirm, 1 bis 9. Fenster von wegfallenden Desktops\nkommen auf den letzten."),
)];

/// What was copied before.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Clipboard {
    /// Super+V shows the last copies.
    pub history: bool,
}

impl Default for Clipboard {
    fn default() -> Self {
        Self { history: true }
    }
}

const CLIPBOARD_DOCS: &[(&str, &str)] = &[(
    "history",
    mark("Super+V zeigt, was zuletzt kopiert wurde. Gemerkt wird es nur bis zum Abmelden."),
)];

/// Locking and blanking when the user is away. Zero means never.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Idle {
    /// Zero leaves the power profile under manual control.
    pub saver_below: u32,
    pub lock_after_minutes: u32,
    pub screen_off_after_minutes: u32,
    /// Minutes until the machine sleeps on battery and on mains.
    pub suspend_on_battery_after_minutes: u32,
    pub suspend_plugged_in_after_minutes: u32,
}

impl Default for Idle {
    fn default() -> Self {
        Self {
            saver_below: 0,
            lock_after_minutes: 10,
            screen_off_after_minutes: 15,
            suspend_on_battery_after_minutes: 0,
            suspend_plugged_in_after_minutes: 0,
        }
    }
}

impl Idle {
    fn validate(&mut self, notes: &mut Vec<String>) {
        clamp_u32(&mut self.saver_below, 0..=100, "[idle] saver_below", notes);
        clamp_u32(
            &mut self.lock_after_minutes,
            0..=720,
            "[idle] lock_after_minutes",
            notes,
        );
        clamp_u32(
            &mut self.screen_off_after_minutes,
            0..=720,
            "[idle] screen_off_after_minutes",
            notes,
        );
        clamp_u32(
            &mut self.suspend_on_battery_after_minutes,
            0..=720,
            "[idle] suspend_on_battery_after_minutes",
            notes,
        );
        clamp_u32(
            &mut self.suspend_plugged_in_after_minutes,
            0..=720,
            "[idle] suspend_plugged_in_after_minutes",
            notes,
        );
    }
}

const IDLE_DOCS: &[(&str, &str)] = &[
    (
        "saver_below",
        mark("Im Akkubetrieb unter diesem Ladestand in Prozent Energie sparen, 0 = aus."),
    ),
    (
        "lock_after_minutes",
        mark("Sperren nach so vielen Minuten ohne Eingabe, 0 = nie."),
    ),
    (
        "screen_off_after_minutes",
        mark("Bildschirm aus nach so vielen Minuten, 0 = nie."),
    ),
    (
        "suspend_on_battery_after_minutes",
        mark("Bereitschaft im Akkubetrieb nach so vielen Minuten, 0 = nie."),
    ),
    (
        "suspend_plugged_in_after_minutes",
        mark("Bereitschaft am Netzteil nach so vielen Minuten, 0 = nie."),
    ),
];

/// Drives that are plugged in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Drives {
    pub automount: bool,
    /// USB sticks and hard disks.
    pub disk: PlugAction,
    pub card: PlugAction,
    /// CD, DVD and Blu-ray.
    pub disc: PlugAction,
    pub phone: PlugAction,
}

/// What happens when a medium is plugged in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlugAction {
    /// Make it usable and ask in a notification whether to open it.
    #[default]
    Ask,
    /// Show its files at once.
    Open,
    /// Leave it alone; the file manager still lists it.
    Ignore,
}

impl PlugAction {
    pub const ALL: [PlugAction; 3] = [PlugAction::Ask, PlugAction::Open, PlugAction::Ignore];
}

impl Default for Drives {
    fn default() -> Self {
        Self {
            automount: true,
            disk: PlugAction::Ask,
            card: PlugAction::Ask,
            disc: PlugAction::Ask,
            phone: PlugAction::Ask,
        }
    }
}

const DRIVES_DOCS: &[(&str, &str)] = &[
    (
        "automount",
        mark("USB-Sticks, Festplatten und Speicherkarten beim Einstecken einbinden."),
    ),
    (
        "disk",
        mark("Was beim Einstecken geschieht: \"ask\" meldet und fragt, \"open\" öffnet die Dateien,\n\"ignore\" tut nichts. disk: USB-Sticks und Festplatten."),
    ),
    ("card", mark("Speicherkarten.")),
    ("disc", mark("CD, DVD und Blu-ray.")),
    ("phone", mark("Handys und Kameras.")),
];

/// Bluetooth, as far as the desktop does more than the system.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bluetooth {
    /// Other devices may offer files; each one is asked about.
    pub receive_files: bool,
}

const BLUETOOTH_DOCS: &[(&str, &str)] = &[(
    "receive_files",
    mark("Dateien über Bluetooth annehmen; bei jeder wird vorher gefragt."),
)];

/// Automatic orientation of the built-in panel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisplaySettings {
    pub auto_rotate: bool,
}

const DISPLAY_DOCS: &[(&str, &str)] = &[(
    "auto_rotate",
    mark("Eingebauten Bildschirm mit dem Lagesensor drehen."),
)];

/// The clock of the system, as far as the desktop does more than that.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Time {
    /// The time zone follows the place the computer is at.
    pub automatic_zone: bool,
}

const TIME_DOCS: &[(&str, &str)] = &[(
    "automatic_zone",
    mark("Zeitzone nach dem Standort stellen; fragt dafür GeoClue."),
)];

/// Applications that open terminals, folders and text files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DefaultApps {
    /// Desktop file ID, e.g. `pinkstaros-komet.desktop`.
    pub terminal: String,
    /// Empty: the default for `inode/directory` from `mimeapps.list`.
    pub file_manager: String,
    /// Empty: the default for `text/plain` from `mimeapps.list`.
    pub editor: String,
}

impl Default for DefaultApps {
    fn default() -> Self {
        Self {
            terminal: "pinkstaros-komet.desktop".into(),
            file_manager: String::new(),
            editor: String::new(),
        }
    }
}

impl DefaultApps {
    fn validate(&mut self, notes: &mut Vec<String>) {
        let defaults = DefaultApps::default();
        for (name, value, default) in [
            ("terminal", &mut self.terminal, defaults.terminal),
            (
                "file_manager",
                &mut self.file_manager,
                defaults.file_manager,
            ),
            ("editor", &mut self.editor, defaults.editor),
        ] {
            let valid = value.is_empty()
                || (value.ends_with(".desktop")
                    && !value.contains('/')
                    && value.len() > ".desktop".len());
            if !valid {
                notes.push(format!(
                    "[default-apps] {name} = '{value}' is not a desktop file ID like 'foot.desktop'"
                ));
                *value = default;
            }
        }
    }
}

const DEFAULT_APPS_DOCS: &[(&str, &str)] = &[
    (
        "terminal",
        mark("Desktop-Datei-ID, z. B. \"pinkstaros-komet.desktop\"."),
    ),
    (
        "file_manager",
        mark("Leer: Standard für Ordner aus mimeapps.list."),
    ),
    (
        "editor",
        mark("Leer: Standard für Textdateien aus mimeapps.list."),
    ),
];

/// Keyboard layouts and key repeat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Keyboard {
    pub model: String,
    pub remap: std::collections::BTreeMap<String, String>,
    /// XKB layouts; the first one is active after login.
    pub layouts: Vec<String>,
    /// XKB variant per layout, matched by position; missing entries are empty.
    pub variants: Vec<String>,
    /// XKB options such as `caps:escape,compose:ralt`.
    pub options: String,
    /// Delay before key repeat starts, in milliseconds.
    pub repeat_delay: u32,
    /// Repeats per second.
    pub repeat_rate: u32,
    /// Num lock is on after the start.
    pub num_lock: bool,
    /// Every window keeps its own layout.
    pub layout_per_window: bool,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            model: String::new(),
            remap: Default::default(),
            layouts: vec!["de".into()],
            variants: Vec::new(),
            options: String::new(),
            repeat_delay: 600,
            repeat_rate: 25,
            num_lock: false,
            layout_per_window: false,
        }
    }
}

impl Keyboard {
    fn validate(&mut self, notes: &mut Vec<String>) {
        let clean = |s: &String| !s.trim().is_empty() && !s.contains(',');
        if self.layouts.is_empty() || !self.layouts.iter().all(clean) {
            notes.push(
                "[keyboard] layouts must be non-empty names without commas, using \"de\"".into(),
            );
            self.layouts = Keyboard::default().layouts;
        }
        if self.variants.len() > self.layouts.len() {
            notes.push("[keyboard] more variants than layouts, extra ones ignored".into());
            self.variants.truncate(self.layouts.len());
        }
        if self.variants.iter().any(|v| v.contains(',')) {
            notes.push("[keyboard] variants must not contain commas, ignored".into());
            self.variants.clear();
        }
        clamp_u32(
            &mut self.repeat_delay,
            100..=2000,
            "[keyboard] repeat_delay",
            notes,
        );
        clamp_u32(
            &mut self.repeat_rate,
            0..=100,
            "[keyboard] repeat_rate",
            notes,
        );
    }

    /// Layouts in the comma separated form XKB expects.
    pub fn xkb_layout(&self) -> String {
        self.layouts.join(",")
    }

    /// Variants in the comma separated form XKB expects, one per layout.
    pub fn xkb_variant(&self) -> String {
        if self.variants.iter().all(String::is_empty) {
            return String::new();
        }
        (0..self.layouts.len())
            .map(|i| self.variants.get(i).map(String::as_str).unwrap_or(""))
            .collect::<Vec<_>>()
            .join(",")
    }
}

const KEYBOARD_DOCS: &[(&str, &str)] = &[
    (
        "layouts",
        mark("Tastaturbelegungen nach XKB, die erste gilt nach der Anmeldung."),
    ),
    (
        "variants",
        mark("Variante je Belegung in derselben Reihenfolge, z. B. [\"nodeadkeys\"]."),
    ),
    (
        "options",
        mark("XKB-Optionen, z. B. \"caps:escape,compose:ralt\"."),
    ),
    (
        "repeat_delay",
        mark("Tastenwiederholung: Verzögerung in ms (100 bis 2000)."),
    ),
    (
        "repeat_rate",
        mark("Wiederholungen pro Sekunde (0 bis 100, 0 = aus)."),
    ),
    ("num_lock", mark("Num-Taste nach dem Start eingeschaltet.")),
    (
        "layout_per_window",
        mark("Jedes Fenster behält seine eigene Belegung."),
    ),
];

/// Which way two fingers on the touchpad scroll.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TouchpadScroll {
    /// Fingers push the content: up with them, further down in the page.
    /// What Windows and phones do.
    #[default]
    PinkStarOS,
    /// Fingers move the view, as a mouse wheel does.
    Classic,
}

/// Mouse and touchpad.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pointer {
    /// Acceleration from -1.0 (slow) to 1.0 (fast).
    pub speed: f64,
    /// Turn the direction of the mouse wheel around.
    pub natural_scroll: bool,
    pub touchpad_scroll: TouchpadScroll,
    /// Tapping the touchpad clicks.
    pub tap_to_click: bool,
    /// Left and right button change places.
    pub left_handed: bool,
    /// Faster movements go further; off, the pointer follows the hand one to
    /// one, as players like it.
    pub acceleration: bool,
    /// Factor for the mouse wheel.
    pub wheel_speed: f64,
    /// Left and right together are the middle button.
    pub middle_emulation: bool,
    /// Two clicks within this time are a double click, in milliseconds.
    pub double_click_ms: u32,
}

impl Default for Pointer {
    fn default() -> Self {
        Self {
            speed: 0.0,
            natural_scroll: false,
            touchpad_scroll: TouchpadScroll::default(),
            tap_to_click: true,
            left_handed: false,
            acceleration: true,
            wheel_speed: 1.0,
            middle_emulation: false,
            double_click_ms: 400,
        }
    }
}

impl Pointer {
    fn validate(&mut self, notes: &mut Vec<String>) {
        clamp_f64(&mut self.speed, -1.0..=1.0, 0.0, "[pointer] speed", notes);
        clamp_f64(
            &mut self.wheel_speed,
            crate::touchpad::SCROLL_SPEED,
            1.0,
            "[pointer] wheel_speed",
            notes,
        );
        clamp_u32(
            &mut self.double_click_ms,
            150..=1500,
            "[pointer] double_click_ms",
            notes,
        );
    }
}

const POINTER_DOCS: &[(&str, &str)] = &[
    (
        "speed",
        mark("Zeigergeschwindigkeit von -1.0 (langsam) bis 1.0 (schnell)."),
    ),
    (
        "natural_scroll",
        mark("Scrollrichtung des Mausrads umkehren."),
    ),
    (
        "touchpad_scroll",
        mark("Zwei Finger nach oben: \"pinkstaros\" geht auf der Seite nach unten (wie Windows), \"classic\" nach oben."),
    ),
    ("tap_to_click", mark("Touchpad: Antippen klickt.")),
    ("left_handed", mark("Linke und rechte Taste vertauschen.")),
    (
        "acceleration",
        mark("Schnelle Bewegungen gehen weiter; false: eins zu eins."),
    ),
    ("wheel_speed", mark("Faktor für das Mausrad, 0.2 bis 5.0.")),
    (
        "middle_emulation",
        mark("Linke und rechte Taste zusammen sind die mittlere."),
    ),
    (
        "double_click_ms",
        mark("Höchste Zeit zwischen zwei Klicks eines Doppelklicks in Millisekunden."),
    ),
];

/// `desktop.toml`: look, panel, notifications, idle and default apps.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DesktopSettings {
    pub appearance: Appearance,
    pub locale: Locale,
    pub panel: Panel,
    pub desktops: Desktops,
    pub notifications: Notifications,
    pub idle: Idle,
    pub default_apps: DefaultApps,
    pub drives: Drives,
    pub night: Night,
    pub accessibility: Access,
    pub sounds: Sounds,
    pub clipboard: Clipboard,
    pub proxy: Proxy,
    pub search: Search,
    pub bluetooth: Bluetooth,
    pub time: Time,
    pub display: DisplaySettings,
}

/// Version 2 added `[locale]`. Drafts of that change kept the language
/// under `[appearance]`, where the strict section parser would now throw
/// the whole look away; move it to its place instead.
fn desktop_v1_to_v2(doc: &mut toml::Table, notes: &mut Vec<String>) {
    let Some(toml::Value::Table(appearance)) = doc.get_mut("appearance") else {
        return;
    };
    let Some(language) = appearance.remove("language") else {
        return;
    };
    notes.push("[appearance] language moved to [locale]".into());
    let locale = doc
        .entry("locale")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let toml::Value::Table(locale) = locale {
        locale.entry("language").or_insert(language);
    }
}

impl SettingsFile for DesktopSettings {
    const SCHEMA: Schema = Schema {
        file_name: "desktop.toml",
        migrations: &[v0_unchanged, desktop_v1_to_v2],
    };

    fn from_table(doc: &mut toml::Table, notes: &mut Vec<String>) -> Self {
        let mut s = DesktopSettings {
            appearance: take_section(doc, "appearance", notes),
            locale: take_section(doc, "locale", notes),
            panel: take_section(doc, "panel", notes),
            desktops: take_section(doc, "desktops", notes),
            notifications: take_section(doc, "notifications", notes),
            idle: take_section(doc, "idle", notes),
            default_apps: take_section(doc, "default-apps", notes),
            drives: take_section(doc, "drives", notes),
            night: take_section(doc, "night", notes),
            accessibility: take_section(doc, "accessibility", notes),
            sounds: take_section(doc, "sounds", notes),
            clipboard: take_section(doc, "clipboard", notes),
            proxy: take_section(doc, "proxy", notes),
            search: take_section(doc, "search", notes),
            bluetooth: take_section(doc, "bluetooth", notes),
            time: take_section(doc, "time", notes),
            display: take_section(doc, "display", notes),
        };
        s.appearance.validate(notes);
        s.panel.validate(notes);
        s.desktops.validate(notes);
        s.notifications.validate(notes);
        s.idle.validate(notes);
        s.default_apps.validate(notes);
        s.night.validate(notes);
        s.accessibility.validate(notes);
        s.sounds.validate(notes);
        s.proxy.validate(notes);
        s.search.validate(notes);
        warn_unknown(doc, notes);
        s
    }

    fn to_text(&self) -> Result<String, toml::ser::Error> {
        let mut out = file_header(
            tr("Einstellungen des Desktops"),
            Self::SCHEMA.current_version(),
        );
        write_section(&mut out, "appearance", &self.appearance, APPEARANCE_DOCS)?;
        write_section(&mut out, "locale", &self.locale, LOCALE_DOCS)?;
        write_section(&mut out, "panel", &self.panel, PANEL_DOCS)?;
        write_section(&mut out, "desktops", &self.desktops, DESKTOPS_DOCS)?;
        write_section(
            &mut out,
            "notifications",
            &self.notifications,
            NOTIFICATIONS_DOCS,
        )?;
        write_section(&mut out, "idle", &self.idle, IDLE_DOCS)?;
        write_section(
            &mut out,
            "default-apps",
            &self.default_apps,
            DEFAULT_APPS_DOCS,
        )?;
        write_section(&mut out, "drives", &self.drives, DRIVES_DOCS)?;
        write_section(&mut out, "night", &self.night, NIGHT_DOCS)?;
        write_section(&mut out, "accessibility", &self.accessibility, ACCESS_DOCS)?;
        write_section(&mut out, "sounds", &self.sounds, SOUNDS_DOCS)?;
        write_section(&mut out, "clipboard", &self.clipboard, CLIPBOARD_DOCS)?;
        write_section(&mut out, "proxy", &self.proxy, PROXY_DOCS)?;
        write_section(&mut out, "search", &self.search, SEARCH_DOCS)?;
        write_section(&mut out, "bluetooth", &self.bluetooth, BLUETOOTH_DOCS)?;
        write_section(&mut out, "time", &self.time, TIME_DOCS)?;
        write_section(&mut out, "display", &self.display, DISPLAY_DOCS)?;
        Ok(out)
    }
}

/// `input.toml`: keyboard and pointer devices.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputSettings {
    pub keyboard: Keyboard,
    pub pointer: Pointer,
    pub touchpad: Touchpad,
    pub gestures: Gestures,
    pub corners: Corners,
}

impl SettingsFile for InputSettings {
    const SCHEMA: Schema = Schema {
        file_name: "input.toml",
        migrations: &[v0_unchanged],
    };

    fn from_table(doc: &mut toml::Table, notes: &mut Vec<String>) -> Self {
        let mut s = InputSettings {
            keyboard: if doc.contains_key("keyboard") {
                take_section(doc, "keyboard", notes)
            } else {
                std::fs::read_to_string("/etc/default/keyboard")
                    .map(|text| Keyboard::from_debian(&text))
                    .unwrap_or_default()
            },
            pointer: take_section(doc, "pointer", notes),
            touchpad: take_section(doc, "touchpad", notes),
            gestures: take_section(doc, "gestures", notes),
            corners: take_section(doc, "corners", notes),
        };
        s.keyboard.validate(notes);
        s.pointer.validate(notes);
        s.touchpad.validate(notes);
        warn_unknown(doc, notes);
        s
    }

    fn to_text(&self) -> Result<String, toml::ser::Error> {
        let mut out = file_header(tr("Tastatur und Zeiger"), Self::SCHEMA.current_version());
        write_section(&mut out, "keyboard", &self.keyboard, KEYBOARD_DOCS)?;
        write_section(&mut out, "pointer", &self.pointer, POINTER_DOCS)?;
        write_section(&mut out, "touchpad", &self.touchpad, TOUCHPAD_DOCS)?;
        write_section(&mut out, "gestures", &self.gestures, GESTURES_DOCS)?;
        write_section(&mut out, "corners", &self.corners, CORNERS_DOCS)?;
        Ok(out)
    }
}

/// `background.toml`: the desktop background.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BackgroundSettings {
    pub background: Background,
}

/// Version 0 is the `[background]` section of the first `compositor.toml`
/// (`image`, `directory`): a set `image` meant a fixed picture.
fn background_v0_to_v1(doc: &mut toml::Table, notes: &mut Vec<String>) {
    let Some(toml::Value::Table(section)) = doc.get_mut("background") else {
        return;
    };
    if section
        .remove("directory")
        .is_some_and(|d| d.as_str() != Some(""))
    {
        notes.push(
            "[background] directory no longer exists; pictures come from the PinkStarOS background folders".into(),
        );
    }
    if !section.contains_key("mode") {
        let fixed = section
            .get("image")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        let mode = if fixed { "image" } else { "rotate" };
        section.insert("mode".into(), toml::Value::String(mode.into()));
    }
}

impl SettingsFile for BackgroundSettings {
    const SCHEMA: Schema = Schema {
        file_name: "background.toml",
        migrations: &[background_v0_to_v1],
    };

    fn from_table(doc: &mut toml::Table, notes: &mut Vec<String>) -> Self {
        let mut s = BackgroundSettings {
            background: take_section(doc, "background", notes),
        };
        s.background.validate(notes);
        warn_unknown(doc, notes);
        s
    }

    fn to_text(&self) -> Result<String, toml::ser::Error> {
        let mut out = file_header(tr("Hintergrund"), Self::SCHEMA.current_version());
        write_section(&mut out, "background", &self.background, BACKGROUND_DOCS)?;
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::background::{Fit, Mode};
    use crate::document::parse;

    fn load<F: SettingsFile>(text: &str) -> (F, Vec<String>) {
        let (mut doc, mut notes) = parse(text, &F::SCHEMA).unwrap();
        let value = F::from_table(&mut doc, &mut notes);
        (value, notes)
    }

    fn round_trip<F: SettingsFile + std::fmt::Debug>(value: F) {
        let text = value.to_text().unwrap();
        let (back, notes) = load::<F>(&text);
        assert_eq!(back, value, "{text}");
        assert!(notes.is_empty(), "{notes:?}\n{text}");
    }

    #[test]
    fn defaults_round_trip_with_comments() {
        round_trip(DesktopSettings::default());
        round_trip(InputSettings::default());
        round_trip(BackgroundSettings::default());
        let text = DesktopSettings::default().to_text().unwrap();
        assert!(text.contains("version = 2"));
        assert!(text.contains("[default-apps]"));
        assert!(text.contains("[locale]\n# Sprache"));
        assert!(text.contains("language = \"system\"\n"));
        assert!(text.contains("# Uhr im 24-Stunden-Format.\nclock_24h = true\n"));
    }

    #[test]
    fn changed_values_round_trip() {
        let mut d = DesktopSettings::default();
        d.appearance.accent = Rgb::new(1, 2, 3);
        d.locale.language = Language::En;
        d.panel.position = PanelPosition::Top;
        d.panel.clock_seconds = true;
        d.display.auto_rotate = true;
        d.panel.show_search = false;
        d.panel.task_titles = false;
        d.idle.lock_after_minutes = 0;
        d.idle.saver_below = 20;
        d.default_apps.editor = "org.example.Edit.desktop".into();
        round_trip(d);
        let mut i = InputSettings::default();
        i.keyboard.layouts = vec!["de".into(), "us".into()];
        i.keyboard.variants = vec!["nodeadkeys".into()];
        i.pointer.speed = -0.5;
        round_trip(i);
        let mut b = BackgroundSettings::default();
        b.background.mode = Mode::Image;
        b.background.image = "/tmp/a b.jpg".into();
        b.background.fit = Fit::Tile;
        round_trip(b);
    }

    #[test]
    fn invalid_values_are_fixed_one_by_one() {
        let (d, notes) = load::<DesktopSettings>(
            "version = 2\n[panel]\nheight = 500\nclock_seconds = true\n[appearance]\naccent = \"pink\"\n[idle]\nlock_after_minutes = 3\n[default-apps]\nterminal = \"/usr/bin/foot\"\n[extra]\nx = 1\n",
        );
        assert_eq!(d.panel.height, 64);
        assert!(d.panel.clock_seconds);
        assert_eq!(d.appearance, Appearance::default());
        assert_eq!(d.idle.lock_after_minutes, 3);
        assert_eq!(d.default_apps.terminal, "pinkstaros-komet.desktop");
        assert_eq!(notes.len(), 4, "{notes:?}");
    }

    #[test]
    fn language_is_read_and_migrated() {
        // A version 1 file has no [locale]: the system decides.
        let (d, notes) = load::<DesktopSettings>("version = 1\n[panel]\nheight = 40\n");
        assert_eq!(d.locale.language, Language::System);
        assert_eq!(d.panel.height, 40);
        assert_eq!(notes, vec!["migrated from version 1 to 2".to_owned()]);
        let (d, notes) = load::<DesktopSettings>("version = 2\n[locale]\nlanguage = \"en\"\n");
        assert_eq!(d.locale.language, Language::En);
        assert!(notes.is_empty(), "{notes:?}");
        // A draft kept it under [appearance]; the look must survive.
        let (d, notes) = load::<DesktopSettings>(
            "version = 1\n[appearance]\nanimations = false\nlanguage = \"de\"\n",
        );
        assert_eq!(d.locale.language, Language::De);
        assert!(!d.appearance.animations);
        assert_eq!(notes.len(), 2, "{notes:?}");
        // An explicit [locale] wins over the draft key.
        let (d, _) = load::<DesktopSettings>(
            "version = 1\n[appearance]\nlanguage = \"de\"\n[locale]\nlanguage = \"en\"\n",
        );
        assert_eq!(d.locale.language, Language::En);
        // Unknown languages fall back without touching other sections.
        let (d, notes) = load::<DesktopSettings>(
            "version = 2\n[locale]\nlanguage = \"fr\"\n[panel]\nheight = 40\n",
        );
        assert_eq!(d.locale.language, Language::System);
        assert_eq!(d.panel.height, 40);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(Language::En.as_str(), "en");
        assert_eq!(Language::System.as_str(), "system");
        assert_eq!(Language::De.as_str(), "de");
    }

    #[test]
    fn keyboard_lists_for_xkb() {
        let (i, notes) = load::<InputSettings>(
            "version = 1\n[keyboard]\nlayouts = [\"de\", \"us\", \"fr\"]\nvariants = [\"\", \"intl\"]\n[pointer]\nspeed = 4.0\n",
        );
        assert_eq!(i.keyboard.xkb_layout(), "de,us,fr");
        assert_eq!(i.keyboard.xkb_variant(), ",intl,");
        assert_eq!(i.pointer.speed, 1.0);
        assert_eq!(notes.len(), 1);
        assert_eq!(Keyboard::default().xkb_variant(), "");
        let (i, notes) =
            load::<InputSettings>("[keyboard]\nlayouts = []\nvariants = [\"a\", \"b\"]\n");
        assert_eq!(i.keyboard.layouts, vec!["de".to_owned()]);
        assert_eq!(i.keyboard.variants, vec!["a".to_owned()]);
        assert_eq!(notes.len(), 3, "{notes:?}");
    }

    #[test]
    fn background_migrates_from_compositor_format() {
        let (b, notes) =
            load::<BackgroundSettings>("[background]\nimage = \"/x.jpg\"\ndirectory = \"/pics\"\n");
        assert_eq!(b.background.mode, Mode::Image);
        assert_eq!(b.background.image, "/x.jpg");
        assert_eq!(notes.len(), 2, "{notes:?}");
        let (b, notes) =
            load::<BackgroundSettings>("[background]\nimage = \"\"\ndirectory = \"\"\n");
        assert_eq!(b.background.mode, Mode::Rotate);
        assert_eq!(notes.len(), 1, "{notes:?}");
    }
}
