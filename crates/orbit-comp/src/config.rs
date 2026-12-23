// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `compositor.toml`: loading, migration, defaults and key bindings.
//!
//! A broken file never stops the compositor: every section is read on its
//! own, invalid parts fall back to their defaults and produce a warning.

use std::path::{Path, PathBuf};

use crate::colour::screen::{Wish, WHITES};
use orbit_ipc::Action;
use orbit_settings::{InputSettings, SettingsFile};
use serde::Deserialize;
use smithay::input::keyboard::{xkb, Keysym, ModifiersState};

/// Version written by this compositor.
pub const CURRENT_VERSION: i64 = 3;

/// The commented default file, written on first start.
pub const DEFAULT_FILE: &str = include_str!("../compositor.toml");

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CursorConfig {
    /// Xcursor theme; empty means `XCURSOR_THEME` or the built-in arrow.
    pub theme: String,
    pub size: u32,
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self {
            theme: String::new(),
            size: 24,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LayoutConfig {
    /// Gap between tiles and to the output edge, in logical pixels.
    pub gaps: i32,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            gaps: crate::deco::theme::metrics::GAP,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalConfig {
    pub command: Vec<String>,
    /// Opacity of terminal content, 0.4 to 1.0.
    pub opacity: f32,
    /// App ids that count as terminals.
    pub app_ids: Vec<String>,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            command: vec![DEFAULT_TERMINAL.into()],
            opacity: 0.9,
            app_ids: vec![
                DEFAULT_TERMINAL.into(),
                FALLBACK_TERMINAL.into(),
                "footclient".into(),
                "orbit-terminal".into(),
            ],
        }
    }
}

/// The desktop's own terminal, started by default.
pub const DEFAULT_TERMINAL: &str = "komet";
/// Started instead when the configured terminal is not installed, so the
/// terminal shortcut never does nothing.
pub const FALLBACK_TERMINAL: &str = "foot";

impl TerminalConfig {
    /// The command to start: the configured one, or the fallback terminal
    /// when `installed` says its program cannot be found.
    pub fn resolved_command(&self, installed: impl Fn(&str) -> bool) -> Vec<String> {
        match self.command.first() {
            Some(program) if installed(program) => self.command.clone(),
            _ => vec![FALLBACK_TERMINAL.into()],
        }
    }
}

/// Whether `program` can be started: an executable file, looked up in the
/// directories of `path` unless it names a path itself.
pub fn program_installed(program: &str, path: Option<&std::ffi::OsStr>) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let executable = |file: &std::path::Path| {
        std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return executable(std::path::Path::new(program));
    }
    path.is_some_and(|dirs| std::env::split_paths(dirs).any(|dir| executable(&dir.join(program))))
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LockConfig {
    /// The ext-session-lock client started by `lock`, idle and logind.
    pub command: Vec<String>,
}

impl Default for LockConfig {
    fn default() -> Self {
        Self {
            command: vec!["orbit-lock".into()],
        }
    }
}

/// Lowest and highest terminal opacity and the step of the shortcuts.
pub const OPACITY_RANGE: (f32, f32) = (0.4, 1.0);
pub const OPACITY_STEP: f32 = 0.05;

/// Set `opacity` in the `[terminal]` section of a config text, keeping
/// everything else (comments, order) as it is.
pub fn set_terminal_opacity(text: &str, opacity: f32) -> String {
    let line = format!("opacity = {opacity:.2}");
    let mut out: Vec<String> = Vec::new();
    let mut in_terminal = false;
    let mut done = false;
    for l in text.lines() {
        let trimmed = l.trim();
        if trimmed.starts_with('[') {
            if in_terminal && !done {
                out.push(line.clone());
                done = true;
            }
            in_terminal = trimmed == "[terminal]";
        } else if in_terminal
            && !done
            && trimmed.split('=').next().map(str::trim) == Some("opacity")
        {
            out.push(line.clone());
            done = true;
            continue;
        }
        out.push(l.to_owned());
    }
    if !done {
        if !in_terminal {
            out.push(String::new());
            out.push("[terminal]".into());
        }
        out.push(line);
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

/// A mode as `compositor.toml` names it: `WIDTHxHEIGHT@HZ`, the rate being
/// optional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeSpec {
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: Option<i32>,
}

impl ModeSpec {
    pub fn parse(text: &str) -> Option<Self> {
        orbit_ipc::parse_mode(text).map(|(width, height, refresh_mhz)| Self {
            width,
            height,
            refresh_mhz,
        })
    }

    pub fn text(&self) -> String {
        orbit_ipc::format_mode(self.width, self.height, self.refresh_mhz)
    }

    /// The best of `modes` (`(width, height, refresh_mhz)`) for this wish:
    /// the same size and the nearest rate, which may be off by up to one
    /// hertz because files usually say `@60` for 59.94 or 60.01 Hz. Without
    /// a rate the highest one wins.
    pub fn pick(&self, modes: &[(i32, i32, i32)]) -> Option<(i32, i32, i32)> {
        let same_size = modes
            .iter()
            .copied()
            .filter(|(w, h, _)| (*w, *h) == (self.width, self.height));
        match self.refresh_mhz {
            None => same_size.max_by_key(|(_, _, mhz)| *mhz),
            Some(wanted) => same_size
                .filter(|(_, _, mhz)| (mhz - wanted).abs() <= 1000)
                .min_by_key(|(_, _, mhz)| (mhz - wanted).abs()),
        }
    }
}

/// Scales a screen may have.
pub const SCALE_RANGE: (f64, f64) = (0.5, 4.0);

/// Scales are kept on the grid of the fractional-scale protocol (1/120),
/// so clients are told exactly the value that is in effect.
pub fn snap_scale(scale: f64) -> f64 {
    (scale * 120.0).round() / 120.0
}

/// One `[[output]]` entry: what the user chose for a screen.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputConfig {
    /// Connector name such as the one shown by `orbitctl outputs`.
    pub name: String,
    /// `MAKE/MODEL/SERIAL` from the EDID of the screen the entry was made
    /// for. With it, the entry follows that screen to another connector
    /// and does not apply to a different screen on the same connector.
    pub edid: Option<String>,
    /// Missing: chosen after the pixel density of the screen.
    pub scale: Option<f64>,
    /// Position in the global space; outputs without one are placed side by
    /// side from left to right.
    pub x: Option<i32>,
    pub y: Option<i32>,
    /// Missing: the mode the screen prefers.
    pub mode: Option<ModeSpec>,
    pub enabled: bool,
    /// Name of the screen whose picture this one shows.
    pub mirror: Option<String>,
    /// How far it is turned clockwise: 0, 90, 180 or 270 degrees.
    pub rotation: u16,
    /// The main screen, which has the panel.
    pub primary: bool,
    /// `hdr`, `white` and `profile`.
    pub colours: Wish,
}

impl OutputConfig {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            edid: None,
            scale: None,
            x: None,
            y: None,
            mode: None,
            enabled: true,
            mirror: None,
            rotation: 0,
            primary: false,
            colours: Wish::default(),
        }
    }

    /// How well the entry fits a connected screen: 3 for the same screen on
    /// the same connector, 2 for the same screen elsewhere, 1 for the same
    /// connector when either side has no EDID to compare, 0 for no match.
    fn fit(&self, name: &str, edid: &str) -> u8 {
        match (self.edid.as_deref(), edid.is_empty()) {
            (Some(own), false) if own == edid => 2 + u8::from(self.name == name),
            (Some(_), false) => 0,
            _ => u8::from(self.name == name),
        }
    }
}

