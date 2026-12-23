// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The status icons of the panel: which icon from the PinkStarOS theme and
//! which tooltip each service gets. A missing service yields `None` and its
//! icon simply disappears.

use orbit_i18n::{language, tr, trn, Language};

use crate::updates::Pending;
use std::time::Duration;

use orbit_system::audio::AudioState;
use orbit_system::bluetooth::BluetoothState;
use orbit_system::network::{Connectivity, DeviceKind, Manager, NetworkState, NmState};
use orbit_system::power::{BatteryState, PowerState};

/// Icon and tooltip of one status icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Indicator {
    pub icon: String,
    pub tooltip: String,
}

impl Indicator {
    fn new(icon: impl Into<String>, tooltip: impl Into<String>) -> Self {
        Self {
            icon: icon.into(),
            tooltip: tooltip.into(),
        }
    }
}

/// Rounded percentage text: `76 %`, in English `76%`.
pub fn percent(fraction: f64) -> String {
    let n = (fraction * 100.0).round().clamp(0.0, 999.0) as u32;
    match language() {
        Language::German => format!("{n} %"),
        Language::English => format!("{n}%"),
    }
}

/// Remaining time: `3:05 h`, `45 min`.
pub fn duration_text(d: Duration) -> String {
    let minutes = d.as_secs().div_ceil(60);
    if minutes >= 60 {
        format!("{}:{:02} h", minutes / 60, minutes % 60)
    } else {
        format!("{minutes} min")
    }
}

/// Signal strength word of the theme: `none`, `weak`, `ok`, `good`,
/// `excellent`.
pub fn signal_level(strength: u8) -> &'static str {
    match strength {
        0..=19 => "none",
        20..=39 => "weak",
        40..=59 => "ok",
        60..=79 => "good",
        _ => "excellent",
    }
}

pub fn network(state: &NetworkState) -> Option<Indicator> {
    if !state.available.is_available() {
        return None;
    }
    if state.airplane_mode() {
        return Some(Indicator::new("airplane-mode", tr("Flugmodus")));
    }
    let limited = matches!(
        state.connectivity,
        Connectivity::Limited | Connectivity::Portal | Connectivity::None
    );
    let primary = state.primary();
    let wifi = state
        .wifi_networks()
        .into_iter()
        .find(|n| n.access_point.connected);
    let wired = primary.is_some_and(|p| p.kind.contains("ethernet"))
        || (wifi.is_none()
            && state
                .devices
                .iter()
                .any(|d| d.kind == DeviceKind::Ethernet && d.active_connection.is_some()));
    let connecting = matches!(state.state, NmState::Connecting);
    let has_wifi_device = state.devices.iter().any(|d| d.kind == DeviceKind::Wifi);
    if let Some(net) = wifi.filter(|_| !wired) {
        let ap = &net.access_point;
        // NetworkManager judges only connections of its own.
        let limited = limited
            && state
                .devices
                .iter()
                .any(|d| d.path == net.device && d.manager == Manager::NetworkManager);
        let (icon, tip) = if limited {
            (
                "network-wireless-no-route".to_owned(),
                tr!(
                    "WLAN: {name} ({n} %, eingeschränkt)",
                    name = ap.ssid,
                    n = ap.strength
                ),
            )
        } else {
            (
                format!("network-wireless-signal-{}", signal_level(ap.strength)),
                tr!("WLAN: {name} ({n} %)", name = ap.ssid, n = ap.strength),
            )
        };
        return Some(Indicator::new(icon, tip));
    }
    if wired {
        let name = primary.map(|p| p.id.clone()).unwrap_or_default();
        let icon = if limited {
            "network-wired-no-route"
        } else {
            "network-wired"
        };
        let text = if name.is_empty() {
            tr("Kabelnetzwerk verbunden").to_owned()
        } else {
            tr!("Kabelnetzwerk: {name}", name = name)
        };
        return Some(Indicator::new(icon, text));
    }
    // Devices NetworkManager leaves alone (ifupdown, wpa_supplicant) can
    // still carry the connection; an address with a gateway tells.
    let unmanaged = state.devices.iter().find(|d| {
        !d.managed
            && matches!(d.kind, DeviceKind::Wifi | DeviceKind::Ethernet)
            && d.ip4
                .as_ref()
                .is_some_and(|ip| !ip.addresses.is_empty() && ip.gateway.is_some())
    });
    if let Some(d) = unmanaged {
        let (icon, tip) = if d.kind == DeviceKind::Wifi {
            (
                "network-wireless-connected",
                tr!("WLAN verbunden ({name})", name = d.interface),
            )
        } else {
            (
                "network-wired",
                tr!("Kabelnetzwerk verbunden ({name})", name = d.interface),
            )
        };
        return Some(Indicator::new(icon, tip));
    }
    if connecting {
        let icon = if has_wifi_device {
            "network-wireless-acquiring"
        } else {
            "network-wired-acquiring"
        };
        return Some(Indicator::new(icon, tr("Verbindung wird hergestellt …")));
    }
    if has_wifi_device && !state.wireless_enabled {
        return Some(Indicator::new(
            "network-wireless-offline",
            tr("WLAN ist aus"),
        ));
    }
    if has_wifi_device {
        return Some(Indicator::new(
            "network-wireless-disconnected",
            tr("Nicht verbunden"),
        ));
    }
    Some(Indicator::new("network-offline", tr("Nicht verbunden")))
}

