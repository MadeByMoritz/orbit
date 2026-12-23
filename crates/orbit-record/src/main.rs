// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-record`: records a screen, a window or an area as a video.
//!
//! It runs until it is told to end: by `orbit-record --stop`, by the sign
//! for sharing in the bar, by a signal, or because its window closed. Then
//! it finishes the file and tells in a notification where it is.

use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use orbit_i18n::tr;
use orbit_ipc::client::Client;
use orbit_ipc::{Event, Request, StateData};
use orbit_notes::{Note, Notifier};
use orbit_record::{
    crop, directory, extension, file_path, video_size, Area, BadArgs, Plan, Recording, Task, What,
    SOUND, VIDEO,
};
use orbit_screencast::Source;
use orbit_xdg::{launch_entry, AppIndex, BaseDirs, LaunchOptions, MimeApps, MimeDb};

/// Set by a signal: finish the file and end.
static STOP: AtomicBool = AtomicBool::new(false);

/// An encoder that cannot work says so within this time.
const TRIED: Duration = Duration::from_millis(2500);
/// The file is finished within this time after the last picture.
const FINISHED: Duration = Duration::from_secs(8);
/// How long the buttons of the notification are waited for.
const ANSWERED: Duration = Duration::from_secs(14);
/// Choosing an area may take this long.
const CHOSEN: Duration = Duration::from_secs(180);
/// The window of StarSync, which also sends files to the phone.
const STARSYNC: &str = "/usr/bin/starsync";

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn follow_signals() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only stores into an atomic, which is allowed
        // in a signal handler; it has the signature `signal` expects.
        unsafe {
            libc::signal(
                signal,
                on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t,
            );
        }
    }
}

/// Local date and time as (year, month, day, hour, minute, second).
fn local_now() -> (i32, u32, u32, u32, u32, u32) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    // SAFETY: `tm` is plain old data that localtime_r fills completely; both
    // pointers are valid for the call. localtime_r is the thread-safe form.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return (1970, 1, 1, 0, 0, 0);
        }
        tm
    };
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_sec as u32,
    )
}

/// The file that tells that a recording runs: locked by the recorder, with
/// its process and its video in it.
fn mark_path(base: &BaseDirs) -> Option<PathBuf> {
    Some(base.runtime_dir.as_ref()?.join("orbit-record.lock"))
}

/// The recorder that runs, if one does: its process and its video.
fn running(base: &BaseDirs) -> Option<(i32, String)> {
    let mut file = File::open(mark_path(base)?).ok()?;
    if file.try_lock().is_ok() {
        // Nobody holds it: what it says is from a recorder that is gone.
        return None;
    }
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    let (pid, video) = text.split_once('\n')?;
    Some((pid.trim().parse().ok()?, video.trim().to_owned()))
}

/// Tells the running recorder to finish.
fn stop(base: &BaseDirs) -> bool {
    let Some((pid, _)) = running(base) else {
        return false;
    };
    // SAFETY: a signal to a process; the lock held on the mark says it is
    // the recorder that wrote this number.
    unsafe { libc::kill(pid, libc::SIGINT) == 0 }
}

fn connect() -> Result<Client, String> {
    let gone = || tr("Der Desktop antwortet nicht.").to_owned();
    let path = orbit_ipc::socket_path().ok_or_else(gone)?;
    Client::connect(&path).map_err(|_| gone())
}

fn ask(client: &mut Client, request: &Request) -> Result<Option<serde_json::Value>, String> {
    let answer = client.request(request).map_err(|e| e.to_string())?;
    if answer.ok {
        Ok(answer.data)
    } else {
        Err(answer.error.unwrap_or_else(|| "refused".into()))
    }
}

fn state(client: &mut Client) -> Result<StateData, String> {
    let data = ask(client, &Request::State)?.ok_or("no state")?;
    serde_json::from_value(data).map_err(|e| e.to_string())
}