/// Index of the entry for a screen among `(name, edid)` pairs.
fn best_output<'a>(
    entries: impl Iterator<Item = &'a OutputConfig>,
    name: &str,
    edid: &str,
) -> Option<usize> {
    let mut best: Option<(usize, u8)> = None;
    for (i, entry) in entries.enumerate() {
        let fit = entry.fit(name, edid);
        if fit > best.map(|(_, f)| f).unwrap_or(0) {
            best = Some((i, fit));
        }
    }
    best.map(|(i, _)| i)
}

/// `[[output]]` as it stands in the file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputEntry {
    name: String,
    #[serde(default)]
    edid: Option<String>,
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default)]
    x: Option<i32>,
    #[serde(default)]
    y: Option<i32>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default = "enabled_default")]
    enabled: bool,
    #[serde(default)]
    mirror: Option<String>,
    #[serde(default)]
    rotation: u16,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    hdr: bool,
    #[serde(default)]
    white: Option<u32>,
    #[serde(default)]
    profile: Option<String>,
}

fn enabled_default() -> bool {
    true
}

impl OutputEntry {
    fn check(self) -> Result<OutputConfig, String> {
        let name = &self.name;
        if name.trim().is_empty() {
            return Err("[[output]] entry without a name ignored".into());
        }
        if let Some(scale) = self.scale {
            if !scale.is_finite() || !(SCALE_RANGE.0..=SCALE_RANGE.1).contains(&scale) {
                return Err(format!(
                    "[[output]] '{name}': scale {scale} out of range 0.5..=4.0, ignored"
                ));
            }
        }
        let mode = match self.mode.as_deref() {
            None => None,
            Some(text) => Some(ModeSpec::parse(text).ok_or_else(|| {
                format!(
                    "[[output]] '{name}': mode '{text}' is not WIDTHxHEIGHT@HZ \
                     (e.g. 1920x1080@60), ignored"
                )
            })?),
        };
        if self.mirror.as_deref() == Some(name.as_str()) {
            return Err(format!(
                "[[output]] '{name}': a screen cannot mirror itself, ignored"
            ));
        }
        if !matches!(self.rotation, 0 | 90 | 180 | 270) {
            return Err(format!(
                "[[output]] '{name}': rotation {} is not 0, 90, 180 or 270, ignored",
                self.rotation
            ));
        }
        if let Some(white) = self.white.filter(|w| !WHITES.contains(w)) {
            return Err(format!(
                "[[output]] '{name}': white {white} out of range 80..=500, ignored"
            ));
        }
        Ok(OutputConfig {
            name: self.name,
            edid: self.edid.filter(|e| !e.is_empty()),
            scale: self.scale.map(snap_scale),
            x: self.x,
            y: self.y,
            mode,
            enabled: self.enabled,
            mirror: self.mirror.filter(|m| !m.is_empty()),
            rotation: self.rotation,
            primary: self.primary,
            colours: Wish {
                hdr: self.hdr,
                white: self.white.unwrap_or(Wish::default().white),
                profile: self.profile.filter(|p| !p.is_empty()),
            },
        })
    }
}

/// A scale as it is written to the file: `1.0`, `1.25`, `1.3333`.
fn scale_text(scale: f64) -> String {
    let text = format!("{scale:.4}");
    let text = text.trim_end_matches('0');
    if text.ends_with('.') {
        format!("{text}0")
    } else {
        text.to_owned()
    }
}

/// A TOML basic string.
fn toml_string(text: &str) -> String {
    toml::Value::String(text.to_owned()).to_string()
}

fn is_header(line: &str) -> bool {
    line.trim_start().starts_with('[')
}

/// The value of a `key = value` line without a trailing comment.
fn line_value(line: &str) -> Option<&str> {
    let value = line.split_once('=')?.1.trim();
    let end = if let Some(inner) = value.strip_prefix('"') {
        // Up to the closing quote; escaped quotes do not end the string.
        let mut escaped = false;
        let close = inner.char_indices().find(|(_, c)| {
            let closes = *c == '"' && !escaped;
            escaped = *c == '\\' && !escaped;
            closes
        })?;
        close.0 + 2
    } else {
        value.find('#').unwrap_or(value.len())
    };
    value.get(..end).map(str::trim)
}

fn line_key(line: &str) -> Option<&str> {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') || t.starts_with('[') {
        return None;
    }
    t.split_once('=').map(|(k, _)| k.trim())
}