pub fn bluetooth(state: &BluetoothState) -> Option<Indicator> {
    if !state.available.is_available() || state.adapters.is_empty() {
        return None;
    }
    if !state.powered() {
        return Some(Indicator::new(
            "bluetooth-disabled",
            tr("Bluetooth ist aus"),
        ));
    }
    let connected: Vec<&str> = state
        .devices
        .iter()
        .filter(|d| d.connected)
        .map(|d| d.name.as_str())
        .collect();
    Some(match connected.as_slice() {
        [] => Indicator::new("bluetooth-active", tr("Bluetooth ist an")),
        [one] => Indicator::new("bluetooth-connected", format!("Bluetooth: {one}")),
        many => Indicator::new(
            "bluetooth-connected",
            tr!("Bluetooth: {n} Geräte verbunden", n = many.len()),
        ),
    })
}

/// Theme icon for an output volume.
pub fn volume_icon(volume: f64, muted: bool) -> &'static str {
    if muted || volume <= 0.005 {
        "audio-volume-muted"
    } else if volume < 0.34 {
        "audio-volume-low"
    } else if volume < 0.67 {
        "audio-volume-medium"
    } else if volume <= 1.005 {
        "audio-volume-high"
    } else {
        "audio-volume-overamplified"
    }
}

/// Theme icon for the microphone.
pub fn microphone_icon(muted: bool) -> &'static str {
    if muted {
        "microphone-sensitivity-muted"
    } else {
        "microphone-sensitivity-high"
    }
}

pub fn volume(state: &AudioState) -> Option<Indicator> {
    if !state.available.is_available() {
        return None;
    }
    let out = state.output()?;
    let tip = if out.muted {
        tr!("Lautstärke: stumm ({name})", name = out.description)
    } else {
        tr!(
            "Lautstärke: {pegel} ({name})",
            pegel = percent(out.volume),
            name = out.description
        )
    };
    Some(Indicator::new(volume_icon(out.volume, out.muted), tip))
}

/// Battery level icon with the face of the PinkStarOS theme, in steps of
/// ten percent.
pub fn battery_icon(percentage: f64, charging: bool) -> String {
    let step = ((percentage / 10.0).round() * 10.0).clamp(0.0, 100.0) as u32;
    if charging {
        format!("battery-level-{step}-charging")
    } else {
        format!("battery-level-{step}")
    }
}

