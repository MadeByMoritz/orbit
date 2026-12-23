// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-cast`: finds wireless displays and shows a screen or a window
//! on one of them. The panel runs it and reads its reports, one JSON object
//! per line; closing its input ends it.
//!
//! ```text
//! orbit-cast find
//! orbit-cast show ADDRESS screen:eDP-1 | window:12 | extend [--name NAME] [--sound]
//! ```

mod connection;
mod media;
mod run;
mod speaker;

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use connection::Failure;
use orbit_cast::control::Error;
use orbit_cast::direct::Radio;
use orbit_cast::mdns;
use orbit_screencast::Source;
use run::{Picture, Plan};
use serde_json::{json, Value};
use tracing_subscriber::EnvFilter;

const USAGE: &str =
    "usage: orbit-cast find | show ADDRESS screen:NAME|window:ID|extend [--name NAME] [--sound]";
/// As long as the list in the panel is open.
const SEARCH: Duration = Duration::from_secs(120);
/// A run before this one is done by then.
/// The search on the air ends by itself after a while.
const ASK_AGAIN: Duration = Duration::from_secs(20);
const TURN: Duration = Duration::from_secs(12);
/// The streams get this long to end before the program leaves anyway.
const CLEANING: Duration = Duration::from_secs(2);

fn say(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

/// True once the other side closed our input, which means: stop.
fn watch_input() -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let told = Arc::clone(&stop);
    let spawned = std::thread::Builder::new()
        .name("cast-input".into())
        .spawn(move || {
            let mut buf = [0u8; 64];
            let mut input = std::io::stdin().lock();
            while input.read(&mut buf).is_ok_and(|n| n > 0) {}
            told.store(true, Ordering::Relaxed);
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "ends only with the display");
    }
    stop
}

fn find() -> Result<(), String> {
    let stop = watch_input();
    let end = Instant::now() + SEARCH;
    let nearby = find_nearby(end, &stop);
    let mut known = Vec::new();
    while Instant::now() < end && !stop.load(Ordering::Relaxed) {
        mdns::search(Duration::from_secs(3), |d| {
            if d.video && !known.contains(&d.id) {
                say(&json!({"found": {
                    "id": d.id, "name": d.name, "model": d.model,
                    "address": Address::of(&d).to_string(),
                }}));
                known.push(d.id);
            }
            !stop.load(Ordering::Relaxed)
        })
        .map_err(|e| e.to_string())?;
    }
    if let Some(nearby) = nearby {
        let _ = nearby.join();
    }
    Ok(())
}

/// Displays on the air, next to the search in the network.
fn find_nearby(end: Instant, stop: &Arc<AtomicBool>) -> Option<std::thread::JoinHandle<()>> {
    let stop = Arc::clone(stop);
    std::thread::Builder::new()
        .name("cast-nearby".into())
        .spawn(move || {
            let Some(radio) = Radio::open() else {
                tracing::info!("no Wi-Fi Direct here");
                return;
            };
            let mut known = Vec::new();
            let mut asked: Option<Instant> = None;
            while Instant::now() < end && !stop.load(Ordering::Relaxed) {
                if asked.is_none_or(|a| a.elapsed() > ASK_AGAIN) {
                    asked = Some(Instant::now());
                    if let Err(e) = radio.look() {
                        tracing::info!(error = %e, "no search on the air");
                        return;
                    }
                }
                for (_, d) in radio.displays().unwrap_or_default() {
                    if !known.contains(&d.address) {
                        let address = Address::Direct(d.address.clone());
                        say(&json!({"found": {
                            "id": address.to_string(), "name": d.name, "model": d.model,
                            "address": address.to_string(),
                        }}));
                        known.push(d.address);
                    }
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            radio.rest();
        })
        .ok()
}

/// Where a display is and how it is spoken to: `cast:IP:PORT` or
/// `miracast:IP:PORT`, or `direct:` and the address of its radio. The panel gets it
/// from us and only hands it back.
#[derive(Debug, Clone, PartialEq)]
enum Address {
    Cast(SocketAddr),
    Miracast(SocketAddr),
    /// Over Wi-Fi Direct, by the address of its radio.
    Direct(String),
}

impl Address {
    fn of(d: &mdns::Display) -> Self {
        match d.way {
            mdns::Way::Cast => Address::Cast(d.address),
            mdns::Way::Miracast => Address::Miracast(d.address),
        }
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Address::Cast(a) => write!(f, "cast:{a}"),
            Address::Miracast(a) => write!(f, "miracast:{a}"),
            Address::Direct(a) => write!(f, "direct:{a}"),
        }
    }
}

impl std::str::FromStr for Address {
    type Err = std::net::AddrParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(a) = s.strip_prefix("direct:") {
            return Ok(Address::Direct(a.to_owned()));
        }
        if let Some(a) = s.strip_prefix("miracast:") {
            return a.parse().map(Address::Miracast);
        }
        s.strip_prefix("cast:")
            .unwrap_or(s)
            .parse()
            .map(Address::Cast)
    }
}

fn picture(text: &str) -> Option<Picture> {
    if text == "extend" {
        return Some(Picture::Extend);
    }
    match text.split_once(':')? {
        ("screen", name) if !name.is_empty() => Some(Picture::Of(Source::Screen(name.to_owned()))),
        ("window", id) => id.parse().ok().map(|id| Picture::Of(Source::Window(id))),
        _ => None,
    }
}