/// Write `entry` into the `[[output]]` list of a config text, keeping
/// everything else (comments, order, other entries) as it is. The entry
/// that belongs to the same screen is updated in place; otherwise a new one
/// is added in front of `[keys]`, where the default file explains outputs.
pub fn set_output(text: &str, entry: &OutputConfig) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    // Existing entries: where each starts and ends and whom it is for.
    let mut blocks: Vec<(usize, usize, OutputConfig)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() != "[[output]]" {
            i += 1;
            continue;
        }
        let end = (i + 1..lines.len())
            .find(|j| is_header(&lines[*j]))
            .unwrap_or(lines.len());
        let body = lines[i + 1..end].join("\n");
        let known = toml::from_str::<toml::Table>(&body).ok().map(|table| {
            let text_of = |key: &str| table.get(key).and_then(|v| v.as_str()).map(str::to_owned);
            OutputConfig {
                edid: text_of("edid").filter(|e| !e.is_empty()),
                ..OutputConfig::new(&text_of("name").unwrap_or_default())
            }
        });
        if let Some(known) = known {
            blocks.push((i, end, known));
        }
        i = end;
    }
    let colours = &entry.colours;
    let wanted: [(&str, Option<String>); 13] = [
        ("name", Some(toml_string(&entry.name))),
        ("edid", entry.edid.as_deref().map(toml_string)),
        ("mode", entry.mode.map(|m| toml_string(&m.text()))),
        ("scale", entry.scale.map(scale_text)),
        ("x", entry.x.map(|x| x.to_string())),
        ("y", entry.y.map(|y| y.to_string())),
        ("enabled", Some(entry.enabled.to_string())),
        ("mirror", entry.mirror.as_deref().map(toml_string)),
        // Only what is out of the ordinary.
        (
            "rotation",
            (entry.rotation != 0).then(|| entry.rotation.to_string()),
        ),
        ("primary", entry.primary.then(|| "true".to_owned())),
        ("hdr", colours.hdr.then(|| "true".to_owned())),
        (
            "white",
            (colours.white != Wish::default().white).then(|| colours.white.to_string()),
        ),
        ("profile", colours.profile.as_deref().map(toml_string)),
    ];
    let found = best_output(
        blocks.iter().map(|(_, _, known)| known),
        &entry.name,
        entry.edid.as_deref().unwrap_or(""),
    )
    .and_then(|index| blocks.get(index))
    .map(|(start, end, _)| (*start, *end));
    match found {
        Some((start, mut end)) => {
            for (key, value) in wanted {
                let at = (start + 1..end).find(|j| line_key(&lines[*j]) == Some(key));
                match (at, value) {
                    // An unchanged line keeps its trailing comment.
                    (Some(at), Some(value)) if line_value(&lines[at]) == Some(&value) => {}
                    (Some(at), Some(value)) => {
                        let indent: String = lines[at]
                            .chars()
                            .take_while(|c| c.is_whitespace())
                            .collect();
                        lines[at] = format!("{indent}{key} = {value}");
                    }
                    (Some(at), None) => {
                        lines.remove(at);
                        end -= 1;
                    }
                    (None, Some(value)) => {
                        // After the last value, in front of blank lines and
                        // of comments that lead over to the next section.
                        let last = (start..end)
                            .rev()
                            .find(|j| *j == start || line_key(&lines[*j]).is_some())
                            .unwrap_or(start);
                        let indent: String = lines[last]
                            .chars()
                            .take_while(|c| c.is_whitespace())
                            .collect();
                        lines.insert(last + 1, format!("{indent}{key} = {value}"));
                        end += 1;
                    }
                    (None, None) => {}
                }
            }
        }
        None => {
            let mut block = vec!["[[output]]".to_owned()];
            block.extend(
                wanted
                    .into_iter()
                    .filter_map(|(key, value)| value.map(|v| format!("{key} = {v}"))),
            );
            match lines.iter().position(|l| l.trim() == "[keys]") {
                Some(at) => {
                    block.push(String::new());
                    lines.splice(at..at, block);
                }
                None => {
                    if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                        lines.push(String::new());
                    }
                    lines.extend(block);
                }
            }
        }
    }
    let mut result = lines.join("\n");
    result.push('\n');
    result
}

/// Modifier set of a key binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

impl Mods {
    pub fn from_state(state: &ModifiersState) -> Self {
        Self {
            ctrl: state.ctrl,
            alt: state.alt,
            shift: state.shift,
            logo: state.logo,
        }
    }
}

/// What a binding reacts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trigger {
    /// A key (unshifted keysym) with modifiers.
    Key(Keysym),
    /// The Super key pressed and released without any other key.
    LogoTap,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    pub mods: Mods,
    pub trigger: Trigger,
    pub action: Action,
}

/// How programs for X11 are shown on a scaled screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum X11Scaling {
    /// They are told the scale and draw themselves in full detail.
    #[default]
    Sharp,
    /// The finished picture is enlarged. For old programs that do not know
    /// about scaling and would be tiny.
    Enlarge,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct X11Config {
    pub scaling: X11Scaling,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub x11: X11Config,
    pub cursor: CursorConfig,
    pub layout: LayoutConfig,
    pub terminal: TerminalConfig,
    pub lock: LockConfig,
    pub outputs: Vec<OutputConfig>,
    pub bindings: Vec<Binding>,
    /// Settings of a version 1 file that moved to the shared settings files.
    pub legacy: Legacy,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            x11: X11Config::default(),
            cursor: CursorConfig::default(),
            layout: LayoutConfig::default(),
            terminal: TerminalConfig::default(),
            lock: LockConfig::default(),
            outputs: Vec::new(),
            bindings: default_bindings(),
            legacy: Legacy::default(),
        }
    }
}

impl Config {
    /// What the user chose for a connected screen, found by its EDID
    /// identity (`MAKE/MODEL/SERIAL`, empty when unknown) and its connector
    /// name.
    pub fn output(&self, name: &str, edid: &str) -> Option<&OutputConfig> {
        best_output(self.outputs.iter(), name, edid).and_then(|i| self.outputs.get(i))
    }

    /// Put `entry` in the place of the one for the same screen, or add it.
    pub fn set_output(&mut self, entry: OutputConfig) {
        let edid = entry.edid.clone().unwrap_or_default();
        match best_output(self.outputs.iter(), &entry.name, &edid) {
            Some(i) => self.outputs[i] = entry,
            None => self.outputs.push(entry),
        }
    }

    pub fn binding(&self, mods: Mods, trigger: Trigger) -> Option<&Action> {
        self.bindings
            .iter()
            .find(|b| b.mods == mods && b.trigger == trigger)
            .map(|b| &b.action)
    }
}