/// Lets the user drag an area. `None` when the choice was left.
fn choose_area() -> Result<Option<Area>, String> {
    let mut events = connect()?;
    ask(&mut events, &Request::Subscribe)?;
    ask(
        &mut connect()?,
        &Request::Action {
            action: "select-area".into(),
        },
    )?;
    let (tell, told) = mpsc::channel();
    std::thread::Builder::new()
        .name("area".into())
        .spawn(move || {
            while let Ok(event) = events.next_event() {
                let chosen = match event {
                    Event::AreaChosen {
                        output,
                        x,
                        y,
                        width,
                        height,
                    } => Some(Area {
                        output,
                        x,
                        y,
                        width,
                        height,
                    }),
                    Event::ScreenshotCancelled => None,
                    _ => continue,
                };
                let _ = tell.send(chosen);
                return;
            }
        })
        .map_err(|e| e.to_string())?;
    told.recv_timeout(CHOSEN)
        .map_err(|_| tr("Es wurde kein Bereich gewählt.").to_owned())
}

/// What is recorded, as PipeWire is asked for it, and the area of it.
enum Target {
    Whole(Source),
    Part(Source, Area),
    /// The choice of an area was left.
    Left,
}

fn target(what: &What, client: &mut Client) -> Result<Target, String> {
    Ok(match what {
        What::Screen(Some(name)) => Target::Whole(Source::Screen(name.clone())),
        What::Screen(None) => {
            let state = state(client)?;
            // The screen of the active window, else the first one.
            let name = state
                .windows
                .iter()
                .find(|w| Some(w.id) == state.focused)
                .map(|w| w.output.clone())
                .or_else(|| state.outputs.first().map(|o| o.name.clone()))
                .ok_or_else(|| tr("Es ist kein Bildschirm da.").to_owned())?;
            Target::Whole(Source::Screen(name))
        }
        What::Window(Some(id)) => Target::Whole(Source::Window(*id)),
        What::Window(None) => {
            let id = state(client)?
                .focused
                .ok_or_else(|| tr("Es gibt kein aktives Fenster zum Aufnehmen.").to_owned())?;
            Target::Whole(Source::Window(id))
        }
        What::Area(Some(area)) => Target::Part(Source::Screen(area.output.clone()), area.clone()),
        What::Area(None) => match choose_area()? {
            Some(area) => Target::Part(Source::Screen(area.output.clone()), area),
            None => Target::Left,
        },
    })
}

fn installed(element: &str) -> bool {
    gst::ElementFactory::find(element).is_some()
}

/// A running pipeline; dropping it ends it.
struct Running(gst::Pipeline);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

