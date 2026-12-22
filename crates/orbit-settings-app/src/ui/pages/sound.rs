// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Output and input device, their volume, and the volume per application.

use orbit_i18n::tr;
use orbit_kit::widgets::{
    Button, CheckBox, ComboBox, Label, LabelStyle, ProgressBar, Slider, Switch,
};
use orbit_kit::{Action, ActionKind, App, WidgetId};
use orbit_settings::DesktopSettings;
use orbit_system::audio::{
    self, AudioCard, AudioDevice, AudioProfile, AudioState, Direction, PortAvailability,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::{ellipsize, min_width, set_choice, set_disabled, set_text, Ctx, Page};
use crate::backend::tone::Speaker;
use crate::backend::{Done, Job};
use crate::model::format;
use crate::ui::form::Builder;

const VOLUME_STEP: f64 = 0.01;
/// Volumes this close count as equal: the sound server rounds what it gets,
/// and a slider under the pointer must not jump back by a hair.
const VOLUME_TOLERANCE: f64 = 0.005;
const SLIDER_WIDTH: f32 = 240.0;
/// Room for "100 %", so the mute box does not move while dragging.
const PERCENT_WIDTH: f32 = 40.0;
const DEVICE_WIDTH: f32 = 280.0;
/// Characters of an application name that fit the label column.
const NAME_CHARS: usize = 24;

/// The widgets of one volume line.
#[derive(Debug, Clone, Copy)]
struct Volume {
    slider: WidgetId,
    percent: WidgetId,
    mute: WidgetId,
}

impl Volume {
    fn build(b: &mut Builder<'_>, parent: WidgetId, volume: f64, muted: bool) -> Volume {
        let line = b.line(parent);
        let slider = b.add(
            line,
            Slider::new(0.0, 1.0, volume.clamp(0.0, 1.0)).step(VOLUME_STEP),
        );
        min_width(b.app, slider, SLIDER_WIDTH);
        let percent = b.add(
            line,
            Label::new(&format::percent(volume)).style(LabelStyle::Dim),
        );
        min_width(b.app, percent, PERCENT_WIDTH);
        let mute = b.add(line, CheckBox::new(tr("Stumm")).checked(muted));
        Volume {
            slider,
            percent,
            mute,
        }
    }

    fn show(&self, app: &mut App, volume: f64, muted: bool) {
        let v = volume.clamp(0.0, 1.0);
        app.with_widget::<Slider, _>(self.slider, |w, cx| {
            if (w.value() - v).abs() > VOLUME_TOLERANCE {
                w.set_value(cx, v);
            }
        });
        set_text(app, self.percent, &format::percent(volume));
        app.with_widget::<CheckBox, _>(self.mute, |w, cx| {
            if w.is_checked() != muted {
                w.set_checked(cx, muted);
            }
        });
    }
}

/// What decides the widgets of the page; volumes and mute states are
/// updated in place, anything else builds the page again.
#[derive(Debug, Default, PartialEq)]
struct Shape {
    available: bool,
    sinks: Vec<(String, String)>,
    sources: Vec<(String, String)>,
    default_sink: Option<String>,
    default_source: Option<String>,
    streams: Vec<(u32, String, bool)>,
    /// Ports and profiles with the chosen ones.
    ways: Vec<(String, Option<String>)>,
}

fn shape(a: &AudioState) -> Shape {
    let devices = |list: &[AudioDevice]| {
        list.iter()
            .map(|d| (d.name.clone(), d.description.clone()))
            .collect()
    };
    Shape {
        available: a.available.is_available(),
        sinks: devices(&a.sinks),
        sources: devices(&a.sources),
        default_sink: a.output().map(|d| d.name.clone()),
        default_source: a.input().map(|d| d.name.clone()),
        streams: a
            .playback
            .iter()
            .map(|s| (s.index, s.app_name.clone(), s.volume_writable))
            .collect(),
        ways: a
            .output()
            .into_iter()
            .chain(a.input())
            .flat_map(|d| {
                let ports = d
                    .ports
                    .iter()
                    .map(|p| (p.name.clone(), d.active_port.clone()));
                let card = a.cards.iter().find(|c| Some(c.index) == d.card);
                let profiles = card.into_iter().flat_map(|c| {
                    let name = |p: &AudioProfile| format!("{} {}", p.name, p.available);
                    c.profiles
                        .iter()
                        .map(move |p| (name(p), c.active_profile.clone()))
                });
                ports.chain(profiles).collect::<Vec<_>>()
            })
            .collect(),
    }
}

/// One device side: the choice of device and the volume of the chosen one.
#[derive(Debug, Default, Clone, Copy)]
struct Side {
    combo: Option<WidgetId>,
    volume: Option<Volume>,
    /// Server index of the device the volume line belongs to.
    device: Option<u32>,
    balance: Option<WidgetId>,
    port: Option<WidgetId>,
    profile: Option<WidgetId>,
}

type CueField = fn(&mut orbit_settings::Sounds) -> &mut u32;

#[derive(Default)]
pub struct Sound {
    tabs: Option<WidgetId>,
    tab: usize,
    cues: Vec<(WidgetId, WidgetId, CueField)>,
    percent: Option<WidgetId>,
    shape: Shape,
    output: Side,
    input: Side,
    /// Playback streams by server index.
    streams: Vec<(u32, Volume)>,
    /// Buttons for a tone from the left and the right.
    tones: Vec<(WidgetId, Speaker)>,
    listen: Option<WidgetId>,
    /// Sounds of the desktop itself.
    notify: Option<WidgetId>,
    bell: Option<WidgetId>,
    loudness: Option<WidgetId>,
    level: Option<WidgetId>,
    /// Set while the microphone is listened to.
    listening: Option<Arc<AtomicBool>>,
}

/// The profiles worth a choice: available ones and the one in use.
fn profiles(card: &AudioCard) -> Vec<&AudioProfile> {
    card.profiles
        .iter()
        .filter(|p| p.available || Some(&p.name) == card.active_profile.as_ref())
        .collect()
}

impl Sound {
    fn stop_listening(&mut self) {
        if let Some(on) = self.listening.take() {
            on.store(false, Ordering::Relaxed);
        }
    }
}

/// Device choice and volume rows of one direction.
fn build_side(
    b: &mut Builder<'_>,
    section: WidgetId,
    keys: (&'static str, &'static str),
    devices: &[AudioDevice],
    cards: &[AudioCard],
    empty: &str,
) -> Side {
    let output = keys.0 == "sound.output";
    let row = b.row(section, keys.0);
    if devices.is_empty() {
        b.hint(row, empty);
        return Side::default();
    }
    let names: Vec<&str> = devices.iter().map(|d| d.description.as_str()).collect();
    let current = devices.iter().position(|d| d.is_default);
    let combo = b.add(
        row,
        ComboBox::new(&names)
            .selected(current.unwrap_or(0))
            .width(DEVICE_WIDTH),
    );
    let mut side = Side {
        combo: Some(combo),
        ..Side::default()
    };
    if let Some(d) = current.and_then(|i| devices.get(i)) {
        let row = b.row(section, keys.1);
        side.volume = Some(Volume::build(b, row, d.volume, d.muted));
        side.device = Some(d.index);
        if d.ports.len() > 1 {
            let key = if output {
                "sound.output_port"
            } else {
                "sound.input_port"
            };
            let row = b.row(section, key);
            let names: Vec<String> = d
                .ports
                .iter()
                .map(|p| match p.available {
                    PortAvailability::No => {
                        tr!("{name} (nicht angeschlossen)", name = p.description)
                    }
                    _ => p.description.clone(),
                })
                .collect();
            let at = d
                .ports
                .iter()
                .position(|p| Some(&p.name) == d.active_port.as_ref());
            let combo = ComboBox::new(&names).selected(at.unwrap_or(0));
            side.port = Some(b.add(row, combo.width(DEVICE_WIDTH)));
        }
        let card = cards.iter().find(|c| Some(c.index) == d.card);
        if let Some(card) = card.filter(|c| output && profiles(c).len() > 1) {
            let row = b.row(section, "sound.profile");
            let list = profiles(card);
            let names: Vec<&str> = list.iter().map(|p| p.description.as_str()).collect();
            let at = list
                .iter()
                .position(|p| Some(&p.name) == card.active_profile.as_ref());
            let combo = ComboBox::new(&names).selected(at.unwrap_or(0));
            side.profile = Some(b.add(row, combo.width(DEVICE_WIDTH)));
        }
        if let Some(balance) = audio::balance(&d.channel_volumes).filter(|_| output) {
            let row = b.row(section, "sound.balance");
            let line = b.line(row);
            b.add(line, Label::new(tr("Links")).style(LabelStyle::Dim));
            let slider = b.add(line, Slider::new(-1.0, 1.0, balance).step(0.05));
            min_width(b.app, slider, 180.0);
            b.add(line, Label::new(tr("Rechts")).style(LabelStyle::Dim));
            side.balance = Some(slider);
        }
    }
    side
}

impl Page for Sound {
    fn reveal(&mut self, app: &mut App, key: &str) {
        self.tab = usize::from(matches!(
            key,
            "sound.tones"
                | "sound.notify"
                | "sound.bell"
                | "sound.level"
                | "sound.screenshot"
                | "sound.login"
                | "sound.usb_in"
                | "sound.usb_out"
                | "sound.bt_in"
                | "sound.bt_out"
                | "sound.ac_in"
                | "sound.ac_out"
        ));
        if let Some(tabs) = self.tabs {
            app.with_widget::<orbit_kit::widgets::Tabs, _>(tabs, |w, c| w.select(c, self.tab));
        }
    }
    fn build(&mut self, b: &mut Builder<'_>, page: WidgetId, cx: &mut Ctx<'_>) {
        self.stop_listening();
        let a = &cx.backend.snap.audio;
        *self = Sound {
            tab: self.tab,
            shape: shape(a),
            ..Sound::default()
        };
        let tabs = b.add(
            page,
            orbit_kit::widgets::Tabs::new()
                .tab(tr("Audiogeräte"))
                .tab(tr("Systemtöne")),
        );
        self.tabs = Some(tabs);
        let column = || {
            orbit_kit::layout::Flex::column()
                .spacing(12.0)
                .cross(orbit_kit::layout::CrossAlign::Stretch)
        };
        let page = b.add(tabs, column());
        let cues = b.add(tabs, column());
        b.app
            .with_widget::<orbit_kit::widgets::Tabs, _>(tabs, |w, c| w.select(c, self.tab));
        let mut sounds = cx.load::<DesktopSettings>().sounds;
        let s = b.section(cues, tr("Systemtöne"));
        let row = b.row(s, "sound.notify");
        self.notify = Some(b.add(row, Switch::new("").on(sounds.notifications)));
        let row = b.row(s, "sound.bell");
        self.bell = Some(b.add(row, Switch::new("").on(sounds.bell)));
        b.hint(
            row,
            tr("Wenn ein Programm läutet, zum Beispiel das Terminal bei einer falschen Taste."),
        );
        let row = b.row(s, "sound.tones");
        let slider = Slider::new(0.0, 100.0, f64::from(sounds.volume)).step(5.0);
        let line = b.line(row);
        let slider = b.add(line, slider);
        self.percent = Some(b.add(
            line,
            Label::new(&format!("{} %", sounds.volume)).style(LabelStyle::Dim),
        ));
        min_width(b.app, slider, SLIDER_WIDTH);
        self.loudness = Some(slider);

        let labels = [
            tr("Aus"),
            tr("Impuls"),
            tr("Aufsteigend"),
            tr("Absteigend"),
            tr("Glas"),
            tr("Sanft"),
            tr("Auslöser"),
            tr("Willkommen"),
        ];
        let fields: [(&str, CueField); 9] = [
            ("sound.level", |s| &mut s.level),
            ("sound.screenshot", |s| &mut s.screenshot),
            ("sound.login", |s| &mut s.login),
            ("sound.usb_in", |s| &mut s.usb_in),
            ("sound.usb_out", |s| &mut s.usb_out),
            ("sound.bt_in", |s| &mut s.bt_in),
            ("sound.bt_out", |s| &mut s.bt_out),
            ("sound.ac_in", |s| &mut s.ac_in),
            ("sound.ac_out", |s| &mut s.ac_out),
        ];
        let mut section = s;
        for (key, field) in fields {
            if key == "sound.usb_in" {
                section = b.section(cues, tr("Geräte und Strom"));
                b.hint(section, tr("Gerätetöne pausieren bei „Nicht stören“."));
            }
            let row = b.row(section, key);
            let line = b.line(row);
            let id = *field(&mut sounds);
            let combo = b.add(
                line,
                ComboBox::new(&labels).selected(id as usize).width(158.0),
            );
            let preview = b.add(line, Button::new(tr("Hörprobe")));
            set_disabled(b.app, preview, id == 0 || sounds.volume == 0);
            self.cues.push((combo, preview, field));
        }
        if !a.available.is_available() {
            let s = b.section(page, tr("Ton"));
            b.hint(
                s,
                tr("Kein Tondienst erreichbar. Ohne PipeWire oder PulseAudio lässt sich hier nichts einstellen."),
            );
            return;
        }
        let s = b.section(page, tr("Ausgabe"));
        self.output = build_side(
            b,
            s,
            ("sound.output", "sound.output_volume"),
            &a.sinks,
            &a.cards,
            tr("Kein Ausgabegerät gefunden."),
        );
        if self.output.device.is_some() {
            let row = b.row(s, "sound.test");
            let line = b.line(row);
            for (label, speaker) in [(tr("Links"), Speaker::Left), (tr("Rechts"), Speaker::Right)] {
                let id = b.add(line, Button::new(label).icon("audio-volume-medium"));
                self.tones.push((id, speaker));
            }
        }
        let s = b.section(page, tr("Eingabe"));
        self.input = build_side(
            b,
            s,
            ("sound.input", "sound.input_volume"),
            &a.sources,
            &a.cards,
            tr("Kein Eingabegerät gefunden."),
        );
        if self.input.device.is_some() {
            let row = b.row(s, "sound.listen");
            let line = b.line(row);
            self.listen = Some(b.add(line, Switch::new("")));
            let level = b.add(line, ProgressBar::new(Some(0.0)));
            min_width(b.app, level, SLIDER_WIDTH);
            self.level = Some(level);
            b.hint(
                row,
                tr("Zeigt, wie laut das Mikrofon dich hört. Aufgenommen wird nichts."),
            );
        }

        let s = b.section(page, tr("Wiedergabe"));
        if a.playback.is_empty() {
            let row = b.row(s, "sound.streams");
            b.hint(row, tr("Gerade gibt kein Programm Ton wieder."));
            return;
        }
        for (i, stream) in a.playback.iter().enumerate() {
            let name = if stream.app_name.is_empty() {
                &stream.media_name
            } else {
                &stream.app_name
            };
            let (row, content) = b.row_with(s, &ellipsize(name, NAME_CHARS));
            if i == 0 {
                b.mark("sound.streams", row);
            }
            let v = Volume::build(b, content, stream.volume, stream.muted);
            if !stream.volume_writable {
                set_disabled(b.app, v.slider, true);
            }
            if !stream.media_name.is_empty() && stream.media_name != *name {
                b.add(
                    content,
                    Label::new(&ellipsize(&stream.media_name, 48)).style(LabelStyle::Dim),
                );
            }
            self.streams.push((stream.index, v));
        }
    }

    fn action(&mut self, app: &mut App, cx: &mut Ctx<'_>, a: &Action) -> bool {
        let src = a.source;
        if Some(src) == self.tabs {
            if let ActionKind::Selected(Some(i)) = &a.kind {
                self.tab = *i;
                if *i == 0 && shape(&cx.backend.snap.audio) != self.shape {
                    cx.out.rebuild = true;
                }
            }
            return true;
        }
        for &(combo, preview, field) in &self.cues {
            if src == combo {
                if let ActionKind::Selected(Some(i)) = &a.kind {
                    cx.save::<DesktopSettings>(|d| *field(&mut d.sounds) = *i as u32);
                    set_disabled(
                        app,
                        preview,
                        *i == 0 || cx.load::<DesktopSettings>().sounds.volume == 0,
                    );
                }
                return true;
            }
            if src == preview && a.kind == ActionKind::Clicked {
                let mut sounds = cx.load::<DesktopSettings>().sounds;
                let id = *field(&mut sounds);
                if id > 0 && sounds.volume > 0 {
                    cx.out.jobs.push(Job::PreviewCue(id, sounds.volume));
                }
                return true;
            }
        }
        if let Some((_, speaker)) = self.tones.iter().find(|(id, _)| *id == src) {
            if a.kind == ActionKind::Clicked {
                cx.out.jobs.push(Job::Tone(*speaker));
            }
            return true;
        }
        if let (Some(id), ActionKind::Toggled(on)) = (self.listen, &a.kind) {
            if id == src {
                self.stop_listening();
                if *on {
                    let flag = Arc::new(AtomicBool::new(true));
                    cx.out.jobs.push(Job::Listen(Arc::clone(&flag)));
                    self.listening = Some(flag);
                }
                return true;
            }
        }
        match &a.kind {
            ActionKind::Toggled(on) if self.notify == Some(src) => {
                cx.save::<DesktopSettings>(|d| d.sounds.notifications = *on);
                return true;
            }
            ActionKind::Toggled(on) if self.bell == Some(src) => {
                cx.save::<DesktopSettings>(|d| d.sounds.bell = *on);
                return true;
            }
            ActionKind::ValueChanged(v) if self.loudness == Some(src) => {
                let volume = v.round().clamp(0.0, 100.0) as u32;
                cx.save::<DesktopSettings>(|d| d.sounds.volume = volume);
                if let Some(label) = self.percent {
                    set_text(app, label, &format!("{volume} %"));
                }
                let mut sounds = cx.load::<DesktopSettings>().sounds;
                for &(_, preview, field) in &self.cues {
                    set_disabled(app, preview, volume == 0 || *field(&mut sounds) == 0);
                }
                return true;
            }
            _ => {}
        }
        for (dir, side) in [
            (Direction::Output, self.output),
            (Direction::Input, self.input),
        ] {
            let devices = match dir {
                Direction::Output => &cx.backend.snap.audio.sinks,
                Direction::Input => &cx.backend.snap.audio.sources,
            };
            match &a.kind {
                ActionKind::Selected(Some(i)) if side.combo == Some(src) => {
                    if let Some(name) = devices.get(*i).map(|d| d.name.clone()) {
                        let now = cx.backend.set_default_device(dir, &name);
                        cx.changed(now);
                    }
                    return true;
                }
                ActionKind::Selected(Some(i)) if side.port == Some(src) => {
                    let chosen = devices
                        .iter()
                        .find(|d| Some(d.index) == side.device)
                        .and_then(|d| Some((d.index, d.ports.get(*i)?.name.clone())));
                    if let Some((index, port)) = chosen {
                        let now = cx.backend.set_port(dir, index, &port);
                        cx.changed(now);
                    }
                    return true;
                }
                ActionKind::Selected(Some(i)) if side.profile == Some(src) => {
                    let audio = &cx.backend.snap.audio;
                    let chosen = devices
                        .iter()
                        .find(|d| Some(d.index) == side.device)
                        .and_then(|d| audio.cards.iter().find(|c| Some(c.index) == d.card))
                        .and_then(|c| Some((c.index, profiles(c).get(*i)?.name.clone())));
                    if let Some((card, profile)) = chosen {
                        let now = cx.backend.set_card_profile(card, &profile);
                        cx.changed(now);
                    }
                    return true;
                }
                ActionKind::ValueChanged(v) if side.balance == Some(src) => {
                    if let Some(index) = side.device {
                        // The middle is easy to miss by a hair.
                        let v = if v.abs() < 0.08 { 0.0 } else { *v };
                        let now = cx.backend.set_balance(dir, index, v);
                        cx.changed(now);
                    }
                    return true;
                }
                ActionKind::ValueChanged(v) if side.volume.map(|v| v.slider) == Some(src) => {
                    if let (Some(index), Some(vol)) = (side.device, side.volume) {
                        set_text(app, vol.percent, &format::percent(*v));
                        let now = cx.backend.set_volume(dir, index, *v);
                        cx.changed(now);
                    }
                    return true;
                }
                ActionKind::Toggled(on) if side.volume.map(|v| v.mute) == Some(src) => {
                    if let Some(index) = side.device {
                        let now = cx.backend.set_mute(dir, index, *on);
                        cx.changed(now);
                    }
                    return true;
                }
                _ => {}
            }
        }
        for &(index, vol) in &self.streams {
            match &a.kind {
                ActionKind::ValueChanged(v) if vol.slider == src => {
                    set_text(app, vol.percent, &format::percent(*v));
                    let now = cx.backend.set_stream_volume(index, *v);
                    cx.changed(now);
                    return true;
                }
                ActionKind::Toggled(on) if vol.mute == src => {
                    let now = cx.backend.set_stream_mute(index, *on);
                    cx.changed(now);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn done(&mut self, app: &mut App, cx: &mut Ctx<'_>, done: &Done) {
        match done {
            Done::Level(level) => {
                if let Some(id) = self.level {
                    app.with_widget::<ProgressBar, _>(id, |w, c| {
                        w.set_value(c, Some(f64::from(*level)));
                    });
                }
            }
            Done::Tone(Err(e)) => cx.note(e.clone()),
            _ => {}
        }
    }

    fn leave(&mut self, _cx: &mut Ctx<'_>) {
        self.stop_listening();
    }

    fn refresh(&mut self, app: &mut App, cx: &mut Ctx<'_>) {
        let a = &cx.backend.snap.audio;
        if self.tab == 1 {
            return;
        }
        if shape(a) != self.shape {
            cx.out.rebuild = true;
            return;
        }
        for (side, device, list) in [
            (self.output, a.output(), &a.sinks),
            (self.input, a.input(), &a.sources),
        ] {
            if let (Some(v), Some(d)) = (side.volume, device) {
                v.show(app, d.volume, d.muted);
            }
            let balance = device.and_then(|d| audio::balance(&d.channel_volumes));
            if let (Some(id), Some(balance)) = (side.balance, balance) {
                app.with_widget::<Slider, _>(id, |w, cx| {
                    if (w.value() - balance).abs() > 0.03 {
                        w.set_value(cx, balance);
                    }
                });
            }
            if let Some(combo) = side.combo {
                set_choice(app, combo, list.iter().position(|d| d.is_default));
            }
        }
        for &(index, v) in &self.streams {
            if let Some(s) = a.playback.iter().find(|s| s.index == index) {
                v.show(app, s.volume, s.muted);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::demo;

    #[test]
    fn volume_changes_keep_the_shape() {
        let mut a = demo::snapshot().audio;
        let before = shape(&a);
        a.sinks[0].volume = 0.1;
        a.playback[0].muted = true;
        assert_eq!(shape(&a), before);
    }

    #[test]
    fn new_streams_and_defaults_change_the_shape() {
        let mut a = demo::snapshot().audio;
        let before = shape(&a);
        a.playback.pop();
        assert_ne!(shape(&a), before);
        let mut a = demo::snapshot().audio;
        demo::set_default(&mut a, Direction::Output, "headphones");
        assert_ne!(shape(&a), before);
    }
}