/// The built-in key bindings as `(combo, action)` text.
pub fn default_binding_text() -> Vec<(String, String)> {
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
        // Media keys: the shell changes the level and shows it on screen.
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

fn default_bindings() -> Vec<Binding> {
    let mut warnings = Vec::new();
    let mut out = Vec::new();
    for (combo, action) in default_binding_text() {
        if let Some(binding) = parse_binding(&combo, &action, &mut warnings) {
            out.push(binding);
        }
    }
    out
}

/// Parse a combo like `Super+Shift+Return` into modifiers and trigger.
pub fn parse_combo(text: &str) -> Result<(Mods, Trigger), String> {
    let parts: Vec<&str> = text.split('+').map(str::trim).collect();
    let mut mods = Mods::default();
    let Some((key, modifiers)) = parts.split_last() else {
        return Err("empty key combination".into());
    };
    for m in modifiers {
        match m.to_ascii_lowercase().as_str() {
            "super" | "mod" | "logo" | "win" => mods.logo = true,
            "ctrl" | "control" => mods.ctrl = true,
            "alt" => mods.alt = true,
            "shift" => mods.shift = true,
            other => return Err(format!("unknown modifier '{other}'")),
        }
    }
    if key.is_empty() {
        return Err("missing key".into());
    }
    if matches!(
        key.to_ascii_lowercase().as_str(),
        "super" | "mod" | "logo" | "win"
    ) {
        if modifiers.is_empty() {
            return Ok((Mods::default(), Trigger::LogoTap));
        }
        return Err("Super alone cannot be combined with other modifiers".into());
    }
    // Bindings match the unshifted keysym, so letters are stored in lower
    // case and "Super+Shift+q" works as expected.
    let name = match *key {
        "Enter" | "enter" => "Return".to_owned(),
        k if k.chars().count() == 1 => k.to_lowercase(),
        k => k.to_owned(),
    };
    let sym = xkb::keysym_from_name(&name, xkb::KEYSYM_NO_FLAGS);
    let sym = if sym.raw() == 0 {
        xkb::keysym_from_name(&name, xkb::KEYSYM_CASE_INSENSITIVE)
    } else {
        sym
    };
    if sym.raw() == 0 {
        return Err(format!("unknown key '{key}'"));
    }
    Ok((mods, Trigger::Key(sym)))
}

fn parse_binding(combo: &str, action: &str, warnings: &mut Vec<String>) -> Option<Binding> {
    let (mods, trigger) = match parse_combo(combo) {
        Ok(v) => v,
        Err(e) => {
            warnings.push(format!("[keys] '{combo}': {e}"));
            return None;
        }
    };
    match action.parse::<Action>() {
        Ok(action) => Some(Binding {
            mods,
            trigger,
            action,
        }),
        Err(e) => {
            warnings.push(format!("[keys] '{combo}': {e}"));
            None
        }
    }
}

/// Settings that lived in `compositor.toml` up to version 1 and now belong
/// to the shared settings files of `orbit-settings`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Legacy {
    /// `[input]`: keyboard and pointer, now `input.toml`.
    pub input: Option<InputSettings>,
    /// `[animations] enabled`, now `[appearance] animations` in `desktop.toml`.
    pub animations: Option<bool>,
    /// `[background]` with at least one non-empty value, now `background.toml`.
    pub background: Option<toml::Table>,
}

impl Legacy {
    pub fn is_empty(&self) -> bool {
        self.input.is_none() && self.animations.is_none() && self.background.is_none()
    }
}

/// `[input]` as written by version 1.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct InputV1 {
    keyboard_layout: String,
    keyboard_variant: String,
    keyboard_model: String,
    keyboard_options: String,
    repeat_delay: i64,
    repeat_rate: i64,
    tap_to_click: bool,
    natural_scroll: bool,
    pointer_speed: f64,
}

impl Default for InputV1 {
    fn default() -> Self {
        Self {
            keyboard_layout: "de".into(),
            keyboard_variant: String::new(),
            keyboard_model: String::new(),
            keyboard_options: String::new(),
            repeat_delay: 600,
            repeat_rate: 25,
            tap_to_click: true,
            natural_scroll: false,
            pointer_speed: 0.0,
        }
    }
}

fn split_list(text: &str) -> Vec<String> {
    text.split(',').map(|s| s.trim().to_owned()).collect()
}

/// Translate a version 1 `[input]` section into `input.toml` settings.
fn input_from_v1(value: toml::Value, warnings: &mut Vec<String>) -> Option<InputSettings> {
    let old: InputV1 = match value.try_into() {
        Ok(v) => v,
        Err(e) => {
            warnings.push(format!(
                "[input] is invalid, using input.toml: {}",
                e.to_string().trim()
            ));
            return None;
        }
    };
    if !old.keyboard_model.is_empty() {
        warnings.push(format!(
            "[input] keyboard_model = '{}' is no longer supported; XKB picks the model",
            old.keyboard_model
        ));
    }
    let variants = split_list(&old.keyboard_variant);
    let variants = if variants.iter().all(String::is_empty) {
        Vec::new()
    } else {
        variants
    };
    let mut keyboard = toml::Table::new();
    keyboard.insert(
        "layouts".into(),
        toml::Value::try_from(split_list(&old.keyboard_layout)).ok()?,
    );
    keyboard.insert("variants".into(), toml::Value::try_from(variants).ok()?);
    keyboard.insert("options".into(), old.keyboard_options.into());
    keyboard.insert("repeat_delay".into(), old.repeat_delay.max(0).into());
    keyboard.insert("repeat_rate".into(), old.repeat_rate.max(0).into());
    let mut pointer = toml::Table::new();
    pointer.insert("speed".into(), old.pointer_speed.into());
    pointer.insert("natural_scroll".into(), old.natural_scroll.into());
    pointer.insert("tap_to_click".into(), old.tap_to_click.into());
    let mut doc = toml::Table::new();
    doc.insert("keyboard".into(), keyboard.into());
    doc.insert("pointer".into(), pointer.into());
    let mut notes = Vec::new();
    let settings = InputSettings::from_table(&mut doc, &mut notes);
    warnings.extend(notes.into_iter().map(|n| format!("[input]: {n}")));
    Some(settings)
}

/// Version of a parsed document: missing means the draft format 0.
fn version_of(doc: &toml::Table, warnings: &mut Vec<String>) -> i64 {
    match doc.get("version") {
        None => 0,
        Some(toml::Value::Integer(v)) => *v,
        Some(other) => {
            warnings.push(format!(
                "'version' must be a number, got {}; treating file as version {CURRENT_VERSION}",
                other.type_str()
            ));
            CURRENT_VERSION
        }
    }
}

