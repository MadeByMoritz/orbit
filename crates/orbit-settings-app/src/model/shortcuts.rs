// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The compositor's key bindings: its built-in defaults, the `[keys]`
//! overrides of `compositor.toml` and the edits that assign, reset or
//! disable the shortcut of an action.
//!
//! The compositor always loads its defaults and lets the file override
//! them; the value `none` removes a binding. So a default combination is
//! switched off with `none`, while a combination the user added is simply
//! deleted again.

use orbit_i18n::tr;

use super::keys;

/// A key combination, compared by meaning rather than spelling.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Combo {
    pub logo: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Canonical key name; `Super` alone stands for tapping Super.
    pub key: String,
}

impl Combo {
    pub fn parse(text: &str) -> Result<Combo, String> {
        let parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let Some((key, mods)) = parts.split_last() else {
            return Err(tr("Die Tastenkombination ist leer.").into());
        };
        let mut c = Combo {
            logo: false,
            ctrl: false,
            alt: false,
            shift: false,
            key: String::new(),
        };
        for m in mods {
            match m.to_ascii_lowercase().as_str() {
                "super" | "mod" | "logo" | "win" => c.logo = true,
                "ctrl" | "control" => c.ctrl = true,
                "alt" => c.alt = true,
                "shift" => c.shift = true,
                other => return Err(tr!("Unbekannte Zusatztaste „{name}“.", name = other)),
            }
        }
        if key.is_empty() {
            return Err(tr("Der Tastenkombination fehlt die Taste.").into());
        }
        c.key = if matches!(
            key.to_ascii_lowercase().as_str(),
            "super" | "mod" | "logo" | "win"
        ) {
            if !mods.is_empty() {
                return Err(
                    tr("Super allein lässt sich nicht mit Zusatztasten kombinieren.").into(),
                );
            }
            "Super".to_owned()
        } else {
            keys::canonical(key)
        };
        Ok(c)
    }

    /// Tapping Super on its own.
    pub fn is_tap(&self) -> bool {
        self.key == "Super" && !(self.logo || self.ctrl || self.alt || self.shift)
    }

    /// The spelling written to `compositor.toml`.
    pub fn to_config(&self) -> String {
        let mut s = String::new();
        for (on, name) in [
            (self.logo, "Super"),
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
        ] {
            if on {
                s.push_str(name);
                s.push('+');
            }
        }
        s.push_str(&self.key);
        s
    }

    /// The spelling shown to the user.
    pub fn label(&self) -> String {
        if self.is_tap() {
            return tr("Super (antippen)").to_owned();
        }
        let mut parts: Vec<String> = Vec::new();
        for (on, name) in [
            (self.logo, "Super"),
            (self.ctrl, tr("Strg")),
            (self.alt, "Alt"),
            (self.shift, tr("Umschalt")),
        ] {
            if on {
                parts.push(name.to_owned());
            }
        }
        parts.push(keys::label(&self.key));
        parts.join(" + ")
    }
}

/// The compositor's built-in bindings, in its order: a copy of
/// `default_binding_text` in `crates/orbit-comp/src/config.rs`, which a
/// test compares against that file. The compositor itself is too heavy to
/// link into a settings window.
pub fn defaults() -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = [
        ("Super+Return", "terminal"),
        ("Ctrl+Shift+Escape", "spawn orbit-sysmon"),
        ("Super+q", "close"),
        ("Super+Shift+q", "close"),
        ("Alt+F4", "close"),
        ("Alt+Tab", "switch-window next"),
        ("Alt+Shift+Tab", "switch-window previous"),
        ("Super+f", "fullscreen"),
        ("Super+m", "maximize"),
        ("Super+n", "minimize"),
        ("Super+Shift+m", "unminimize"),
        ("Super+t", "toggle-tiling"),
        ("Super+Prior", "opacity up"),
        ("Super+Next", "opacity down"),
        ("Super+KP_Prior", "opacity up"),
        ("Super+KP_Next", "opacity down"),
        ("Super", "emit start-menu-toggle"),
        ("Super+Shift+space", "toggle-floating"),
        ("Print", "screenshot"),
        ("Super+Print", "screenshot-window"),
        ("Shift+Print", "screenshot-area"),
        ("Super+l", "lock"),
        ("Super+k", "emit cast-menu"),
        ("Super+v", "emit clipboard-menu"),
        ("Super+period", "spawn orbit-emoji"),
        ("Super+Shift+r", "spawn orbit-record --toggle"),
        ("Super+plus", "zoom in"),
        ("Super+KP_Add", "zoom in"),
        ("Super+minus", "zoom out"),
        ("Super+KP_Subtract", "zoom out"),
        ("Super+0", "zoom off"),
        ("Super+space", "layout next"),
        ("XF86AudioRaiseVolume", "emit volume-up"),
        ("XF86AudioLowerVolume", "emit volume-down"),
        ("XF86AudioMute", "emit volume-mute"),
        ("XF86AudioMicMute", "emit mic-mute"),
        ("XF86MonBrightnessUp", "emit brightness-up"),
        ("XF86MonBrightnessDown", "emit brightness-down"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_owned(), b.to_owned()))
    .collect();
    for (key, dir) in [
        ("Left", "left"),
        ("Right", "right"),
        ("Up", "up"),
        ("Down", "down"),
    ] {
        list.push((format!("Super+{key}"), format!("focus {dir}")));
        list.push((format!("Super+Shift+{key}"), format!("move {dir}")));
        list.push((format!("Super+Ctrl+{key}"), format!("resize {dir}")));
    }
    for n in 1..=9 {
        list.push((format!("Super+{n}"), format!("desktop {n}")));
        list.push((format!("Super+Shift+{n}"), format!("move-to-desktop {n}")));
    }
    list
}

