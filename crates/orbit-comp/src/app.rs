// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Command line, logging and the main loop.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_server::Display;
use tracing::{error, info, warn};
use tracing_subscriber::prelude::*;
use tracing_subscriber::EnvFilter;

use crate::backend::{self, Backend};
use crate::state::Comp;
use crate::{config, migrate, settings, watch};

const USAGE: &str = "\
Usage: orbit-comp [options]

  --headless              Render offscreen instead of on a screen
  --size WxH              Size of the headless output (default 1920x1080)
  --scale S               Scale of the headless output (default 1)
  --software              Use the Pixman software renderer
  --outputs N             Number of headless outputs side by side (default 1)
  --screenshot FILE       Headless: write a PNG after the delay and exit;
                          further outputs go to FILE-<output>.png
  --screenshot-delay MS   Delay before the screenshot (default 1500)
  --greeter               Run only orbit-auth, without desktop shortcuts or IPC
  --spawn COMMAND         Start a program once the compositor runs (repeatable)
  --config FILE           Use this file instead of compositor.toml
  --idle-minute-ms MS     Length of one minute of the idle times (tests)
  -h, --help              Show this help";

struct Args {
    greeter: bool,
    headless: bool,
    size: (i32, i32),
    scale: f64,
    software: bool,
    screenshot: Option<PathBuf>,
    delay: Duration,
    spawn: Vec<String>,
    config: Option<PathBuf>,
    outputs: u8,
    idle_minute: Duration,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        greeter: false,
        headless: false,
        size: (1920, 1080),
        scale: 1.0,
        software: false,
        screenshot: None,
        delay: Duration::from_millis(1500),
        spawn: Vec::new(),
        config: None,
        outputs: 1,
        idle_minute: Duration::from_secs(60),
    };
    let mut it = orbit_cli::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--greeter" => args.greeter = true,
            "--headless" => args.headless = true,
            "--software" => args.software = true,
            "--size" => {
                let v = value("--size")?;
                let (w, h) = v.split_once('x').ok_or("--size wants WxH")?;
                let w: i32 = w.parse().map_err(|_| "bad width")?;
                let h: i32 = h.parse().map_err(|_| "bad height")?;
                if !(64..=16384).contains(&w) || !(64..=16384).contains(&h) {
                    return Err("--size out of range".into());
                }
                args.size = (w, h);
            }
            "--scale" => {
                let s: f64 = value("--scale")?.parse().map_err(|_| "bad scale")?;
                if !(0.5..=4.0).contains(&s) {
                    return Err("--scale must be between 0.5 and 4".into());
                }
                args.scale = s;
            }
            "--screenshot" => args.screenshot = Some(PathBuf::from(value("--screenshot")?)),
            "--screenshot-delay" => {
                let ms: u64 = value("--screenshot-delay")?
                    .parse()
                    .map_err(|_| "bad delay")?;
                args.delay = Duration::from_millis(ms);
            }
            "--spawn" => args.spawn.push(value("--spawn")?),
            "--outputs" => {
                let n: u8 = value("--outputs")?
                    .parse()
                    .map_err(|_| "bad output count")?;
                if !(1..=4).contains(&n) {
                    return Err("--outputs must be between 1 and 4".into());
                }
                args.outputs = n;
            }
            "--config" => args.config = Some(PathBuf::from(value("--config")?)),
            "--idle-minute-ms" => {
                let ms: u64 = value("--idle-minute-ms")?
                    .parse()
                    .map_err(|_| "bad idle minute")?;
                if ms == 0 {
                    return Err("--idle-minute-ms must be positive".into());
                }
                args.idle_minute = Duration::from_millis(ms);
            }
            "-h" | "--help" => {
                orbit_cli::say(USAGE);
                return Ok(None);
            }
            other => return Err(format!("unknown option '{other}'\n\n{USAGE}")),
        }
    }
    if args.screenshot.is_some() && !args.headless {
        return Err("--screenshot needs --headless; use orbitctl screenshot otherwise".into());
    }
    Ok(Some(args))
}

fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let journal = std::env::var_os("JOURNAL_STREAM")
        .is_some()
        .then(|| tracing_journald::layer().ok())
        .flatten();
    match journal {
        Some(layer) => tracing_subscriber::registry()
            .with(filter)
            .with(layer)
            .init(),
        None => tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr())),
            )
            .init(),
    }
}

/// Entry point of the `orbit-comp` binary.
pub fn main() -> ExitCode {
    let start = Instant::now();
    let args = match parse_args() {
        Ok(Some(a)) => a,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("orbit-comp: {e}");
            return ExitCode::FAILURE;
        }
    };
    init_logging();
    match run(args, start) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            error!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Settings of the desktop used last, prepared by `orbit-greeterd` for the
/// login screen.
const LAST_LOOK: &str = "/var/lib/orbit-greeterd";

/// Makes the look of that desktop the one of the login screen. Its other
/// programs read it from the settings as well.
fn take_look(from: &Path, store: &orbit_settings::Store) {
    use orbit_settings::DesktopSettings;
    if !from.join("desktop.toml").is_file() {
        return;
    }
    let last = orbit_settings::Store::new(from)
        .load::<DesktopSettings>()
        .value;
    let taken = store.update::<DesktopSettings>(|d| {
        d.appearance = last.appearance;
        d.accessibility = last.accessibility;
    });
    if let Err(e) = taken {
        warn!("the login screen keeps its look: {e}");
    }
}