/// Bring an older document to [`CURRENT_VERSION`].
///
/// Version 0 is the draft format without a `version` field: keyboard
/// settings lived in `[keyboard]` (`layout`, `variant`, `options`) and the
/// gap was a top level `gaps` key. Version 1 still held `[input]`,
/// `[animations]` and `[background]`; they are taken out into [`Legacy`].
/// Up to version 2 an `[[output]]` entry without `scale` meant scale 1;
/// since version 3 a missing scale is chosen after the pixel density, so
/// older entries get their `scale = 1.0` spelled out.
pub fn migrate(mut doc: toml::Table, warnings: &mut Vec<String>) -> (toml::Table, Legacy) {
    let version = version_of(&doc, warnings);
    if version > CURRENT_VERSION {
        warnings.push(format!(
            "file has version {version}, this compositor knows {CURRENT_VERSION}; newer settings are ignored"
        ));
    }
    if version < 1 {
        warnings.push("file has no 'version'; migrated from version 0".into());
        if let Some(toml::Value::Table(keyboard)) = doc.remove("keyboard") {
            let input = doc
                .entry("input")
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let toml::Value::Table(input) = input {
                for (old, new) in [
                    ("layout", "keyboard_layout"),
                    ("variant", "keyboard_variant"),
                    ("model", "keyboard_model"),
                    ("options", "keyboard_options"),
                    ("repeat_delay", "repeat_delay"),
                    ("repeat_rate", "repeat_rate"),
                ] {
                    if let Some(v) = keyboard.get(old) {
                        input.entry(new).or_insert_with(|| v.clone());
                    }
                }
            }
        }
        if let Some(gaps) = doc.remove("gaps") {
            let layout = doc
                .entry("layout")
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let toml::Value::Table(layout) = layout {
                layout.entry("gaps").or_insert(gaps);
            }
        }
    }
    let mut legacy = Legacy::default();
    if version < 2 {
        if let Some(input) = doc.remove("input") {
            legacy.input = input_from_v1(input, warnings);
        }
        if let Some(animations) = doc.remove("animations") {
            match animations.get("enabled").and_then(toml::Value::as_bool) {
                Some(enabled) => legacy.animations = Some(enabled),
                None => warnings.push("[animations] enabled must be true or false, ignored".into()),
            }
        }
        if let Some(toml::Value::Table(old)) = doc.remove("background") {
            if old.values().any(|v| v.as_str() != Some("")) {
                legacy.background = Some(old);
            }
        }
    } else {
        for (name, file) in [
            ("input", "input.toml"),
            ("animations", "desktop.toml ([appearance] animations)"),
            ("background", "background.toml"),
        ] {
            if doc.remove(name).is_some() {
                warnings.push(format!("[{name}] moved to {file}, ignored here"));
            }
        }
    }
    if version < 3 {
        if let Some(toml::Value::Array(outputs)) = doc.get_mut("output") {
            for output in outputs {
                if let toml::Value::Table(output) = output {
                    output.entry("scale").or_insert(toml::Value::Float(1.0));
                }
            }
        }
    }
    doc.insert(
        "version".into(),
        toml::Value::Integer(CURRENT_VERSION.max(version)),
    );
    (doc, legacy)
}

fn section<T>(doc: &mut toml::Table, name: &str, warnings: &mut Vec<String>) -> T
where
    T: Default + for<'de> Deserialize<'de>,
{
    match doc.remove(name) {
        None => T::default(),
        Some(value) => match value.try_into::<T>() {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!(
                    "[{name}] is invalid, using defaults: {}",
                    e.to_string().trim()
                ));
                T::default()
            }
        },
    }
}

/// Parse the text of `compositor.toml`. Always returns a usable config.
pub fn parse(text: &str) -> (Config, Vec<String>) {
    let mut warnings = Vec::new();
    let doc = match toml::from_str::<toml::Table>(text) {
        Ok(doc) => doc,
        Err(e) => {
            warnings.push(format!(
                "cannot parse file, using defaults: {}",
                e.to_string().trim()
            ));
            return (Config::default(), warnings);
        }
    };
    let (mut doc, legacy) = migrate(doc, &mut warnings);
    doc.remove("version");

    let mut config = Config {
        x11: section(&mut doc, "x11", &mut warnings),
        cursor: section(&mut doc, "cursor", &mut warnings),
        layout: section(&mut doc, "layout", &mut warnings),
        terminal: section(&mut doc, "terminal", &mut warnings),
        lock: section(&mut doc, "lock", &mut warnings),
        outputs: Vec::new(),
        bindings: default_bindings(),
        legacy,
    };

    if !(0..=64).contains(&config.layout.gaps) {
        warnings.push(format!(
            "[layout] gaps = {} is out of range 0..=64, using {}",
            config.layout.gaps,
            LayoutConfig::default().gaps
        ));
        config.layout.gaps = LayoutConfig::default().gaps;
    }
    if !(8..=256).contains(&config.cursor.size) {
        warnings.push(format!(
            "[cursor] size = {} is out of range 8..=256, using 24",
            config.cursor.size
        ));
        config.cursor.size = 24;
    }
    if config.lock.command.is_empty() {
        warnings.push("[lock] command is empty, using orbit-lock".into());
        config.lock.command = LockConfig::default().command;
    }
    if config.terminal.command.is_empty() {
        warnings.push("[terminal] command is empty, using komet".into());
        config.terminal.command = TerminalConfig::default().command;
    }
    if !(OPACITY_RANGE.0..=OPACITY_RANGE.1).contains(&config.terminal.opacity) {
        warnings.push(format!(
            "[terminal] opacity = {} is out of range 0.4..=1.0, using 0.9",
            config.terminal.opacity
        ));
        config.terminal.opacity = TerminalConfig::default().opacity;
    }

    if let Some(outputs) = doc.remove("output") {
        match outputs {
            toml::Value::Array(items) => {
                for item in items {
                    match item.try_into::<OutputEntry>() {
                        Ok(entry) => match entry.check() {
                            Ok(o) => config.outputs.push(o),
                            Err(e) => warnings.push(e),
                        },
                        Err(e) => warnings.push(format!(
                            "[[output]] entry ignored: {}",
                            e.to_string().trim()
                        )),
                    }
                }
            }
            _ => warnings.push("'output' must be an array of tables ([[output]])".into()),
        }
    }

    if let Some(keys) = doc.remove("keys") {
        match keys {
            toml::Value::Table(keys) => {
                for (combo, value) in keys {
                    let Some(text) = value.as_str() else {
                        warnings.push(format!("[keys] '{combo}': value must be a string"));
                        continue;
                    };
                    let Ok((mods, trigger)) = parse_combo(&combo).map_err(|e| {
                        warnings.push(format!("[keys] '{combo}': {e}"));
                    }) else {
                        continue;
                    };
                    config
                        .bindings
                        .retain(|b| !(b.mods == mods && b.trigger == trigger));
                    if text.trim() == "none" {
                        continue;
                    }
                    if let Some(binding) = parse_binding(&combo, text, &mut warnings) {
                        config.bindings.push(binding);
                    }
                }
            }
            _ => warnings.push("[keys] must be a table".into()),
        }
    }

    for unknown in doc.keys() {
        warnings.push(format!("unknown setting '{unknown}' ignored"));
    }
    (config, warnings)
}

/// `$XDG_CONFIG_HOME/pinkstaros` or `~/.config/pinkstaros`.
pub fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(base.join("pinkstaros"))
}

