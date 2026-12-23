// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The two windows of Starsnip: one to choose what is taken, one that
//! shows the picture. While the picture is taken there is none, so that
//! Starsnip is never in it. A video is recorded by `orbit-record`, which
//! Starsnip starts and then leaves to it.

use orbit_files::trash::Trash;
use orbit_i18n::{mark, tr, trn};
use orbit_ipc::{client::Client, Request};
use orbit_kit::{
    event::{Keysym, Modifiers},
    geom::{Insets, Size},
    layout::{CrossAlign, Flex, Wrap},
    tiny_skia::Pixmap,
    wayland::{Error, Repeat, Runtime, Sender, SourceId, Window, WindowDesc},
    widget::{Copied, URI_LIST_MIME},
    widgets::{
        canvas::mip_chain, Button, ButtonKind, ComboBox, ImageCanvas, Label, LabelStyle, Shortcuts,
    },
    Action, ActionKind, App, WidgetId,
};
use orbit_settings::{language, Store};
use orbit_xdg::{uri::path_to_uri, BaseDirs};
use starsnip::{Args, Mode, DELAYS};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

const APP_ID: &str = "pinkstaros-starsnip";
/// The window of Starsnip has to be gone from the screen before the
/// picture: closing it takes the compositor a moment.
const SETTLE: Duration = Duration::from_millis(350);
const RETRY: Duration = Duration::from_secs(2);

enum Event {
    /// The compositor saved a screenshot, ours or one of the Print key.
    Saved(PathBuf),
    /// The screenshot we asked for did not come about.
    Cancelled,
    /// The delay is over.
    Shoot,
    /// The compositor answered our request.
    Asked(Result<(), String>),
    /// The picture is read.
    Loaded(PathBuf, Option<Pixmap>),
    Command(&'static str),
    Delay(usize),
    /// Picture (0) or video (1).
    Kind(usize),
    /// Which of [`starsnip::SOUNDS`] a video gets.
    Sound(usize),
    /// Whether a video is being recorded, looked up or after ending it.
    Recording(bool),
    /// The recorder was started, or could not be.
    Started(Result<(), String>),
    /// The folder for a copy.
    Folder(Option<PathBuf>),
    Copy(Result<PathBuf, String>),
    Trashed(bool),
    Opened(Result<(), String>),
    Language,
    Closed,
}

struct Start {
    buttons: [WidgetId; 3],
    delay: WidgetId,
    kind: WidgetId,
    sound: WidgetId,
    /// The button that ends a recording, while one runs.
    stop: Option<WidgetId>,
}

/// What the window to choose in shows.
struct Choices<'a> {
    delay: usize,
    video: bool,
    sound: usize,
    recording: bool,
    message: Option<&'a str>,
}

struct Shown {
    canvas: WidgetId,
    status: WidgetId,
    buttons: Vec<WidgetId>,
}

enum View {
    /// With the choice of the sound, which only a video has.
    Start(WidgetId),
    Shown(Shown),
}

/// Command and label of the buttons below the picture.
const TOOLS: [(&str, &str); 7] = [
    ("new", mark("&Neu")),
    ("copy", mark("&Kopieren")),
    ("save", mark("&Speichern unter …")),
    ("open", mark("Ö&ffnen")),
    ("folder", mark("&Ordner zeigen")),
    ("phone", mark("Ans &Telefon")),
    ("delete", mark("&Löschen")),
];

/// The window of StarSync, which also sends files to the phone.
const STARSYNC: &str = "/usr/bin/starsync";

/// The buttons there are on this computer: the one for the phone only
/// with StarSync.
fn tools() -> Vec<(&'static str, &'static str)> {
    let phone = Path::new(STARSYNC).exists();
    TOOLS
        .iter()
        .copied()
        .filter(|t| t.0 != "phone" || phone)
        .collect()
}