pub fn battery(state: &PowerState) -> Option<Indicator> {
    let b = state.battery.as_ref()?;
    let pct = percent(b.percentage.clamp(0.0, 100.0) / 100.0);
    let charging = !state.on_battery
        || matches!(
            b.state,
            BatteryState::Charging | BatteryState::PendingCharge
        );
    let tip = match b.state {
        BatteryState::Full => tr!("Akku: {pct}, vollständig geladen", pct = pct),
        BatteryState::Charging => match b.time_to_full {
            Some(d) => tr!(
                "Akku: {pct}, wird geladen, voll in {dauer}",
                pct = pct,
                dauer = duration_text(d)
            ),
            None => tr!("Akku: {pct}, wird geladen", pct = pct),
        },
        BatteryState::Discharging => match b.time_to_empty {
            Some(d) => tr!(
                "Akku: {pct}, noch {dauer}",
                pct = pct,
                dauer = duration_text(d)
            ),
            None => tr!("Akku: {pct}", pct = pct),
        },
        BatteryState::PendingCharge | BatteryState::PendingDischarge => {
            tr!("Akku: {pct}, am Netzteil, lädt nicht", pct = pct)
        }
        BatteryState::Empty => tr!("Akku: {pct}, leer", pct = pct),
        BatteryState::Unknown => tr!("Akku: {pct}", pct = pct),
    };
    let tip = if !state.on_battery {
        format!("{} · {tip}", tr("Netzbetrieb"))
    } else {
        tip
    };
    Some(Indicator::new(battery_icon(b.percentage, charging), tip))
}

/// State word of the battery for the battery popup.
pub fn battery_state_text(state: BatteryState) -> &'static str {
    match state {
        BatteryState::Charging => tr("Wird geladen"),
        BatteryState::Discharging => tr("Akkubetrieb"),
        BatteryState::Full => tr("Vollständig geladen"),
        BatteryState::Empty => tr("Leer"),
        BatteryState::PendingCharge | BatteryState::PendingDischarge => {
            tr("Am Netzteil, lädt nicht")
        }
        BatteryState::Unknown => tr("Unbekannt"),
    }
}

/// Short layout label (`DE`, `US`) when more than one layout is set up.
pub fn keyboard_layout(layouts: &[String], active: usize) -> Option<Indicator> {
    if layouts.len() < 2 {
        return None;
    }
    let current = layouts.get(active).or(layouts.first())?;
    let all = layouts
        .iter()
        .map(|l| l.to_uppercase())
        .collect::<Vec<_>>()
        .join(", ");
    Some(Indicator::new(
        current.to_uppercase(),
        tr!(
            "Tastaturbelegung: {aktiv} (eingerichtet: {alle})",
            aktiv = current.to_uppercase(),
            alle = all
        ),
    ))
}

/// The wireless display: shown while its list is open or it is in use.
pub fn cast(display: Option<&str>) -> Indicator {
    Indicator::new(
        "video-display-wireless",
        match display {
            Some(name) => tr!("Wird gezeigt auf: {name}", name = name),
            None => tr("Auf ein Display übertragen").to_owned(),
        },
    )
}

/// Shown only while a program watches a screen or a window.
pub fn sharing(count: usize) -> Option<Indicator> {
    (count > 0).then(|| {
        Indicator::new(
            "screen-shared",
            tr("Der Bildschirm wird geteilt oder aufgenommen. Anklicken zeigt, was, und beendet es."),
        )
    })
}

/// Updates that wait: shown only while there are some.
pub fn updates(pending: &Pending) -> Option<Indicator> {
    let n = pending.count();
    (n > 0).then(|| {
        Indicator::new(
            "software-update-available",
            orbit_i18n::trn!("{n} Update steht bereit", "{n} Updates stehen bereit", n),
        )
    })
}

/// The bell: count of notifications in the history and do-not-disturb.
pub fn bell(count: usize, dnd: bool) -> Indicator {
    let icon = if dnd {
        "notifications-disabled"
    } else if count > 0 {
        "notification-new"
    } else {
        "notification"
    };
    let tip = match (count, dnd) {
        (0, false) => tr("Keine Benachrichtigungen").to_owned(),
        (0, true) => tr("Nicht stören ist an").to_owned(),
        (n, false) => trn!("{n} Benachrichtigung", "{n} Benachrichtigungen", n),
        (n, true) => trn!(
            "{n} Benachrichtigung, nicht stören",
            "{n} Benachrichtigungen, nicht stören",
            n
        ),
    };
    Indicator::new(icon, tip)
}