impl Running {
    /// Starts the pipeline of `plan` and watches it for a moment: an
    /// encoder that cannot work (no such chip, no such size) says so now.
    fn start(plan: &Plan) -> Result<Self, String> {
        let text = plan.describe();
        tracing::debug!(pipeline = text, "starting");
        let pipeline = gst::parse::launch(&text)
            .map_err(|e| e.to_string())?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "not a pipeline".to_owned())?;
        // One clock for picture and sound. Left to itself the pipeline
        // takes the clock of the sound source, which the pictures from
        // PipeWire do not follow: the video then has a few pictures and a
        // length of days.
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        let me = Self(pipeline);
        me.0.set_state(gst::State::Playing)
            .map_err(|e| me.error(Duration::ZERO).unwrap_or_else(|| e.to_string()))?;
        match me.error(TRIED) {
            Some(e) => Err(e),
            None => Ok(me),
        }
    }

    /// What went wrong within `wait`, if something did.
    fn error(&self, wait: Duration) -> Option<String> {
        let bus = self.0.bus()?;
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let message = bus.timed_pop_filtered(
                gst::ClockTime::from_mseconds(left.as_millis() as u64),
                &[gst::MessageType::Error],
            )?;
            if let gst::MessageView::Error(e) = message.view() {
                return Some(format!("{}: {}", e.error(), e.debug().unwrap_or_default()));
            }
        }
    }

    /// Ends the recording so that the file is whole. First the sources are
    /// asked to end; if they do not answer (their stream may be gone), the
    /// end is told to the file directly. Nothing here waits without a
    /// limit: a part of the pipeline that hangs must not keep the video.
    fn finish(self) -> bool {
        // Taken down below, within a limit; not once more when dropped.
        let me = std::mem::ManuallyDrop::new(self);
        let pipeline = &me.0;
        let Some(bus) = pipeline.bus() else {
            return false;
        };
        let ended = |wait: Duration| {
            bus.timed_pop_filtered(
                gst::ClockTime::from_mseconds(wait.as_millis() as u64),
                &[gst::MessageType::Eos],
            )
            .is_some()
        };
        let aside = |what: &'static str, f: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new()
                .name(what.into())
                .spawn(f)
                .map(drop)
                .unwrap_or_else(|e| tracing::warn!("{what}: {e}"));
        };
        tracing::debug!("asking the sources to end");
        let sources = pipeline.clone();
        aside(
            "end",
            Box::new(move || {
                sources.send_event(gst::event::Eos::new());
            }),
        );
        let mut whole = ended(FINISHED / 2);
        if !whole {
            tracing::debug!("telling the file to end");
            if let Some(mux) = pipeline.by_name("mux") {
                aside(
                    "end-file",
                    Box::new(move || {
                        for pad in mux.sink_pads() {
                            pad.send_event(gst::event::Eos::new());
                        }
                    }),
                );
            }
            whole = ended(FINISHED);
        }
        tracing::debug!(whole, "the file is finished");
        let (tell, told) = mpsc::channel();
        let down = pipeline.clone();
        aside(
            "down",
            Box::new(move || {
                let _ = down.set_state(gst::State::Null);
                let _ = tell.send(());
            }),
        );
        if told.recv_timeout(FINISHED / 2).is_err() {
            tracing::warn!("the pipeline does not come down; leaving it");
        }
        whole
    }
}

/// The plan with the first video encoder of this computer that works.
fn start(mut plan: Plan, base: &BaseDirs, sound: bool) -> Result<(Running, Plan), String> {
    let dir = directory(base);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let time = local_now();
    let mut last = None;
    for video in VIDEO.into_iter().filter(|v| installed(v)) {
        plan.video = video;
        plan.sound_encoder = if !sound {
            None
        } else if extension(video) == "webm" {
            installed("opusenc").then_some("opusenc")
        } else {
            SOUND.into_iter().find(|s| installed(s))
        };
        plan.file = file_path(&dir, time, extension(video));
        match Running::start(&plan) {
            Ok(running) => return Ok((running, plan)),
            Err(e) => {
                tracing::warn!(encoder = video, error = %e, "this encoder does not work here");
                let _ = std::fs::remove_file(&plan.file);
                last = Some(e);
            }
        }
    }
    Err(match last {
        Some(reason) => orbit_i18n::tr!(
            "Kein Kodierer für Videos hat auf diesem Rechner funktioniert ({reason}).",
            reason = reason
        ),
        None => tr("Auf diesem Rechner ist kein Kodierer für Videos installiert.").to_owned(),
    })
}

