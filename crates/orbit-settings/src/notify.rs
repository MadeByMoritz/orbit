// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `[notifications]` and `[sounds]` of `desktop.toml`: which messages of
//! programs pop up, when, and what is heard.

use orbit_i18n::mark;
use serde::{Deserialize, Serialize};

use crate::night::minutes;
use crate::sections::clamp_u32;

const DAY: u32 = 24 * 60;

/// Desktop notifications.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notifications {
    /// Only critical notifications pop up; the rest is collected silently.
    pub do_not_disturb: bool,
    /// How long a normal notification stays, in seconds.
    pub timeout_seconds: u32,
    /// Every day nothing disturbs between these times.
    pub quiet_hours: bool,
    /// `HH:MM` in local time.
    pub quiet_from: String,
    pub quiet_until: String,
    /// The lock screen tells which programs have news, never what it is.
    pub on_lock_screen: bool,
    /// Programs that show nothing, by the name of their desktop file
    /// without the ending.
    pub muted: Vec<String>,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            do_not_disturb: false,
            timeout_seconds: 5,
            quiet_hours: false,
            quiet_from: "22:00".into(),
            quiet_until: "07:00".into(),
            on_lock_screen: true,
            muted: Vec::new(),
        }
    }
}

impl Notifications {
    pub(crate) fn validate(&mut self, notes: &mut Vec<String>) {
        clamp_u32(
            &mut self.timeout_seconds,
            1..=120,
            "[notifications] timeout_seconds",
            notes,
        );
        let usual = Self::default();
        for (value, usual, name) in [
            (&mut self.quiet_from, usual.quiet_from, "quiet_from"),
            (&mut self.quiet_until, usual.quiet_until, "quiet_until"),
        ] {
            if minutes(value).is_none() {
                notes.push(format!(
                    "[notifications] {name} = \"{value}\" is no time, using {usual}"
                ));
                *value = usual;
            }
        }
    }

    /// Whether it is quiet `now` minutes after midnight, and in how many
    /// minutes that changes. `None` while there are no quiet hours.
    pub fn quiet(&self, now: u32) -> Option<(bool, u32)> {
        let (from, until) = (minutes(&self.quiet_from)?, minutes(&self.quiet_until)?);
        if !self.quiet_hours || from == until {
            return None;
        }
        let to = |at: u32| match (at + DAY - now % DAY) % DAY {
            0 => DAY,
            n => n,
        };
        let length = (until + DAY - from) % DAY;
        let quiet = (now % DAY + DAY - from) % DAY < length;
        Some((quiet, to(if quiet { until } else { from })))
    }

    pub fn is_muted(&self, id: &str) -> bool {
        self.muted.iter().any(|m| m == id)
    }

    pub fn set_muted(&mut self, id: &str, muted: bool) {
        self.muted.retain(|m| m != id);
        if muted {
            self.muted.push(id.to_owned());
            self.muted.sort();
        }
    }
}

pub(crate) const NOTIFICATIONS_DOCS: &[(&str, &str)] = &[
    (
        "do_not_disturb",
        mark("Nicht stören: nur kritische Meldungen erscheinen."),
    ),
    (
        "timeout_seconds",
        mark("Anzeigedauer normaler Meldungen in Sekunden, 1 bis 120."),
    ),
    (
        "quiet_hours",
        mark("Jeden Tag Ruhe von quiet_from bis quiet_until."),
    ),
    ("quiet_from", mark("Beginn der Ruhezeit, HH:MM.")),
    ("quiet_until", mark("Ende der Ruhezeit, HH:MM.")),
    (
        "on_lock_screen",
        mark("Der Sperrbildschirm nennt Programme mit neuen Meldungen, nie deren Inhalt."),
    ),
    (
        "muted",
        mark("Programme, die nichts melden dürfen: Namen ihrer Desktop-Dateien ohne Endung."),
    ),
];

/// The highest number of a sound, see `orbit_system::tone::cue`.
pub const CUES: u32 = 7;