struct Snip {
    tx: Sender<Event>,
    window: Option<(Window, View)>,
    /// Chosen in the window or given on the command line.
    delay: Duration,
    /// Index into [`DELAYS`], if the delay is one of them.
    delay_choice: usize,
    /// A video is recorded instead of a picture taken.
    video: bool,
    /// Index into [`starsnip::SOUNDS`].
    sound: usize,
    /// A video is being recorded right now.
    recording: bool,
    /// What we asked the compositor for and still wait for.
    waiting: Option<Mode>,
    timer: Option<SourceId>,
    /// The picture in the window.
    shot: Option<(PathBuf, Arc<Pixmap>)>,
    busy: bool,
    message: Option<String>,
}

pub fn install(rt: &mut Runtime, args: Args) -> Result<(), Error> {
    // Between the two windows there is none.
    rt.stay_without_windows();
    let store = Store::from_base(&BaseDirs::from_process());
    let state = Rc::new(RefCell::new(None::<Snip>));
    let handler = Rc::clone(&state);
    let tx = rt.channel(move |rt, e| {
        if let Some(s) = handler.borrow_mut().as_mut() {
            s.handle(rt, e);
        }
    })?;
    let mut snip = Snip {
        tx: tx.clone(),
        window: None,
        delay: Duration::from_secs(args.delay),
        delay_choice: DELAYS.iter().position(|d| *d == args.delay).unwrap_or(0),
        video: false,
        sound: 0,
        recording: false,
        waiting: None,
        timer: None,
        shot: None,
        busy: false,
        message: None,
    };
    follow_compositor(tx.clone());
    // A recording that runs is ended from here too.
    let asked = tx.clone();
    let _ = rt.spawn(starsnip::recording, move |_, recording| {
        asked.send(Event::Recording(recording));
    });
    match args.mode {
        Some(mode) => snip.begin(rt, mode),
        None => snip.show_start(rt)?,
    }
    *state.borrow_mut() = Some(snip);
    if let Ok(watch) = store.watch() {
        rt.add_fd(watch, move |_, w| {
            if !w.dispatch().is_empty() && language::apply(&store) {
                tx.send(Event::Language);
            }
        })?;
    }
    Ok(())
}

/// Forwards the screenshot events of the compositor, reconnecting when it
/// restarts. Ends with the event loop.
fn follow_compositor(tx: Sender<Event>) {
    let spawned = std::thread::Builder::new()
        .name("starsnip-ipc".into())
        .spawn(move || loop {
            let client = orbit_ipc::socket_path().and_then(|p| Client::connect(&p).ok());
            if let Some(mut c) = client {
                if c.request(&Request::Subscribe).is_ok_and(|r| r.ok) {
                    while let Ok(e) = c.next_event() {
                        let alive = match e {
                            orbit_ipc::Event::ScreenshotSaved { path } => {
                                tx.send(Event::Saved(path.into()))
                            }
                            orbit_ipc::Event::ScreenshotCancelled => tx.send(Event::Cancelled),
                            _ => true,
                        };
                        if !alive {
                            return;
                        }
                    }
                }
            }
            // Without the compositor nothing can be waited for.
            if !tx.send(Event::Cancelled) {
                return;
            }
            std::thread::sleep(RETRY);
        });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "no IPC thread");
    }
}

fn ask(mode: Mode) -> Result<(), String> {
    let socket = orbit_ipc::socket_path().ok_or("no compositor socket")?;
    let mut client = Client::connect(&socket).map_err(|e| e.to_string())?;
    let response = client
        .request(&Request::Action {
            action: mode.action().to_owned(),
        })
        .map_err(|e| e.to_string())?;
    if response.ok {
        Ok(())
    } else {
        Err(response.error.unwrap_or_default())
    }
}

fn shortcuts() -> Shortcuts {
    let mut s = Shortcuts::new().key(Keysym::ESCAPE, Modifiers::NONE, "close");
    for (k, c) in [('n', "new"), ('c', "copy"), ('s', "save"), ('o', "open")] {
        s = s.key(Keysym(k as u32), Modifiers::CTRL, c);
    }
    s.key(Keysym::DELETE, Modifiers::NONE, "delete")
}