/// The topics the shortcut list is sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Programs,
    Windows,
    Desktops,
    Screen,
    Media,
    Other,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Group::Programs => tr("Programme"),
            Group::Windows => tr("Fenster"),
            Group::Desktops => tr("Arbeitsflächen"),
            Group::Screen => tr("Bildschirm und Sitzung"),
            Group::Media => tr("Ton und Helligkeit"),
            Group::Other => tr("Weitere"),
        }
    }
}

/// The topic of an action.
pub fn group(action: &str) -> Group {
    let words: Vec<&str> = action.split_whitespace().collect();
    match words.as_slice() {
        ["terminal"] | ["spawn", ..] | ["emit", "start-menu-toggle" | "clipboard-menu"] => {
            Group::Programs
        }
        ["close" | "fullscreen" | "maximize" | "minimize" | "unminimize" | "toggle-tiling"
        | "toggle-floating" | "keep-above" | "activate"]
        | ["opacity" | "focus" | "move" | "swap" | "resize", _] => Group::Windows,
        ["desktop" | "move-to-desktop", _] => Group::Desktops,
        ["screenshot" | "screenshot-window" | "screenshot-area" | "lock" | "screen-off"
        | "logout" | "stop-sharing"]
        | ["emit", "cast-menu"]
        | ["focus-output" | "move-to-output" | "zoom", _] => Group::Screen,
        ["emit", "volume-up" | "volume-down" | "volume-mute" | "mic-mute" | "brightness-up"
        | "brightness-down"] => Group::Media,
        _ => Group::Other,
    }
}

fn direction(word: &str) -> Option<&'static str> {
    Some(match word {
        "left" => tr("links"),
        "right" => tr("rechts"),
        "up" => tr("oben"),
        "down" => tr("unten"),
        _ => return None,
    })
}