/// Read and parse a config file. A missing file yields the defaults and, if
/// `create` is set, the commented default file is written for the user.
pub fn load(path: &Path, create: bool) -> (Config, Vec<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut warnings = Vec::new();
            if create {
                let written = path
                    .parent()
                    .map(std::fs::create_dir_all)
                    .unwrap_or(Ok(()))
                    .and_then(|()| std::fs::write(path, DEFAULT_FILE));
                if let Err(e) = written {
                    warnings.push(format!("cannot write default {}: {e}", path.display()));
                }
            }
            (Config::default(), warnings)
        }
        Err(e) => (
            Config::default(),
            vec![format!(
                "cannot read {}: {e}, using defaults",
                path.display()
            )],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> Trigger {
        Trigger::Key(xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS))
    }

    const SUPER: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
        logo: true,
    };

    #[test]
    fn default_file_matches_defaults() {
        let (config, warnings) = parse(DEFAULT_FILE);
        assert!(warnings.is_empty(), "{warnings:?}");
        let defaults = Config::default();
        assert_eq!(config.cursor, defaults.cursor);
        assert_eq!(config.layout, defaults.layout);
        assert!(config.legacy.is_empty());
        assert_eq!(config.terminal, defaults.terminal);
        assert_eq!(config.outputs, defaults.outputs);
        assert_eq!(config.bindings.len(), defaults.bindings.len());
        for binding in &defaults.bindings {
            assert!(config.bindings.contains(binding), "{binding:?} missing");
        }
    }

    #[test]
    fn empty_file_is_version_zero_with_defaults() {
        let (config, warnings) = parse("");
        assert_eq!(config, Config::default());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn broken_file_falls_back_to_defaults() {
        let (config, warnings) = parse("version = 2\n[layout\ngaps = 3");
        assert_eq!(config, Config::default());
        assert!(warnings[0].contains("cannot parse"));
    }

    #[test]
    fn invalid_section_keeps_others() {
        let text = r#"
            version = 1
            [input]
            keyboard_layout = 3
            [layout]
            gaps = 8
            [cursor]
            colour = "pink"
        "#;
        let (config, warnings) = parse(text);
        assert_eq!(config.legacy.input, None);
        assert_eq!(config.layout.gaps, 8);
        assert_eq!(config.cursor, CursorConfig::default());
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    fn range_checks() {
        let (config, warnings) = parse(
            "version = 1\n[layout]\ngaps = 500\n[cursor]\nsize = 2\n[terminal]\ncommand = []\n",
        );
        assert_eq!(config.layout.gaps, LayoutConfig::default().gaps);
        assert_eq!(config.cursor.size, 24);
        assert_eq!(config.terminal.command, vec!["komet".to_owned()]);
        assert_eq!(warnings.len(), 3);
    }

    #[test]
    fn terminal_falls_back_when_not_installed() {
        let terminal = TerminalConfig::default();
        assert!(terminal.app_ids.iter().any(|id| id == "komet"));
        assert_eq!(
            terminal.resolved_command(|_| true),
            vec!["komet".to_owned()]
        );
        assert_eq!(
            terminal.resolved_command(|_| false),
            vec!["foot".to_owned()]
        );
        let custom = TerminalConfig {
            command: vec!["xterm".into(), "-fa".into(), "Mono".into()],
            ..TerminalConfig::default()
        };
        assert_eq!(custom.resolved_command(|p| p == "xterm"), custom.command);
        assert_eq!(
            custom.resolved_command(|p| p == "komet"),
            vec!["foot".to_owned()]
        );
    }

    #[test]
    fn programs_are_found_in_the_search_path() {
        let path = std::ffi::OsString::from("/nonexistent-dir:/bin:/usr/bin");
        assert!(program_installed("sh", Some(&path)));
        assert!(!program_installed(
            "no-such-program-komet-test",
            Some(&path)
        ));
        assert!(!program_installed("sh", None));
        assert!(program_installed("/bin/sh", None));
        assert!(!program_installed("/bin", None));
    }

    #[test]
    fn migrates_version_zero() {
        let text = r#"
            gaps = 12
            [keyboard]
            layout = "us"
            options = "caps:escape"
        "#;
        let (config, warnings) = parse(text);
        let input = config.legacy.input.unwrap_or_default();
        assert_eq!(input.keyboard.layouts, vec!["us".to_owned()]);
        assert_eq!(input.keyboard.options, "caps:escape");
        assert_eq!(config.layout.gaps, 12);
        assert!(warnings.iter().any(|w| w.contains("version 0")));
        assert!(
            !warnings.iter().any(|w| w.contains("unknown")),
            "{warnings:?}"
        );
    }

    #[test]
    fn migration_keeps_new_values() {
        let mut warnings = Vec::new();
        let doc: toml::Table =
            toml::from_str("[keyboard]\nlayout = 'us'\n[input]\nkeyboard_layout = 'fr'\n")
                .unwrap_or_default();
        let (doc, legacy) = migrate(doc, &mut warnings);
        let layouts = legacy.input.map(|i| i.keyboard.layouts);
        assert_eq!(layouts, Some(vec!["fr".to_owned()]));
        let version = doc.get("version").and_then(|v| v.as_integer());
        assert_eq!(version, Some(CURRENT_VERSION));
    }

    #[test]
    fn future_version_warns_but_loads() {
        let (config, warnings) = parse("version = 7\n[layout]\ngaps = 0\n");
        assert_eq!(config.layout.gaps, 0);
        assert!(warnings[0].contains("version 7"));
    }

    #[test]
    fn combos() {
        assert_eq!(parse_combo("Super+Return"), Ok((SUPER, key("Return"))));
        assert_eq!(parse_combo("Mod+Enter"), Ok((SUPER, key("Return"))));
        assert_eq!(
            parse_combo("Super+Shift+Q").map(|(m, t)| (m.shift, t)),
            Ok((true, key("q")))
        );
        assert_eq!(parse_combo("print").map(|(_, t)| t), Ok(key("Print")));
        assert_eq!(
            parse_combo("Super"),
            Ok((Mods::default(), Trigger::LogoTap))
        );
        assert!(parse_combo("Super+Hyper+x").is_err());
        assert!(parse_combo("Super+").is_err());
        assert!(parse_combo("Super+NoSuchKey").is_err());
        assert!(parse_combo("Ctrl+Super").is_err());
    }

    #[test]
    fn default_bindings_cover_required_shortcuts() {
        let (mods, trigger) = parse_combo("Ctrl+Shift+Escape").unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(
            Config::default().binding(mods, trigger),
            Some(&Action::Spawn(vec!["orbit-sysmon".into()]))
        );
        let config = Config::default();
        assert_eq!(
            config.binding(SUPER, key("Return")),
            Some(&Action::Terminal)
        );
        assert_eq!(config.binding(SUPER, key("q")), Some(&Action::Close));
        assert_eq!(config.binding(SUPER, key("5")), Some(&Action::Desktop(5)));
        let shift = Mods {
            shift: true,
            ..SUPER
        };
        assert_eq!(
            config.binding(shift, key("9")),
            Some(&Action::MoveToDesktop(9))
        );
        assert_eq!(
            config.binding(shift, key("space")),
            Some(&Action::ToggleFloating)
        );
        assert_eq!(
            config.binding(SUPER, key("Left")),
            Some(&Action::Focus(orbit_ipc::Direction::Left))
        );
        assert_eq!(
            config.binding(Mods::default(), key("Print")),
            Some(&Action::Screenshot)
        );
        assert_eq!(config.bindings.len(), default_binding_text().len());
    }

    #[test]
    fn new_defaults_reach_existing_configs() {
        // An older file without the newer bindings still gets them.
        let (config, _) = parse("version = 1\n[keys]\n\"Super+Return\" = \"terminal\"\n");
        assert_eq!(
            config.binding(SUPER, key("Prior")),
            Some(&Action::Opacity(true))
        );
        assert_eq!(config.binding(SUPER, key("t")), Some(&Action::ToggleTiling));
    }

    #[test]
    fn user_keys_override_add_and_remove() {
        let text = r#"
            version = 1
            [keys]
            "Super+Return" = "spawn alacritty"
            "Super+e" = "emit launcher"
            "Super+q" = "none"
            "Super+x" = "explode"
            "Hyper+y" = "close"
        "#;
        let (config, warnings) = parse(text);
        assert_eq!(
            config.binding(SUPER, key("Return")),
            Some(&Action::Spawn(vec!["alacritty".into()]))
        );
        assert_eq!(
            config.binding(SUPER, key("e")),
            Some(&Action::Emit("launcher".into()))
        );
        assert_eq!(config.binding(SUPER, key("q")), None);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    fn opacity_is_written_into_terminal_section() {
        let text = "version = 1\n# Kommentar\n[terminal]\ncommand = [\"foot\"]\nopacity = 0.90\n\n[keys]\n";
        let changed = set_terminal_opacity(text, 0.85);
        assert!(changed.contains("opacity = 0.85"));
        assert!(changed.contains("# Kommentar"));
        assert_eq!(parse(&changed).0.terminal.opacity, 0.85);
        let added = set_terminal_opacity(
            "version = 1\n[terminal]\ncommand = [\"foot\"]\n[keys]\n",
            0.5,
        );
        assert_eq!(parse(&added).0.terminal.opacity, 0.5);
        let appended = set_terminal_opacity("version = 1\n", 0.7);
        assert_eq!(parse(&appended).0.terminal.opacity, 0.7);
        let (_, warnings) = parse("version = 1\n[terminal]\nopacity = 0.1\n");
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn outputs() {
        let text = r#"
            version = 1
            [[output]]
            name = "A-1"
            scale = 1.5
            [[output]]
            name = "B-1"
            scale = 9.0
            [[output]]
            scale = 1.0
        "#;
        let (config, warnings) = parse(text);
        assert_eq!(config.outputs.len(), 1);
        assert_eq!(config.output("A-1", "").and_then(|o| o.scale), Some(1.5));
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn output_entries_with_mode_state_and_mirror() {
        let text = r#"
            version = 3
            [[output]]
            name = "DP-1"
            edid = "DEL/DELL U2720Q/ABC"
            mode = "3840x2160@60"
            scale = 1.5
            x = 1920
            y = 0
            [[output]]
            name = "HDMI-A-1"
            enabled = false
            [[output]]
            name = "HDMI-A-2"
            mirror = "DP-1"
            [[output]]
            name = "bad-mode"
            mode = "big"
            [[output]]
            name = "self"
            mirror = "self"
            [[output]]
            name = "unknown-key"
            rotate = 90
        "#;
        let (config, warnings) = parse(text);
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert_eq!(config.outputs.len(), 3);
        let dp = &config.outputs[0];
        assert_eq!(
            dp.mode,
            Some(ModeSpec {
                width: 3840,
                height: 2160,
                refresh_mhz: Some(60_000)
            })
        );
        assert_eq!(
            (dp.scale, dp.x, dp.y, dp.enabled),
            (Some(1.5), Some(1920), Some(0), true)
        );
        assert!(!config.outputs[1].enabled);
        // No scale since version 3: left to the pixel density.
        assert_eq!(config.outputs[1].scale, None);
        assert_eq!(config.outputs[2].mirror.as_deref(), Some("DP-1"));
    }

    #[test]
    fn older_output_entries_keep_scale_one() {
        for version in ["", "version = 1", "version = 2"] {
            let text = format!("{version}\n[[output]]\nname = \"A-1\"\nx = 10\n");
            let (config, _) = parse(&text);
            assert_eq!(config.outputs[0].scale, Some(1.0), "{version}");
            assert_eq!(config.outputs[0].x, Some(10));
            assert!(config.outputs[0].enabled);
        }
        let (config, _) = parse("version = 2\n[[output]]\nname = \"A-1\"\nscale = 1.25\n");
        assert_eq!(config.outputs[0].scale, Some(1.25));
    }

    #[test]
    fn entries_follow_the_screen_and_the_connector() {
        let entry = |name: &str, edid: Option<&str>, x: i32| OutputConfig {
            edid: edid.map(str::to_owned),
            x: Some(x),
            ..OutputConfig::new(name)
        };
        let config = Config {
            outputs: vec![
                entry("DP-1", Some("DEL/U27/1"), 1),
                entry("DP-2", Some("DEL/U27/2"), 2),
                entry("HDMI-A-1", None, 3),
                entry("DP-2", Some("AOC/Q27/9"), 4),
            ],
            ..Config::default()
        };
        let x = |name: &str, edid: &str| config.output(name, edid).and_then(|o| o.x);
        // The same screen on its connector, then on another connector.
        assert_eq!(x("DP-2", "DEL/U27/2"), Some(2));
        assert_eq!(x("DP-3", "DEL/U27/1"), Some(1));
        assert_eq!(x("DP-2", "AOC/Q27/9"), Some(4));
        // Another screen on a connector whose entry names a screen: unknown.
        assert_eq!(x("DP-1", "SAM/S24/7"), None);
        // Entries without EDID go by the connector, and a screen without
        // EDID takes the entry of its connector.
        assert_eq!(x("HDMI-A-1", "SAM/S24/7"), Some(3));
        assert_eq!(x("DP-1", ""), Some(1));
        assert_eq!(x("VGA-1", ""), None);
    }

    #[test]
    fn mode_wishes_pick_the_nearest_rate() {
        let modes = [
            (1920, 1080, 60_000),
            (1920, 1080, 59_940),
            (1920, 1080, 143_981),
            (1280, 720, 60_000),
        ];
        let pick = |text: &str| ModeSpec::parse(text).and_then(|m| m.pick(&modes));
        assert_eq!(pick("1920x1080@60"), Some((1920, 1080, 60_000)));
        assert_eq!(pick("1920x1080@59.94"), Some((1920, 1080, 59_940)));
        assert_eq!(pick("1920x1080@144"), Some((1920, 1080, 143_981)));
        assert_eq!(pick("1920x1080"), Some((1920, 1080, 143_981)));
        assert_eq!(pick("1920x1080@75"), None);
        assert_eq!(pick("1024x768@60"), None);
    }

    #[test]
    fn scales_stay_on_the_protocol_grid() {
        assert_eq!(snap_scale(1.25), 1.25);
        assert_eq!(snap_scale(1.5), 1.5);
        // wl_fixed cannot say 1.3 exactly; the grid value is what counts.
        assert!((snap_scale(1.30078125) - 1.3).abs() < 1e-9);
        assert_eq!(scale_text(1.0), "1.0");
        assert_eq!(scale_text(1.25), "1.25");
        assert_eq!(scale_text(snap_scale(4.0 / 3.0)), "1.3333");
        assert_eq!(snap_scale(1.3333), snap_scale(4.0 / 3.0));
    }

    fn full_entry() -> OutputConfig {
        OutputConfig {
            name: "DP-1".into(),
            edid: Some("DEL/DELL U2720Q/ABC".into()),
            scale: Some(1.5),
            x: Some(1920),
            y: Some(-200),
            mode: ModeSpec::parse("3840x2160@59.997"),
            enabled: true,
            mirror: None,
            rotation: 0,
            primary: false,
            colours: Wish {
                hdr: true,
                white: 250,
                profile: Some("/home/u/my screen.icc".into()),
            },
        }
    }

    #[test]
    fn output_is_added_to_the_default_file_with_everything_else_kept() {
        let entry = full_entry();
        let text = set_output(DEFAULT_FILE, &entry);
        let (config, warnings) = parse(&text);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.outputs, vec![entry]);
        // Every line of the original is still there, in order.
        let mut rest = text.lines();
        for line in DEFAULT_FILE.lines() {
            assert!(rest.any(|l| l == line), "lost: {line}");
        }
        // The entry sits where the file explains outputs, before the keys.
        let at = |needle: &str| text.find(needle).unwrap_or(usize::MAX);
        assert!(at("# [[output]]") < at("\n[[output]]"));
        assert!(at("\n[[output]]") < at("\n[keys]"));
        let (defaults, _) = parse(DEFAULT_FILE);
        assert_eq!(config.bindings, defaults.bindings);
    }

    #[test]
    fn output_is_updated_in_place_with_comments_kept() {
        let text = "version = 3\n\n# Mein Monitor\n[[output]]\n  name = \"DP-1\"  # links\n  \
                    # Skalierung\n  scale = 1.0\n  mirror = \"eDP-1\"\n\n# Der andere\n\
                    [[output]]\nname = \"eDP-1\"\nscale = 2.0\n\n[keys]\n\"Super+q\" = \"close\"\n";
        let mut entry = full_entry();
        entry.edid = None;
        entry.enabled = false;
        let changed = set_output(text, &entry);
        let (config, warnings) = parse(&changed);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.outputs.len(), 2);
        assert_eq!(config.outputs[0], entry);
        assert_eq!(config.outputs[1].scale, Some(2.0));
        for kept in [
            "# Mein Monitor",
            "# links",
            "  # Skalierung",
            "# Der andere",
            "\"Super+q\" = \"close\"",
        ] {
            assert!(changed.contains(kept), "lost {kept}: {changed}");
        }
        assert!(!changed.contains("mirror"));
        assert!(
            changed.contains("  mode = \"3840x2160@59.997\""),
            "{changed}"
        );
        // Writing the same entry again changes nothing.
        assert_eq!(set_output(&changed, &entry), changed);
    }

    #[test]
    fn output_entries_of_other_screens_are_left_alone() {
        let text = "version = 3\n[[output]]\nname = \"DP-1\"\nedid = \"AOC/Q27/9\"\nscale = 1.0\n";
        let entry = full_entry();
        let changed = set_output(text, &entry);
        let (config, warnings) = parse(&changed);
        assert!(warnings.is_empty(), "{warnings:?}");
        // Same connector, different screen: a second entry.
        assert_eq!(config.outputs.len(), 2);
        assert_eq!(config.outputs[0].edid.as_deref(), Some("AOC/Q27/9"));
        assert_eq!(config.outputs[1], entry);
        let appended = set_output("version = 3\n", &OutputConfig::new("X-1"));
        assert_eq!(parse(&appended).0.outputs, vec![OutputConfig::new("X-1")]);
    }

    #[test]
    fn config_set_output_replaces_or_adds() {
        let mut config = Config::default();
        config.set_output(full_entry());
        let mut moved = full_entry();
        moved.x = Some(0);
        config.set_output(moved.clone());
        assert_eq!(config.outputs, vec![moved]);
        config.set_output(OutputConfig::new("eDP-1"));
        assert_eq!(config.outputs.len(), 2);
    }

    #[test]
    fn moved_sections() {
        let (config, warnings) =
            parse("version = 1\n[background]\nimage = \"\"\ndirectory = \"\"\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(config.legacy.is_empty());
        let (config, _) = parse("version = 1\n[background]\nimage = \"/a.jpg\"\n");
        assert!(config.legacy.background.is_some());
        // In the current version they are no longer read.
        let (config, warnings) = parse(
            "version = 2\n[input]\nkeyboard_layout = \"us\"\n[animations]\nenabled = false\n",
        );
        assert!(config.legacy.is_empty());
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    fn unknown_top_level_keys_warn() {
        let (_, warnings) = parse("version = 1\nwallpaper = 'x'\n");
        assert_eq!(
            warnings,
            vec!["unknown setting 'wallpaper' ignored".to_owned()]
        );
    }

    #[test]
    fn load_writes_default_file() {
        let dir = std::env::temp_dir().join(format!("orbit-config-test-{}", std::process::id()));
        let path = dir.join("compositor.toml");
        let (config, warnings) = load(&path, true);
        assert_eq!(config, Config::default());
        assert!(warnings.is_empty());
        assert_eq!(
            std::fs::read_to_string(&path).ok().as_deref(),
            Some(DEFAULT_FILE)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