fn build_start(app: &mut App, choices: &Choices<'_>) -> Start {
    let gap = app.theme().metrics.spacing;
    let root = app.add(Shortcuts::new().key(Keysym::ESCAPE, Modifiers::NONE, "close"));
    let col = app.add_child(
        root,
        Flex::column()
            .spacing(gap)
            .padding(Insets::all(gap * 2.))
            .cross(CrossAlign::Stretch),
    );
    app.add_child(
        col,
        Label::new(tr("Was soll aufgenommen werden?")).style(LabelStyle::Heading),
    );
    let row = app.add_child(col, Flex::row().spacing(gap));
    let labels = [tr("&Bereich"), tr("&Fenster"), tr("B&ildschirm")];
    let buttons = std::array::from_fn(|i| {
        let button = Button::new(labels[i]).kind(if i == 0 {
            ButtonKind::Default
        } else {
            ButtonKind::Normal
        });
        let id = app.add_child(row, button);
        app.update_props(id, |p| p.flex = 1.);
        id
    });
    let row = app.add_child(col, Flex::row().spacing(gap).cross(CrossAlign::Center));
    let label = app.add_child(row, Label::new(tr("&Verzögerung")));
    app.update_props(label, |p| p.flex = 1.);
    let items: Vec<String> = DELAYS
        .iter()
        .map(|s| match s {
            0 => tr("Sofort").to_owned(),
            s => trn!("{n} Sekunde", "{n} Sekunden", *s),
        })
        .collect();
    let delay = app.add_child(
        row,
        ComboBox::new(&items).selected(choices.delay).width(176.),
    );
    let row = app.add_child(col, Flex::row().spacing(gap).cross(CrossAlign::Center));
    let label = app.add_child(row, Label::new(tr("&Aufnehmen als")));
    app.update_props(label, |p| p.flex = 1.);
    let kinds = [tr("Bild").to_owned(), tr("Video").to_owned()];
    let kind = app.add_child(
        row,
        ComboBox::new(&kinds)
            .selected(usize::from(choices.video))
            .width(176.),
    );
    let row = app.add_child(col, Flex::row().spacing(gap).cross(CrossAlign::Center));
    let label = app.add_child(row, Label::new(tr("&Ton im Video")));
    app.update_props(label, |p| p.flex = 1.);
    let sounds = [
        tr("Ohne Ton").to_owned(),
        tr("Ton des Rechners").to_owned(),
        tr("Mikrofon").to_owned(),
        tr("Rechner und Mikrofon").to_owned(),
    ];
    let sound = app.add_child(
        row,
        ComboBox::new(&sounds).selected(choices.sound).width(176.),
    );
    app.update_props(sound, |p| p.disabled = !choices.video);
    let mut stop = None;
    if choices.recording {
        let row = app.add_child(col, Flex::row().spacing(gap).cross(CrossAlign::Center));
        let label = app.add_child(row, Label::new(tr("Gerade wird ein Video aufgenommen.")));
        app.update_props(label, |p| p.flex = 1.);
        stop = Some(app.add_child(row, Button::new(tr("Aufnahme b&eenden"))));
    }
    app.add_child(
        col,
        Label::paragraph(tr(
            "Den Bereich mit der Maus aufziehen, Esc bricht ab. Beim Fenster zählt das zuletzt aktive.",
        ))
        .style(LabelStyle::Dim),
    );
    app.add_child(
        col,
        Label::paragraph(tr(
            "Ohne Starsnip: Druck nimmt den Bildschirm auf, Umschalt+Druck einen Bereich, Super+Druck das Fenster.",
        ))
        .style(LabelStyle::Dim),
    );
    app.add_child(
        col,
        Label::paragraph(tr(
            "Ein Video läuft, bis es beendet wird: mit Super+Umschalt+R, mit dem Zeichen für das Teilen in der Leiste oder hier.",
        ))
        .style(LabelStyle::Dim),
    );
    if let Some(text) = choices.message {
        app.add_child(col, Label::paragraph(text));
    }
    app.set_root(root);
    Start {
        buttons,
        delay,
        kind,
        sound,
        stop,
    }
}