/// The reason as a word for the panel, which has the sentences.
fn word(e: &Error) -> &'static str {
    match e {
        Error::Unreachable(_) | Error::Timeout => "unreachable",
        Error::Unsupported => "unsupported",
        Error::Refused(_) => "refused",
        Error::Lost(_) => "lost",
    }
}

enum End {
    Asked,
    /// Ended on the display.
    There,
    /// The window closed or somebody stopped the sharing here.
    Here,
    Failed(Error),
    Broken(String),
}

/// One picture at a time: a run that is just ending would otherwise end the
/// receiver the next one has started.
fn wait_for_turn() -> Option<std::fs::File> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(std::path::Path::new(&dir).join("orbit-cast.lock"))
        .ok()?;
    let end = Instant::now() + TURN;
    while file.try_lock().is_err() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    Some(file)
}

fn show(address: &Address, what: Picture, name: &str, sound: bool) -> Result<End, String> {
    let stop = watch_input();
    let _turn = wait_for_turn();
    gstreamer::init().map_err(|e| e.to_string())?;
    let encoders = media::encoders();
    if encoders.is_empty() {
        return Err("no encoder installed".into());
    }
    if stop.load(Ordering::Relaxed) {
        return Ok(End::Asked);
    }
    say(&json!({"state": "connecting"}));
    let connected = match address {
        Address::Cast(a) => connection::cast(*a, &encoders, sound),
        Address::Miracast(a) => connection::miracast(*a, &encoders, sound, &stop),
        Address::Direct(a) => connection::direct(a, &encoders, sound, &stop),
    };
    let (mut connection, way) = match connected {
        Ok(x) => x,
        Err(_) if stop.load(Ordering::Relaxed) => return Ok(End::Asked),
        Err(Failure::Display(e)) => return Ok(End::Failed(e)),
        Err(Failure::Here(e)) => return Err(e),
    };
    let gone = Arc::new(AtomicBool::new(false));
    let plan = Plan {
        way,
        encoders,
        what,
        name: name.to_owned(),
        sound,
    };
    let (told, over) = run::start(plan, Arc::clone(&gone))?;
    let end = loop {
        if stop.load(Ordering::Relaxed) {
            break End::Asked;
        }
        if gone.load(Ordering::Relaxed) {
            break End::Here;
        }
        match told.try_recv() {
            Ok(Ok(())) => say(&json!({"state": "showing"})),
            Ok(Err(e)) => break End::Broken(e),
            Err(_) => {}
        }
        match connection.poll() {
            Ok(false) => {}
            Ok(true) => break End::There,
            Err(e) => break End::Failed(e),
        }
    };
    // The display first, so it lets go even if something here does not.
    connection.stop(matches!(end, End::There));
    drop(over);
    let cleaned = Instant::now() + CLEANING;
    while let Ok(r) = told.recv_timeout(cleaned.saturating_duration_since(Instant::now())) {
        if let Err(e) = r {
            tracing::warn!(error = %e, "while ending");
        }
    }
    Ok(end)
}

fn main() -> ExitCode {
    orbit_cli::standard!(
        "find",
        "show ADDRESS screen:NAME|window:ID|extend [--name NAME] [--sound]"
    );
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("ORBIT_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = orbit_cli::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args.as_slice() {
        ["find"] => find().map(|()| None),
        ["show", address, what, rest @ ..] => {
            let (name, rest) = match rest {
                ["--name", name, rest @ ..] => (*name, rest),
                _ => (*address, rest),
            };
            match (address.parse(), picture(what), rest) {
                (Ok(address), Some(what), [] | ["--sound"]) => {
                    show(&address, what, name, !rest.is_empty()).map(Some)
                }
                _ => {
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let reason = match done {
        Ok(None) => return ExitCode::SUCCESS,
        Ok(Some(End::Asked | End::Here)) => "stopped",
        Ok(Some(End::There)) => "display",
        Ok(Some(End::Failed(e))) => {
            tracing::warn!(error = %e, "display");
            word(&e)
        }
        Ok(Some(End::Broken(e))) | Err(e) => {
            tracing::error!(error = %e, "ended");
            "broken"
        }
    };
    say(&json!({"ended": reason}));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_named_by_kind() {
        let screen = Picture::Of(Source::Screen("eDP-1".into()));
        assert_eq!(picture("screen:eDP-1"), Some(screen));
        assert_eq!(picture("window:12"), Some(Picture::Of(Source::Window(12))));
        assert_eq!(picture("extend"), Some(Picture::Extend));
        let there: Result<Address, _> = "miracast:10.0.0.2:7250".parse();
        assert_eq!(
            there.map(|a| a.to_string()).as_deref(),
            Ok("miracast:10.0.0.2:7250")
        );
        let radio: Result<Address, _> = "direct:AA:BB:CC:00:11:22".parse();
        assert_eq!(radio, Ok(Address::Direct("AA:BB:CC:00:11:22".into())));
        assert!("10.0.0.2:8009"
            .parse()
            .is_ok_and(|a| matches!(a, Address::Cast(_))));
        for bad in ["", "screen:", "window:x", "eDP-1"] {
            assert_eq!(picture(bad), None, "{bad}");
        }
    }
}