/// Strength icon for a row of the WLAN list.
pub fn wifi_row_icon(strength: u8, secure: bool) -> String {
    let lvl = signal_level(strength);
    if secure && lvl != "none" {
        format!("network-wireless-signal-{lvl}-secure")
    } else {
        format!("network-wireless-signal-{lvl}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_system::power::{Battery, WarningLevel};
    use orbit_system::Availability;

    #[test]
    fn text_helpers() {
        assert_eq!(percent(0.456), "46 %");
        assert_eq!(
            duration_text(Duration::from_secs(3 * 3600 + 5 * 60)),
            "3:05 h"
        );
        assert_eq!(duration_text(Duration::from_secs(44 * 60 + 1)), "45 min");
        assert_eq!(signal_level(85), "excellent");
        assert_eq!(signal_level(10), "none");
        assert_eq!(wifi_row_icon(50, true), "network-wireless-signal-ok-secure");
        assert_eq!(wifi_row_icon(5, true), "network-wireless-signal-none");
    }

    #[test]
    fn volume_icons_follow_the_level() {
        assert_eq!(volume_icon(0.5, true), "audio-volume-muted");
        assert_eq!(volume_icon(0.0, false), "audio-volume-muted");
        assert_eq!(volume_icon(0.2, false), "audio-volume-low");
        assert_eq!(volume_icon(0.5, false), "audio-volume-medium");
        assert_eq!(volume_icon(1.0, false), "audio-volume-high");
        assert_eq!(volume_icon(1.3, false), "audio-volume-overamplified");
    }

    #[test]
    fn battery_icon_and_tooltip() {
        assert_eq!(battery_icon(76.0, false), "battery-level-80");
        assert_eq!(battery_icon(3.0, true), "battery-level-0-charging");
        assert_eq!(battery_icon(100.0, false), "battery-level-100");
        let mut s = PowerState {
            on_battery: true,
            upower: Availability::Available,
            ..PowerState::default()
        };
        assert_eq!(battery(&s), None);
        s.battery = Some(Battery {
            percentage: 64.4,
            state: BatteryState::Discharging,
            time_to_empty: Some(Duration::from_secs(2 * 3600 + 10 * 60)),
            time_to_full: None,
            icon_name: String::new(),
            warning: WarningLevel::None,
        });
        let b = battery(&s);
        assert_eq!(
            b,
            Some(Indicator::new(
                "battery-level-60",
                "Akku: 64 %, noch 2:10 h"
            ))
        );
        s.on_battery = false;
        if let Some(b) = s.battery.as_mut() {
            b.state = BatteryState::Full;
            b.percentage = 98.0;
        }
        assert_eq!(
            battery(&s),
            Some(Indicator::new(
                "battery-level-100-charging",
                "Netzbetrieb · Akku: 98 %, vollständig geladen"
            ))
        );
        s.upower = Availability::Unavailable;
        assert!(battery(&s).is_some());
        s.battery = None;
        assert_eq!(battery(&s), None);
    }

    #[test]
    fn missing_services_hide_their_icons() {
        assert_eq!(network(&NetworkState::default()), None);
        assert_eq!(bluetooth(&BluetoothState::default()), None);
        assert_eq!(volume(&AudioState::default()), None);
        assert_eq!(keyboard_layout(&["de".into()], 0), None);
        let k = keyboard_layout(&["de".into(), "us".into()], 1);
        assert_eq!(k.map(|k| k.icon), Some("US".to_owned()));
    }

    #[test]
    fn bell_counts() {
        assert_eq!(bell(0, false).icon, "notification");
        assert_eq!(bell(3, false).tooltip, "3 Benachrichtigungen");
        assert_eq!(bell(1, true).icon, "notifications-disabled");
    }
}