fn build_shown(app: &mut App) -> Shown {
    let gap = app.theme().metrics.spacing;
    let root = app.add(shortcuts());
    let col = app.add_child(root, Flex::column().cross(CrossAlign::Stretch));
    let canvas = app.add_child(col, ImageCanvas::new().checker(true));
    app.update_props(canvas, |p| p.flex = 1.);
    let foot = app.add_child(
        col,
        Flex::column()
            .spacing(gap)
            .padding(Insets::all(gap))
            .cross(CrossAlign::Stretch),
    );
    let status = app.add_child(foot, Label::paragraph("").style(LabelStyle::Dim));
    let bar = app.add_child(foot, Wrap::new().spacing(gap));
    let buttons = tools()
        .iter()
        .map(|(_, label)| app.add_child(bar, Button::new(tr(label))))
        .collect();
    app.set_root(root);
    Shown {
        canvas,
        status,
        buttons,
    }
}

impl Snip {
    fn close_window(&mut self, rt: &mut Runtime) -> bool {
        match self.window.take() {
            Some((win, _)) => {
                rt.close_window(win);
                true
            }
            None => false,
        }
    }

    fn wire(&self, rt: &mut Runtime, win: Window) {
        let tx = self.tx.clone();
        rt.on_close(win, move |_| {
            tx.send(Event::Closed);
        });
    }

    fn show_start(&mut self, rt: &mut Runtime) -> Result<(), Error> {
        self.close_window(rt);
        self.shot = None;
        self.busy = false;
        let height = if self.recording { 384. } else { 344. };
        let mut desc = WindowDesc::toplevel("Starsnip", APP_ID, Size::new(460., height));
        desc.min_size = Some(Size::new(380., height - 16.));
        let mut built = None;
        let message = self.message.take();
        let choices = Choices {
            delay: self.delay_choice,
            video: self.video,
            sound: self.sound,
            recording: self.recording,
            message: message.as_deref(),
        };
        let win = rt.open_window(desc, |app| {
            built = Some(build_start(app, &choices));
        })?;
        let start = built.ok_or(Error::Missing("widget tree"))?;
        let (buttons, delay) = (start.buttons, start.delay);
        let (kind, sound, stop) = (start.kind, start.sound, start.stop);
        self.wire(rt, win);
        let tx = self.tx.clone();
        rt.on_action(win, move |_, a: Action| match a.kind {
            ActionKind::Clicked if Some(a.source) == stop => {
                tx.send(Event::Command("stop-recording"));
            }
            ActionKind::Clicked => {
                let mode = buttons.iter().position(|b| *b == a.source);
                if let Some(command) = mode.map(|i| ["area", "window", "screen"][i]) {
                    tx.send(Event::Command(command));
                }
            }
            ActionKind::Selected(Some(i)) if a.source == delay => {
                tx.send(Event::Delay(i));
            }
            ActionKind::Selected(Some(i)) if a.source == kind => {
                tx.send(Event::Kind(i));
            }
            ActionKind::Selected(Some(i)) if a.source == sound => {
                tx.send(Event::Sound(i));
            }
            ActionKind::Menu(c) if c == "close" => {
                tx.send(Event::Closed);
            }
            _ => {}
        });
        self.window = Some((win, View::Start(sound)));
        Ok(())
    }