fn run(mut args: Args, start: Instant) -> Result<(), String> {
    // Older greeter.toml files used --spawn before a dedicated mode existed.
    if std::env::var_os("ORBIT_GREETER_SOCKET").is_some()
        && (args.spawn == ["orbit-greeter"] || args.spawn == ["orbit-auth"])
    {
        args.greeter = true;
        args.spawn.clear();
    }
    if args.greeter && !args.spawn.is_empty() {
        return Err("--greeter cannot be combined with --spawn".into());
    }
    let config_path = args
        .config
        .clone()
        .or_else(|| config::config_dir().map(|d| d.join("compositor.toml")));
    // Only the user's own file is migrated in place; a file given with
    // --config (tests, other tools) keeps its old sections in effect.
    let own_file = args.config.is_none();
    let store = orbit_settings::Store::from_env();
    if let (true, Some(path)) = (own_file, &config_path) {
        if !args.greeter {
            if let Err(e) = store.snapshot() {
                warn!("settings backup: {e}");
            }
        }
        match migrate::migrate_file(path, &store) {
            Ok(notes) => notes.iter().for_each(|n| info!("config: {n}")),
            Err(e) => warn!("config: {e}"),
        }
    }
    if args.greeter {
        take_look(Path::new(LAST_LOOK), &store);
    }
    let settings = settings::Settings::load(store);
    let (mut cfg, warnings) = match &config_path {
        Some(p) => config::load(p, own_file),
        None => (config::Config::default(), Vec::new()),
    };
    for w in &warnings {
        warn!("config: {w}");
    }
    if args.greeter {
        let screens = Path::new(LAST_LOOK).join("compositor.toml");
        if let Ok(text) = std::fs::read_to_string(screens) {
            let outputs = config::parse(&text).0.outputs;
            outputs.into_iter().for_each(|o| cfg.set_output(o));
        }
    }

    let mut event_loop: EventLoop<'static, Comp> =
        EventLoop::try_new().map_err(|e| format!("event loop: {e}"))?;
    let display: Display<Comp> = Display::new().map_err(|e| format!("Wayland display: {e}"))?;

    let (backend, finish_udev) = if args.headless {
        (
            Backend::Headless(Box::new(backend::headless::HeadlessData::new(
                args.software,
            ))),
            None,
        )
    } else {
        let (backend, finish) = backend::udev::init(&mut event_loop)?;
        (backend, Some(finish))
    };

    let mut comp = Comp::new(
        display,
        event_loop.handle(),
        event_loop.get_signal(),
        backend,
        crate::state::Setup {
            greeter: args.greeter,
            idle_minute: args.idle_minute,
            config: cfg,
            config_path: config_path.clone(),
            settings,
        },
        start,
    )?;
    comp.migrate_config = own_file;
    settings::Settings::watch(&event_loop.handle(), &mut comp);

    if let Some(path) = &config_path {
        watch::watch_config(&event_loop.handle(), path);
    }

    comp.arm_idle_timer();
    match finish_udev {
        Some(finish) => {
            finish(&mut comp)?;
            // Tests and screenshots run without logind.
            if !args.greeter {
                crate::logind::start(&mut comp);
            }
        }
        None => {
            for n in 1..=args.outputs {
                backend::headless::init(&mut comp, n, args.size, args.scale);
            }
        }
    }

    comp.follow_rotation();
    comp.follow_touchpad();
    comp.follow_night();
    comp.follow_access(&orbit_settings::access::Access::default());
    comp.tell_toolkits();

    if args.greeter {
        comp.spawn(&["orbit-auth".into()])?;
    }
    for command in &args.spawn {
        let action = format!("spawn {command}")
            .parse::<orbit_ipc::Action>()
            .map_err(|e| format!("--spawn '{command}': {e}"))?;
        if let Err(e) = comp.run_action(&action) {
            warn!("{e}");
        }
    }

    if let Some(path) = args.screenshot.clone() {
        backend::headless::after(&mut comp, args.delay, move |comp| {
            for (i, o) in comp.outputs().into_iter().enumerate() {
                let file = if i == 0 {
                    path.clone()
                } else {
                    let stem = path.with_extension("");
                    PathBuf::from(format!("{}-{}.png", stem.display(), o.name()))
                };
                if let Err(e) = backend::screenshot(comp, &o, &file, false) {
                    error!("screenshot failed: {e}");
                }
            }
            comp.signal.stop();
        });
    }

    info!(
        socket = %comp.socket_name,
        startup_ms = start.elapsed().as_millis() as u64,
        "compositor running"
    );
    event_loop
        .run(None, &mut comp, |comp| {
            comp.space.refresh();
            comp.popups.cleanup();
            comp.refresh_pointer_focus();
            let _ = comp.dh.flush_clients();
        })
        .map_err(|e| format!("event loop failed: {e}"))?;
    info!("compositor stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_settings::{DesktopSettings, Store, ThemeChoice};

    #[test]
    fn the_login_screen_takes_the_last_look() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let (from, own) = (dir.path().join("last"), Store::new(dir.path().join("own")));
        take_look(&from, &own);
        assert!(!own.path::<DesktopSettings>().exists());
        let last = Store::new(&from);
        let saved = last.update::<DesktopSettings>(|d| {
            d.appearance.theme = ThemeChoice::Oled;
            d.accessibility.zoom = 2.0;
        });
        assert!(saved.is_ok());
        take_look(&from, &own);
        let now = own.load::<DesktopSettings>().value;
        assert_eq!(now.appearance.theme, ThemeChoice::Oled);
        assert_eq!(now.accessibility.zoom, 2.0);
    }
}