/// Starts the default application for a file of type `mime` with `path`.
fn open_with_default(path: &Path, mime: &str) -> Result<(), String> {
    let base = BaseDirs::from_process();
    let env = orbit_settings::language::environment(&orbit_settings::Store::from_base(&base));
    let apps = AppIndex::load(&base, &env);
    let assoc = MimeApps::load(&base, &env);
    let db = MimeDb::load(&base);
    let entry = assoc
        .default_app(mime, &db, &apps)
        .ok_or_else(|| format!("no application for {mime}"))?;
    launch_entry(
        entry,
        None,
        &[path.to_string_lossy().into_owned()],
        &LaunchOptions::default(),
        &env,
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn length(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// Tells where the video is and does what the user then asks for.
fn tell_saved(file: &Path, seconds: u64) {
    let Ok(notifier) = Notifier::connect() else {
        return;
    };
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut actions = vec![("play", tr("Abspielen")), ("folder", tr("Ordner zeigen"))];
    if Path::new(STARSYNC).exists() {
        actions.push(("phone", tr("Ans Telefon")));
    }
    let (tell, told) = mpsc::channel();
    let closed = tell.clone();
    let _ = notifier.on_action(move |id, key| tell.send((id, Some(key))).is_ok());
    let _ = notifier.on_closed(move |id| closed.send((id, None)).is_ok());
    let body = format!(
        "{name}\n{}",
        orbit_i18n::tr!("Dauer {length}", length = length(seconds))
    );
    let shown = notifier.show(&Note {
        icon: "video-x-generic",
        title: tr("Bildschirmaufnahme gespeichert"),
        body: &body,
        actions: &actions,
    });
    let end = Instant::now() + ANSWERED;
    while let Ok((id, key)) = told.recv_timeout(end.saturating_duration_since(Instant::now())) {
        if id != shown {
            continue;
        }
        let done = match key.as_deref() {
            Some("play" | "default") => {
                let mime = if file.extension().is_some_and(|e| e == "webm") {
                    "video/webm"
                } else {
                    "video/mp4"
                };
                open_with_default(file, mime)
            }
            Some("folder") => {
                open_with_default(file.parent().unwrap_or(Path::new("/")), "inode/directory")
            }
            Some("phone") => std::process::Command::new(STARSYNC)
                .arg("--send")
                .arg(file)
                .stdin(std::process::Stdio::null())
                .spawn()
                .map(drop)
                .map_err(|e| e.to_string()),
            _ => Ok(()),
        };
        if let Err(e) = done {
            tracing::warn!("{e}");
        }
        return;
    }
}

fn tell_failed(why: &str) {
    eprintln!("orbit-record: {why}");
    if let Ok(notifier) = Notifier::connect() {
        notifier.show(&Note {
            icon: "dialog-error",
            title: tr("Die Bildschirmaufnahme ist nicht gelungen"),
            body: why,
            actions: &[],
        });
    }
}

fn record(recording: &Recording, base: &BaseDirs) -> Result<ExitCode, String> {
    let mark = mark_path(base).ok_or("no runtime directory")?;
    let mut mark_file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&mark)
        .map_err(|e| format!("{}: {e}", mark.display()))?;
    if mark_file.try_lock().is_err() {
        return Err(tr("Es läuft schon eine Aufnahme.").to_owned());
    }
    gst::init().map_err(|e| e.to_string())?;
    let mut compositor = connect()?;
    let (source, area) = match target(&recording.what, &mut compositor)? {
        Target::Whole(source) => (source, None),
        Target::Part(source, area) => (source, Some(area)),
        Target::Left => return Ok(ExitCode::from(1)),
    };
    // The screens stay on while this connection is open.
    ask(&mut compositor, &Request::Present { desktop: false })?;
    let gone = Arc::new(AtomicBool::new(false));
    let ended = Arc::clone(&gone);
    let cast = orbit_screencast::start(source, recording.pointer, move || {
        ended.store(true, Ordering::Relaxed);
    })?;
    let stream = (cast.info.width, cast.info.height);
    let cut = match &area {
        Some(area) => {
            let screens = state(&mut compositor)?.outputs;
            let screen = screens
                .iter()
                .find(|o| o.name == area.output)
                .ok_or_else(|| tr("Der Bildschirm ist nicht mehr da.").to_owned())?;
            Some(
                crop(area, (screen.width, screen.height), stream)
                    .ok_or_else(|| tr("Der Bereich liegt nicht auf dem Bildschirm.").to_owned())?,
            )
        }
        None => None,
    };
    let picture = cut.map_or(stream, |c| {
        (stream.0 - c.left - c.right, stream.1 - c.top - c.bottom)
    });
    let plan = Plan {
        node: cast.info.node,
        crop: cut,
        size: video_size(picture),
        video: VIDEO[0],
        sound_encoder: None,
        sound: recording.sound,
        microphone: recording.microphone,
        file: PathBuf::new(),
    };
    let wants_sound = recording.sound || recording.microphone;
    let (running, plan) = start(plan, base, wants_sound)?;
    // An encoder is watched for a moment before it is trusted; the video
    // runs since then.
    let began = Instant::now() - TRIED;
    let _ = mark_file.set_len(0);
    let _ = mark_file.rewind();
    let _ = write!(
        mark_file,
        "{}\n{}\n",
        std::process::id(),
        plan.file.display()
    );
    let _ = mark_file.flush();
    tracing::info!(file = %plan.file.display(), encoder = plan.video, "recording");

    let mut failed = None;
    while !STOP.load(Ordering::Relaxed) && !gone.load(Ordering::Relaxed) {
        if let Some(e) = running.error(Duration::from_millis(150)) {
            failed = Some(e);
            break;
        }
    }
    let seconds = began.elapsed().as_secs();
    tracing::debug!(
        stopped = STOP.load(Ordering::Relaxed),
        gone = gone.load(Ordering::Relaxed),
        "ending"
    );
    let whole = running.finish();
    tracing::debug!("the pipeline is down");
    drop(cast);
    drop(compositor);
    let _ = mark_file.set_len(0);
    drop(mark_file);
    let size = std::fs::metadata(&plan.file).map(|m| m.len()).unwrap_or(0);
    if size == 0 || !whole {
        if size == 0 {
            let _ = std::fs::remove_file(&plan.file);
        }
        return Err(match failed {
            Some(reason) => orbit_i18n::tr!(
                "Das Video ließ sich nicht fertigstellen ({reason}).",
                reason = reason
            ),
            None => tr("Das Video ließ sich nicht fertigstellen.").to_owned(),
        });
    }
    if let Some(e) = failed {
        // A stream that was taken away (the sign in the bar, a window that
        // closed) shows as an error of its source just before it is told.
        std::thread::sleep(Duration::from_millis(300));
        if gone.load(Ordering::Relaxed) {
            tracing::debug!("the stream ended: {e}");
        } else {
            tracing::warn!("ended early: {e}");
        }
    }
    println!("{}", plan.file.display());
    tell_saved(&plan.file, seconds);
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    orbit_cli::standard!(
        "[--screen [<name>] | --window [<id>] | --area [<name>:<x>,<y>,<w>x<h>]] [--sound] [--microphone] [--no-pointer]",
        "--toggle [...]",
        "--stop | --status",
    );
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
    orbit_i18n::add_catalog(orbit_record::CATALOG_EN);
    let base = BaseDirs::from_process();
    orbit_settings::language::apply(&orbit_settings::Store::from_base(&base));
    let given: Vec<String> = orbit_cli::args().skip(1).collect();
    let task = match Task::parse(&given) {
        Ok(task) => task,
        Err(BadArgs(arg)) => {
            eprintln!("orbit-record: {}: {arg}", tr("unbekanntes Argument"));
            return ExitCode::from(2);
        }
    };
    let recording = match task {
        Task::Status => {
            return match running(&base) {
                Some((_, video)) => {
                    println!("{video}");
                    ExitCode::SUCCESS
                }
                None => ExitCode::from(1),
            }
        }
        Task::Stop => {
            return if stop(&base) {
                ExitCode::SUCCESS
            } else {
                eprintln!("orbit-record: {}", tr("Es läuft keine Aufnahme."));
                ExitCode::from(1)
            }
        }
        Task::Toggle(_) if stop(&base) => return ExitCode::SUCCESS,
        Task::Toggle(recording) | Task::Record(recording) => recording,
    };
    follow_signals();
    match record(&recording, &base) {
        Ok(code) => code,
        Err(e) => {
            tell_failed(&e);
            ExitCode::FAILURE
        }
    }
}