    fn show_shot(&mut self, rt: &mut Runtime) -> Result<(), Error> {
        self.close_window(rt);
        let Some((_, pixmap)) = self.shot.clone() else {
            return self.show_start(rt);
        };
        // Big enough to judge the picture, never bigger than it needs.
        let size = Size::new(
            (pixmap.width() as f32 + 48.).clamp(640., 960.),
            (pixmap.height() as f32 + 140.).clamp(380., 680.),
        );
        let mut desc = WindowDesc::toplevel("Starsnip", APP_ID, size);
        desc.min_size = Some(Size::new(420., 300.));
        let mut built = None;
        let win = rt.open_window(desc, |app| built = Some(build_shown(app)))?;
        let shown = built.ok_or(Error::Missing("widget tree"))?;
        let buttons = shown.buttons.clone();
        self.wire(rt, win);
        let tx = self.tx.clone();
        rt.on_action(win, move |_, a: Action| match a.kind {
            ActionKind::Clicked => {
                let command = buttons
                    .iter()
                    .position(|b| *b == a.source)
                    .and_then(|i| tools().get(i).map(|t| t.0));
                if let Some(command) = command {
                    tx.send(Event::Command(command));
                }
            }
            ActionKind::Menu(c) => {
                let known = TOOLS.iter().map(|t| t.0).chain(["close"]);
                if let Some(command) = known.into_iter().find(|k| *k == c) {
                    tx.send(Event::Command(command));
                }
            }
            _ => {}
        });
        if let Some(app) = rt.ui(win) {
            let mips = mip_chain(&pixmap, 256);
            app.with_widget::<ImageCanvas, _>(shown.canvas, |c, cx| {
                c.set_image(cx, Some(pixmap), mips);
            });
        }
        self.window = Some((win, View::Shown(shown)));
        self.refresh(rt);
        Ok(())
    }

    /// Labels and what can be clicked in the window with the picture.
    fn refresh(&mut self, rt: &mut Runtime) {
        let Some((win, View::Shown(shown))) = &self.window else {
            return;
        };
        let Some(app) = rt.ui(*win) else { return };
        let status = match (&self.message, &self.shot) {
            (Some(text), _) => text.clone(),
            (None, Some((path, p))) => tr!(
                "{file} · {w} × {h} px · liegt auch in der Zwischenablage",
                file = path.display(),
                w = p.width(),
                h = p.height()
            ),
            (None, None) => String::new(),
        };
        app.with_widget::<Label, _>(shown.status, |l, cx| l.set_text(cx, &status));
        for id in &shown.buttons {
            app.update_props(*id, |p| p.disabled = self.busy);
        }
    }

    fn fail(&mut self, rt: &mut Runtime, text: &str) {
        self.message = Some(text.to_owned());
        if self.show_start(rt).is_err() {
            rt.quit();
        }
    }

    /// Takes the window away and the picture after the delay.
    fn begin(&mut self, rt: &mut Runtime, mode: Mode) {
        let had_window = self.close_window(rt);
        self.shot = None;
        self.message = None;
        self.waiting = Some(mode);
        let wait = self.delay + if had_window { SETTLE } else { Duration::ZERO };
        let tx = self.tx.clone();
        if let Some(old) = self.timer.take() {
            rt.remove_source(old);
        }
        self.timer = rt
            .add_timer(wait, move |_| {
                tx.send(Event::Shoot);
                Repeat::Stop
            })
            .ok();
        if self.timer.is_none() {
            self.tx.send(Event::Shoot);
        }
    }

    fn job(&mut self, rt: &mut Runtime, work: impl FnOnce() -> Event + Send + 'static) {
        let tx = self.tx.clone();
        let failed = self.tx.clone();
        if rt
            .spawn(work, move |_, e| {
                tx.send(e);
            })
            .is_err()
        {
            failed.send(Event::Cancelled);
        }
    }