/// Name of an action in the user's language, the raw text for unknown ones.
pub fn action_label(action: &str) -> String {
    let words: Vec<&str> = action.split_whitespace().collect();
    let fixed = match words.as_slice() {
        ["terminal"] => tr("Terminal öffnen"),
        ["spawn", "orbit-sysmon"] => tr("Taskmanager öffnen"),
        ["spawn", "orbit-emoji"] => tr("Emoji und Zeichen einfügen"),
        ["spawn", "orbit-record", "--toggle"] => tr("Bildschirm als Video aufnehmen, beenden"),
        ["close"] => tr("Fenster schließen"),
        ["switch-window", "next"] => tr("Zum zuletzt benutzten Fenster wechseln"),
        ["switch-window", "previous"] => tr("Fenster in umgekehrter Reihenfolge wechseln"),
        ["fullscreen"] => tr("Vollbild ein/aus"),
        ["maximize"] => tr("Fenster maximieren"),
        ["minimize"] => tr("Fenster minimieren"),
        ["unminimize"] => tr("Minimiertes Fenster zurückholen"),
        ["toggle-tiling"] => tr("Kachelmodus ein/aus"),
        ["toggle-floating"] => tr("Fenster schwebend ein/aus"),
        ["keep-above"] => tr("Fenster im Vordergrund halten"),
        ["opacity", "up"] => tr("Deckkraft von Komet erhöhen"),
        ["opacity", "down"] => tr("Deckkraft von Komet verringern"),
        ["emit", "start-menu-toggle"] => tr("Startmenü öffnen"),
        ["screenshot"] => tr("Bildschirmfoto"),
        ["screenshot-window"] => tr("Bildschirmfoto des Fensters"),
        ["screenshot-area"] => tr("Bildschirmfoto eines Bereichs"),
        ["lock"] => tr("Bildschirm sperren"),
        ["screen-off"] => tr("Bildschirm ausschalten"),
        ["emit", "cast-menu"] => tr("Auf ein Display übertragen"),
        ["emit", "clipboard-menu"] => tr("Verlauf der Zwischenablage"),
        ["stop-sharing"] => tr("Bildschirm nicht mehr teilen"),
        ["logout"] => tr("Abmelden"),
        ["zoom", "in"] => tr("Bildschirm vergrößern"),
        ["zoom", "out"] => tr("Bildschirm verkleinern"),
        ["zoom", "off"] => tr("Vergrößerung aus"),
        ["layout", "next"] => tr("Nächste Tastaturbelegung"),
        ["layout", "previous"] => tr("Vorige Tastaturbelegung"),
        ["emit", "volume-up"] => tr("Lautstärke erhöhen"),
        ["emit", "volume-down"] => tr("Lautstärke verringern"),
        ["emit", "volume-mute"] => tr("Ton stummschalten"),
        ["emit", "mic-mute"] => tr("Mikrofon stummschalten"),
        ["emit", "brightness-up"] => tr("Helligkeit erhöhen"),
        ["emit", "brightness-down"] => tr("Helligkeit verringern"),
        ["reload-config"] => tr("Einstellungen des Compositors neu laden"),
        ["quit"] => tr("Compositor beenden"),
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.to_owned();
    }
    match words.as_slice() {
        ["focus", d] => direction(d).map(|r| tr!("Fokus nach {richtung}", richtung = r)),
        ["move", d] => direction(d).map(|r| tr!("Fenster nach {richtung} schieben", richtung = r)),
        ["swap", d] => direction(d).map(|r| tr!("Fenster nach {richtung} tauschen", richtung = r)),
        ["resize", d] => direction(d).map(|r| tr!("Größe nach {richtung} ändern", richtung = r)),
        ["focus-output", d] => {
            direction(d).map(|r| tr!("Fokus auf den Bildschirm {richtung}", richtung = r))
        }
        ["move-to-output", d] => {
            direction(d).map(|r| tr!("Fenster auf den Bildschirm {richtung}", richtung = r))
        }
        ["desktop", "next"] => Some(tr("Nächste Arbeitsfläche").to_owned()),
        ["desktop", "previous"] => Some(tr("Vorige Arbeitsfläche").to_owned()),
        ["desktop", n] => Some(tr!("Arbeitsfläche {n}", n = n)),
        ["move-to-desktop", n] => Some(tr!("Fenster auf Arbeitsfläche {n}", n = n)),
        ["vt", n] => Some(tr!("Konsole {n}", n = n)),
        ["spawn", command @ ..] if !command.is_empty() => {
            Some(tr!("„{befehl}“ starten", befehl = command.join(" ")))
        }
        _ => None,
    }
    .unwrap_or_else(|| action.to_owned())
}

/// The value that removes a binding.
pub const NONE: &str = "none";

/// Bindings in effect: the defaults with the file's entries on top.
/// Entries that do not parse are skipped, as the compositor does.
pub fn effective(file: &[(String, String)]) -> Vec<(Combo, String)> {
    let mut out: Vec<(Combo, String)> = Vec::new();
    for (combo, action) in defaults().iter().chain(file.iter()) {
        let Ok(c) = Combo::parse(combo) else {
            continue;
        };
        out.retain(|(o, _)| *o != c);
        if action.trim() != NONE {
            out.push((c, action.trim().to_owned()));
        }
    }
    out
}

/// One line of the shortcut list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub group: Group,
    pub action: String,
    pub label: String,
    pub combos: Vec<Combo>,
    /// The combos match the defaults.
    pub is_default: bool,
}

impl Row {
    pub fn combo_label(&self) -> String {
        if self.combos.is_empty() {
            tr("Aus").to_owned()
        } else {
            self.combos
                .iter()
                .map(Combo::label)
                .collect::<Vec<_>>()
                .join(", ")
        }
    }
}