/// What the desktop lets hear.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sounds {
    pub level: u32,
    pub usb_in: u32,
    pub usb_out: u32,
    pub bt_in: u32,
    pub bt_out: u32,
    pub ac_in: u32,
    pub ac_out: u32,
    /// A screenshot was taken.
    pub screenshot: u32,
    /// The desktop is there after signing in.
    pub login: u32,

    pub notifications: bool,
    /// The bell that programs ring, such as a terminal on a wrong key.
    pub bell: bool,
    /// Loudness in percent of the loudness of the device.
    pub volume: u32,
}

impl Default for Sounds {
    fn default() -> Self {
        Self {
            level: 1,
            usb_in: 2,
            usb_out: 3,
            bt_in: 4,
            bt_out: 3,
            ac_in: 2,
            ac_out: 5,
            screenshot: 6,
            login: 7,
            notifications: true,
            bell: true,
            volume: 50,
        }
    }
}

impl Sounds {
    pub(crate) fn validate(&mut self, notes: &mut Vec<String>) {
        clamp_u32(&mut self.level, 0..=CUES, "[sounds] level", notes);
        clamp_u32(&mut self.usb_in, 0..=CUES, "[sounds] usb_in", notes);
        clamp_u32(&mut self.usb_out, 0..=CUES, "[sounds] usb_out", notes);
        clamp_u32(&mut self.bt_in, 0..=CUES, "[sounds] bt_in", notes);
        clamp_u32(&mut self.bt_out, 0..=CUES, "[sounds] bt_out", notes);
        clamp_u32(&mut self.ac_in, 0..=CUES, "[sounds] ac_in", notes);
        clamp_u32(&mut self.ac_out, 0..=CUES, "[sounds] ac_out", notes);
        clamp_u32(&mut self.screenshot, 0..=CUES, "[sounds] screenshot", notes);
        clamp_u32(&mut self.login, 0..=CUES, "[sounds] login", notes);
        clamp_u32(&mut self.volume, 0..=100, "[sounds] volume", notes);
    }
}

pub(crate) const SOUNDS_DOCS: &[(&str, &str)] = &[
    ("level", mark("Lautstärke ändern. 0 = aus, 1–7 = Klang.")),
    ("usb_in", mark("USB angeschlossen. 0 = aus, 1–7 = Klang.")),
    ("usb_out", mark("USB entfernt. 0 = aus, 1–7 = Klang.")),
    ("bt_in", mark("Bluetooth verbunden. 0 = aus, 1–7 = Klang.")),
    ("bt_out", mark("Bluetooth getrennt. 0 = aus, 1–7 = Klang.")),
    (
        "ac_in",
        mark("Netzteil angeschlossen. 0 = aus, 1–7 = Klang."),
    ),
    ("ac_out", mark("Netzteil entfernt. 0 = aus, 1–7 = Klang.")),
    (
        "screenshot",
        mark("Bildschirmfoto aufgenommen. 0 = aus, 1–7 = Klang."),
    ),
    ("login", mark("Nach dem Anmelden. 0 = aus, 1–7 = Klang.")),
    ("notifications", mark("Ein Ton bei neuen Meldungen.")),
    (
        "bell",
        mark("Ein Ton, wenn ein Programm läutet, z. B. das Terminal."),
    ),
    ("volume", mark("Lautstärke dieser Töne in Prozent.")),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn night() -> Notifications {
        Notifications {
            quiet_hours: true,
            ..Notifications::default()
        }
    }

    #[test]
    fn quiet_hours_reach_over_midnight() {
        let n = night();
        assert_eq!(n.quiet(21 * 60 + 59), Some((false, 1)));
        assert_eq!(n.quiet(22 * 60), Some((true, 9 * 60)));
        assert_eq!(n.quiet(0), Some((true, 7 * 60)));
        assert_eq!(n.quiet(7 * 60), Some((false, 15 * 60)));
    }

    #[test]
    fn no_quiet_hours_without_a_span() {
        let mut n = night();
        n.quiet_until = n.quiet_from.clone();
        assert_eq!(n.quiet(60), None);
        assert_eq!(Notifications::default().quiet(0), None);
    }

    #[test]
    fn muting_keeps_every_program_once() {
        let mut n = Notifications::default();
        for id in ["b", "a", "b"] {
            n.set_muted(id, true);
        }
        assert_eq!(n.muted, ["a", "b"]);
        n.set_muted("a", false);
        assert!(n.is_muted("b") && !n.is_muted("a"));
    }
}