    fn handle(&mut self, rt: &mut Runtime, event: Event) {
        match event {
            Event::Shoot => {
                self.timer = None;
                match self.waiting {
                    Some(mode) if self.video => {
                        self.waiting = None;
                        let sound = self.sound;
                        self.job(rt, move || {
                            Event::Started(
                                starsnip::start_recording(mode, sound).map_err(|e| e.to_string()),
                            )
                        });
                    }
                    Some(mode) => self.job(rt, move || Event::Asked(ask(mode))),
                    None => {}
                }
            }
            // The recorder goes on alone and tells when the video is done.
            Event::Started(Ok(())) => rt.quit(),
            Event::Started(Err(e)) => {
                tracing::warn!(error = %e, "no recorder");
                self.fail(rt, tr("Das Video konnte nicht aufgenommen werden."));
            }
            Event::Kind(i) => {
                self.video = i == 1;
                if let Some((win, View::Start(sound))) = &self.window {
                    if let Some(app) = rt.ui(*win) {
                        app.update_props(*sound, |p| p.disabled = !self.video);
                    }
                }
            }
            Event::Sound(i) => self.sound = i.min(starsnip::SOUNDS.len() - 1),
            Event::Recording(recording) => {
                if recording != self.recording {
                    self.recording = recording;
                    // The window to choose in says so; others are left alone.
                    if matches!(self.window, Some((_, View::Start(_))))
                        && self.show_start(rt).is_err()
                    {
                        rt.quit();
                    }
                }
            }
            Event::Asked(Ok(())) => {}
            Event::Asked(Err(e)) => {
                tracing::warn!(error = %e, "no screenshot");
                let text = match self.waiting.take() {
                    Some(Mode::Window) => tr("Es gibt kein aktives Fenster zum Aufnehmen."),
                    _ => tr("Die Aufnahme ist nicht gelungen."),
                };
                self.fail(rt, text);
            }
            Event::Cancelled => {
                if self.waiting.take().is_some() && self.timer.is_none() {
                    self.fail(rt, tr("Die Aufnahme wurde abgebrochen."));
                } else if let Some(id) = self.timer.take() {
                    // The compositor went away during the delay.
                    rt.remove_source(id);
                    self.fail(rt, tr("Die Aufnahme ist nicht gelungen."));
                }
            }
            Event::Saved(path) => {
                // Also the Print key while a window of Starsnip is open.
                if self.waiting.take().is_none() && self.window.is_none() {
                    return;
                }
                self.busy = true;
                self.job(rt, move || {
                    let pixmap = starsnip::decode(&path);
                    Event::Loaded(path, pixmap)
                });
            }
            Event::Loaded(path, pixmap) => {
                self.busy = false;
                match pixmap {
                    Some(p) => {
                        self.message = None;
                        self.shot = Some((path, Arc::new(p)));
                        if self.show_shot(rt).is_err() {
                            rt.quit();
                        }
                    }
                    None => self.fail(rt, tr("Das Bildschirmfoto ließ sich nicht lesen.")),
                }
            }
            Event::Delay(i) => {
                self.delay_choice = i.min(DELAYS.len() - 1);
                self.delay = Duration::from_secs(DELAYS[self.delay_choice]);
            }
            Event::Command(command) => self.command(rt, command),
            Event::Folder(dir) => {
                let Some(((file, _), dir)) = self.shot.clone().zip(dir) else {
                    self.busy = false;
                    self.refresh(rt);
                    return;
                };
                self.job(rt, move || {
                    Event::Copy(starsnip::save_copy(&file, &dir).map_err(|e| e.to_string()))
                });
            }
            Event::Copy(result) => {
                self.busy = false;
                self.message = Some(match result {
                    Ok(path) => tr!("Gespeichert: {file}", file = path.display()),
                    Err(e) => {
                        tracing::warn!(error = %e, "copy not saved");
                        tr("Die Kopie ließ sich dort nicht speichern.").to_owned()
                    }
                });
                self.refresh(rt);
            }
            Event::Trashed(true) => {
                self.message = Some(tr("Das Bildschirmfoto liegt im Papierkorb.").to_owned());
                if self.show_start(rt).is_err() {
                    rt.quit();
                }
            }
            Event::Trashed(false) => {
                self.busy = false;
                self.message = Some(tr("Das Bildschirmfoto ließ sich nicht löschen.").to_owned());
                self.refresh(rt);
            }
            Event::Opened(result) => {
                if let Err(e) = result {
                    tracing::warn!(error = %e, "not opened");
                    self.message = Some(tr("Dafür ist kein Programm eingerichtet.").to_owned());
                    self.refresh(rt);
                }
            }
            Event::Language => {
                let again = match &self.window {
                    Some((_, View::Start(_))) => self.show_start(rt),
                    Some((_, View::Shown(_))) => self.show_shot(rt),
                    None => Ok(()),
                };
                if again.is_err() {
                    rt.quit();
                }
            }
            Event::Closed => rt.quit(),
        }
    }