/// Actions without a shortcut of their own that are worth one.
const FURTHER: [&str; 10] = [
    "keep-above",
    "swap left",
    "swap right",
    "desktop previous",
    "desktop next",
    "focus-output left",
    "focus-output right",
    "move-to-output left",
    "move-to-output right",
    "screen-off",
];

fn default_combos(action: &str) -> Vec<Combo> {
    defaults()
        .into_iter()
        .filter(|(_, a)| a == action)
        .filter_map(|(c, _)| Combo::parse(&c).ok())
        .collect()
}

/// Every action of the defaults in their order, further ones that have no
/// shortcut yet, then the actions only the file mentions.
pub fn rows(file: &[(String, String)]) -> Vec<Row> {
    let eff = effective(file);
    let mut actions: Vec<String> = Vec::new();
    let named = defaults().into_iter().map(|(_, a)| a);
    let further = FURTHER.iter().map(|a| (*a).to_owned());
    for a in named
        .chain(further)
        .chain(eff.iter().map(|(_, a)| a.clone()))
    {
        if !actions.contains(&a) {
            actions.push(a);
        }
    }
    // Stable: within a topic the compositor's order stays.
    actions.sort_by_key(|a| group(a));
    actions
        .into_iter()
        .map(|action| {
            let combos: Vec<Combo> = eff
                .iter()
                .filter(|(_, a)| *a == action)
                .map(|(c, _)| c.clone())
                .collect();
            let mut want = default_combos(&action);
            let mut have = combos.clone();
            want.sort_by_key(Combo::to_config);
            have.sort_by_key(Combo::to_config);
            Row {
                group: group(&action),
                label: action_label(&action),
                is_default: want == have,
                combos,
                action,
            }
        })
        .collect()
}

/// The action `combo` triggers, unless it is `except`.
pub fn conflict(file: &[(String, String)], combo: &Combo, except: &str) -> Option<String> {
    effective(file)
        .into_iter()
        .find(|(c, a)| c == combo && a != except)
        .map(|(_, a)| a)
}

/// A change of one `[keys]` entry: `Some(value)` writes it, `None` deletes
/// the line so the default applies again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub combo: Combo,
    pub value: Option<String>,
}

fn is_default(combo: &Combo) -> Option<String> {
    defaults()
        .into_iter()
        .find(|(c, _)| Combo::parse(c).is_ok_and(|c| c == *combo))
        .map(|(_, a)| a)
}

/// Take `combo` away from whatever has it now.
fn release(combo: &Combo) -> Edit {
    Edit {
        combo: combo.clone(),
        value: is_default(combo).map(|_| NONE.to_owned()),
    }
}

/// Make `combo` the only shortcut of `action`; other actions lose it.
pub fn assign(file: &[(String, String)], action: &str, combo: &Combo) -> Vec<Edit> {
    let mut edits: Vec<Edit> = effective(file)
        .into_iter()
        .filter(|(c, a)| a == action && c != combo)
        .map(|(c, _)| release(&c))
        .collect();
    let value = if is_default(combo).as_deref() == Some(action) {
        None
    } else {
        Some(action.to_owned())
    };
    edits.push(Edit {
        combo: combo.clone(),
        value,
    });
    edits
}

/// Back to the built-in shortcuts of `action`.
pub fn reset(file: &[(String, String)], action: &str) -> Vec<Edit> {
    let mut edits: Vec<Edit> = effective(file)
        .into_iter()
        .filter(|(c, a)| a == action && is_default(c).as_deref() != Some(action))
        .map(|(c, _)| release(&c))
        .collect();
    for c in default_combos(action) {
        edits.push(Edit {
            combo: c,
            value: None,
        });
    }
    edits
}

/// Back to the built-in shortcuts of every action: all entries of the
/// file go.
pub fn reset_all(file: &[(String, String)]) -> Vec<Edit> {
    file.iter()
        .filter_map(|(c, _)| Combo::parse(c).ok())
        .map(|combo| Edit { combo, value: None })
        .collect()
}

/// No shortcut for `action`.
pub fn disable(file: &[(String, String)], action: &str) -> Vec<Edit> {
    effective(file)
        .into_iter()
        .filter(|(_, a)| a == action)
        .map(|(c, _)| release(&c))
        .collect()
}

/// Apply edits to a file's `[keys]` list, matching entries by meaning.
pub fn apply(file: &mut Vec<(String, String)>, edits: &[Edit]) {
    for e in edits {
        let pos = file
            .iter()
            .position(|(c, _)| Combo::parse(c).is_ok_and(|c| c == e.combo));
        match (&e.value, pos) {
            (Some(v), Some(i)) => {
                if let Some(entry) = file.get_mut(i) {
                    entry.1 = v.clone();
                }
            }
            (Some(v), None) => file.push((e.combo.to_config(), v.clone())),
            (None, Some(i)) => {
                file.remove(i);
            }
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn combo(s: &str) -> Combo {
        Combo::parse(s).unwrap_or_else(|e| panic!("{e}"))
    }

    fn file(entries: &[(&str, &str)]) -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    fn after(f: &[(String, String)], edits: &[Edit]) -> Vec<(String, String)> {
        let mut f = f.to_vec();
        apply(&mut f, edits);
        f
    }

    fn row<'a>(rows: &'a [Row], action: &str) -> &'a Row {
        rows.iter()
            .find(|r| r.action == action)
            .unwrap_or_else(|| panic!("{action} fehlt"))
    }

    #[test]
    fn combos_compare_by_meaning() {
        assert_eq!(combo("super+SHIFT+Q"), combo("Super+Shift+q"));
        assert_eq!(combo("Super+Enter"), combo("Super+Return"));
        assert_eq!(combo("Shift+Super+f").to_config(), "Super+Shift+f");
        assert!(combo("Super").is_tap());
        assert!(Combo::parse("Ctrl+Super").is_err());
        assert!(Combo::parse("Hyper+a").is_err());
        assert!(Combo::parse("Super+").is_err());
        assert_eq!(
            combo("Super+Ctrl+Left").label(),
            "Super + Strg + Pfeil links"
        );
    }

    #[test]
    fn defaults_parse_and_cover_every_action() {
        for (c, _) in defaults() {
            assert!(Combo::parse(&c).is_ok(), "{c}");
        }
        let rows = rows(&[]);
        assert!(rows
            .iter()
            .all(|r| r.is_default && r.combos.is_empty() == FURTHER.contains(&r.action.as_str())));
        for action in FURTHER {
            assert!(action.parse::<orbit_ipc::Action>().is_ok(), "{action}");
            assert_ne!(action_label(action), action);
        }
        // Super+Q, Super+Shift+Q and Alt+F4.
        assert_eq!(row(&rows, "close").combos.len(), 3);
        assert_eq!(row(&rows, "switch-window next").combos.len(), 1);
        assert_eq!(row(&rows, "terminal").label, "Terminal öffnen");
        assert_eq!(
            row(&rows, "move-to-desktop 3").label,
            "Fenster auf Arbeitsfläche 3"
        );
        assert_eq!(row(&rows, "lock").combos, [combo("Super+l")]);
        assert_eq!(row(&rows, "emit volume-up").label, "Lautstärke erhöhen");
    }

    /// The literal pairs and the two loops of `default_binding_text`.
    fn compositor_defaults(source: &str) -> Vec<(String, String)> {
        let start = source
            .find("pub fn default_binding_text")
            .unwrap_or_else(|| panic!("default_binding_text fehlt"));
        let body = &source[start..];
        let end = body.find("\n}\n").unwrap_or(body.len());
        let body = &body[..end];
        let pairs = |text: &str| -> Vec<(String, String)> {
            let mut out = Vec::new();
            for line in text.lines() {
                let quoted: Vec<&str> = line.trim().split('"').collect();
                if line.trim().starts_with("(\"") && quoted.len() >= 5 {
                    out.push((quoted[1].to_owned(), quoted[3].to_owned()));
                }
            }
            out
        };
        let loops = body.find("for (key, dir)").unwrap_or(body.len());
        let mut list = pairs(&body[..loops]);
        let dirs = pairs(&body[loops..]);
        assert_eq!(dirs.len(), 4, "direction table changed");
        let rest = &body[loops..];
        for (key, dir) in dirs {
            for (mods, action) in [
                ("Super", "focus"),
                ("Super+Shift", "move"),
                ("Super+Ctrl", "resize"),
            ] {
                assert!(
                    rest.contains(&format!(
                        "format!(\"{mods}+{{key}}\"), format!(\"{action} {{dir}}\")"
                    )),
                    "{mods} {action}"
                );
                list.push((format!("{mods}+{key}"), format!("{action} {dir}")));
            }
        }
        assert!(rest.contains("for n in 1..=9"));
        assert!(rest.contains("format!(\"Super+{n}\"), format!(\"desktop {n}\")"));
        assert!(rest.contains("format!(\"Super+Shift+{n}\"), format!(\"move-to-desktop {n}\")"));
        for n in 1..=9 {
            list.push((format!("Super+{n}"), format!("desktop {n}")));
            list.push((format!("Super+Shift+{n}"), format!("move-to-desktop {n}")));
        }
        list
    }

    #[test]
    fn defaults_match_the_compositor_source() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../orbit-comp/src/config.rs");
        let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(defaults(), compositor_defaults(&source));
    }

    #[test]
    fn actions_are_sorted_by_topic() {
        let rows = rows(&file(&[("Super+e", "spawn orbit-files")]));
        let groups: Vec<Group> = rows.iter().map(|r| r.group).collect();
        let mut sorted = groups.clone();
        sorted.sort();
        assert_eq!(groups, sorted);
        assert_eq!(group("terminal"), Group::Programs);
        assert_eq!(group("opacity up"), Group::Windows);
        assert_eq!(group("move-to-desktop 4"), Group::Desktops);
        assert_eq!(group("screenshot-area"), Group::Screen);
        assert_eq!(group("emit mic-mute"), Group::Media);
        assert_eq!(group("emit files"), Group::Other);
        assert_eq!(
            row(&rows, "spawn orbit-files").label,
            "„orbit-files“ starten"
        );
        assert_eq!(action_label("emit files"), "emit files");
    }

    #[test]
    fn resetting_everything_empties_the_table() {
        let f = file(&[("Super+q", "none"), ("Super+x", "close"), ("kaputt+", "x")]);
        let f = after(&f, &reset_all(&f));
        assert_eq!(f, file(&[("kaputt+", "x")]));
    }

    #[test]
    fn file_entries_override_and_none_removes() {
        let f = file(&[
            ("Super+f", "none"),
            ("Super+Shift+f", "fullscreen"),
            ("Super+e", "spawn foot"),
        ]);
        let rows = rows(&f);
        let full = row(&rows, "fullscreen");
        assert_eq!(full.combos, [combo("Super+Shift+f")]);
        assert!(!full.is_default);
        assert_eq!(row(&rows, "spawn foot").combos, [combo("Super+e")]);
    }

    #[test]
    fn conflicts_name_the_other_action() {
        assert_eq!(
            conflict(&[], &combo("Super+f"), "terminal").as_deref(),
            Some("fullscreen")
        );
        assert_eq!(conflict(&[], &combo("Super+f"), "fullscreen"), None);
        assert_eq!(conflict(&[], &combo("Super+y"), "terminal"), None);
    }

    #[test]
    fn assigning_moves_the_shortcut() {
        let f = after(&[], &assign(&[], "fullscreen", &combo("Super+Shift+f")));
        assert_eq!(
            f,
            file(&[("Super+f", "none"), ("Super+Shift+f", "fullscreen")])
        );
        // Taking a combination from another action leaves that one without.
        let f2 = after(&f, &assign(&f, "terminal", &combo("Super+Shift+f")));
        let rows = rows(&f2);
        assert_eq!(row(&rows, "terminal").combos, [combo("Super+Shift+f")]);
        assert!(row(&rows, "fullscreen").combos.is_empty());
        assert_eq!(row(&rows, "fullscreen").combo_label(), "Aus");
    }

    #[test]
    fn assigning_the_default_back_cleans_up() {
        let f = after(&[], &assign(&[], "fullscreen", &combo("Super+Shift+f")));
        let f = after(&f, &assign(&f, "fullscreen", &combo("Super+f")));
        assert!(f.is_empty(), "{f:?}");
    }

    #[test]
    fn reset_restores_the_defaults() {
        let f = file(&[
            ("Super+q", "none"),
            ("Super+x", "close"),
            ("super+shift+Q", "maximize"),
        ]);
        let f = after(&f, &reset(&f, "close"));
        assert!(f.is_empty(), "{f:?}");
        assert!(rows(&f).iter().all(|r| r.is_default));
    }

    #[test]
    fn disable_switches_defaults_off_and_drops_own_entries() {
        let f = file(&[("Super+x", "close")]);
        let f = after(&f, &disable(&f, "close"));
        assert_eq!(
            f,
            file(&[
                ("Super+q", "none"),
                ("Super+Shift+q", "none"),
                ("Alt+F4", "none")
            ])
        );
        assert!(row(&rows(&f), "close").combos.is_empty());
    }
}