    fn command(&mut self, rt: &mut Runtime, command: &str) {
        let shot = self.shot.as_ref().map(|(p, _)| p.clone());
        match (command, shot) {
            ("area", _) => self.begin(rt, Mode::Area),
            ("window", _) => self.begin(rt, Mode::Window),
            ("screen", _) => self.begin(rt, Mode::Screen),
            ("close", _) => rt.quit(),
            ("stop-recording", _) => self.job(rt, || {
                starsnip::stop_recording();
                Event::Recording(false)
            }),
            (_, None) => {}
            _ if self.busy => {}
            ("new", _) => {
                self.message = None;
                if self.show_start(rt).is_err() {
                    rt.quit();
                }
            }
            ("copy", Some(path)) => self.copy(rt, &path),
            ("save", Some(_)) => {
                self.busy = true;
                self.message = None;
                self.refresh(rt);
                self.job(rt, || {
                    Event::Folder(orbit_picker::folder(tr("Ordner für die Kopie")).unwrap_or(None))
                });
            }
            ("open", Some(path)) => self.job(rt, move || {
                Event::Opened(starsnip::open_with_default(&path, "image/png"))
            }),
            ("folder", Some(path)) => self.job(rt, move || {
                let dir = path.parent().unwrap_or(Path::new("/"));
                Event::Opened(starsnip::open_with_default(dir, "inode/directory"))
            }),
            ("phone", Some(path)) => {
                // StarSync says in a notification of its own how the file
                // fared, and shows its window when no phone is connected.
                let sent = std::process::Command::new(STARSYNC)
                    .arg("--send")
                    .arg(&path)
                    .stdin(std::process::Stdio::null())
                    .spawn();
                self.message = Some(
                    match sent {
                        Ok(mut child) => {
                            let _ = rt.spawn(move || child.wait(), |_, _| {});
                            tr("Das Bildschirmfoto geht ans Telefon.")
                        }
                        Err(_) => tr("StarSync konnte nicht gestartet werden."),
                    }
                    .to_owned(),
                );
                self.refresh(rt);
            }
            ("delete", Some(path)) => {
                self.busy = true;
                self.refresh(rt);
                self.job(rt, move || {
                    let trash = Trash::new(&BaseDirs::from_process());
                    Event::Trashed(trash.trash(&path).is_ok())
                });
            }
            _ => {}
        }
    }

    /// The file on the clipboard, for file managers and for programs that
    /// take a path. The picture itself is put there by the compositor.
    fn copy(&mut self, rt: &mut Runtime, path: &Path) {
        let Some((win, View::Shown(shown))) = &self.window else {
            return;
        };
        let (Some(app), Some(uri)) = (rt.ui(*win), path_to_uri(path)) else {
            return;
        };
        app.with_widget::<ImageCanvas, _>(shown.canvas, |_, cx| {
            cx.set_clipboard_data(
                Copied::text(path.to_string_lossy()).with(URI_LIST_MIME, format!("{uri}\r\n")),
            );
        });
        self.message = Some(tr("Die Datei liegt in der Zwischenablage.").to_owned());
        self.refresh(rt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_kit::event::KeyEvent;

    #[test]
    fn keys_of_the_window_with_the_picture() {
        let keys = shortcuts();
        for (k, command) in [(Keysym::ESCAPE, "close"), (Keysym::DELETE, "delete")] {
            assert_eq!(
                keys.command(&KeyEvent::press(k, Modifiers::NONE)),
                Some(command)
            );
        }
        for (k, command) in [('n', "new"), ('c', "copy"), ('s', "save"), ('o', "open")] {
            assert_eq!(
                keys.command(&KeyEvent::press(Keysym(k as u32), Modifiers::CTRL)),
                Some(command)
            );
        }
        // Every key leads to a button or closes.
        for command in ["new", "copy", "save", "open", "delete"] {
            assert!(TOOLS.iter().any(|t| t.0 == command), "{command}");
        }
    }
}
