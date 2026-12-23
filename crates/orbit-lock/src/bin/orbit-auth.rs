// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-auth`: the graphical login screen.
//!
//! Started by `orbit-greeterd` inside the compositor
//! (`orbit-comp --greeter`) as the unprivileged user
//! `orbit-greeter`. Talks to the daemon over its socket
//! (`ORBIT_GREETER_SOCKET`, or `--socket PATH`): lists the users and
//! sessions, runs the PAM conversation through the daemon and asks it to
//! start the session, power off or reboot. Needs no rights of its own.

use std::cell::RefCell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use orbit_auth::protocol::{Reply, Request, DEFAULT_SOCKET, SOCKET_ENV};
use orbit_i18n::tr;
use orbit_kit::wayland::{self, Repeat, Runtime};
use orbit_lock::flow::{Command, Flow, Mode, User};
use orbit_lock::greeter::{Connection, Replies};
use orbit_lock::screen::{Effect, Spec};
use orbit_lock::ui::{self, Shared, Surface};
use orbit_settings::{DesktopSettings, InputSettings, Store};

const APP_ID: &str = "org.pinkstaros.Greeter";

struct Options {
    socket: PathBuf,
    stats: bool,
}

fn parse(args: impl Iterator<Item = String>, env: Option<String>) -> Result<Options, String> {
    let mut o = Options {
        socket: env
            .filter(|s| !s.is_empty())
            .map_or_else(|| PathBuf::from(DEFAULT_SOCKET), PathBuf::from),
        stats: false,
    };
    let mut args = args.peekable();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--socket" => o.socket = args.next().ok_or(tr("--socket braucht einen Pfad"))?.into(),
            "--stats" => o.stats = true,
            other => return Err(tr!("unbekannte Option {option}", option = other)),
        }
    }
    Ok(o)
}

struct Daemon {
    conn: Connection,
    pending: Acks,
}

#[derive(Default)]
struct Acks(std::collections::VecDeque<Pending>);

#[derive(Debug, PartialEq)]
enum Pending {
    Cancel,
    Power,
}

impl Acks {
    // Cancel is a barrier. Until its acknowledgement even a successful
    // authentication can belong to the previous tile.
    fn consume(&mut self, reply: &Reply) -> Option<Pending> {
        if matches!(reply, Reply::Ok)
            || (matches!(reply, Reply::Failed { .. }) && self.0.front() == Some(&Pending::Power))
        {
            return self.0.pop_front();
        }
        self.0.contains(&Pending::Cancel).then_some(Pending::Cancel)
    }
}

fn read_replies(
    rt: &mut Runtime,
    mut replies: Replies,
    shared: Shared,
    daemon: Rc<RefCell<Daemon>>,
) -> Result<(), wayland::Error> {
    let tx = rt.channel(move |rt, reply: Option<Reply>| {
        let Some(reply) = reply else {
            tracing::error!("the login service closed the connection");
            rt.quit();
            return;
        };
        let consumed = daemon.borrow_mut().pending.consume(&reply);
        if let Some(kind) = consumed {
            if kind == Pending::Power && matches!(reply, Reply::Failed { .. }) {
                ui::with_screen(rt, &shared, |screen, app| screen.power_failed(app));
            }
            return;
        }
        if matches!(reply, Reply::SessionStarting) {
            tracing::info!("session starting");
        }
        if let Reply::AuthFailed { reason, .. } = &reply {
            tracing::info!(?reason, "authentication failed");
        }
        if let Reply::AuthSucceeded { user } = &reply {
            tracing::info!(%user, "authenticated");
        }
        let effects = ui::with_screen(rt, &shared, |screen, app| screen.reply(app, reply))
            .unwrap_or_default();
        for e in effects {
            run_effect(rt, &shared, &daemon, e);
        }
    })?;
    std::thread::Builder::new()
        .name("orbit-greeter-replies".into())
        .spawn(move || loop {
            match replies.receive() {
                Ok(r) => {
                    if !tx.send(Some(r)) {
                        return;
                    }
                }
                Err(e) => {
                    tracing::debug!(error = %e, "reply stream ended");
                    tx.send(None);
                    return;
                }
            }
        })
        .map(|_| ())
        .map_err(|e| wayland::Error::EventLoop(e.to_string()))
}

fn run_effect(rt: &mut Runtime, shared: &Shared, daemon: &Rc<RefCell<Daemon>>, effect: Effect) {
    let session = shared.borrow().screen.session();
    let mut d = daemon.borrow_mut();
    let sent = match effect {
        Effect::Auth(cmd) => {
            if cmd == Command::Cancel {
                d.pending.0.push_back(Pending::Cancel);
            }
            d.conn.command(cmd, session)
        }
        Effect::PowerOff => {
            d.pending.0.push_back(Pending::Power);
            tracing::info!("power off requested");
            d.conn.send(&Request::PowerOff)
        }
        Effect::Reboot => {
            d.pending.0.push_back(Pending::Power);
            tracing::info!("reboot requested");
            d.conn.send(&Request::Reboot)
        }
    };
    drop(d);
    if let Err(e) = sent {
        tracing::error!(error = %e, "cannot reach the login service");
        rt.quit();
    }
}

fn login_tiles(entries: Vec<orbit_auth::protocol::UserEntry>) -> Vec<User> {
    let mut users: Vec<_> = entries.into_iter().map(User::from).collect();
    // ListCachedUsers may be empty or incomplete. Let PAM ask for the
    // login name, including for accounts supplied by a directory service.
    users.push(User {
        name: String::new(),
        display_name: tr("Anderes Konto").into(),
        icon: None,
        avatar: "star".into(),
    });
    users
}

fn setup(rt: &mut Runtime, o: &Options) -> Result<(), wayland::Error> {
    let (conn, replies, welcome) = match Connection::open(&o.socket, "orbit-auth") {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(error = %e, socket = %o.socket.display(), "no login service");
            return Err(wayland::Error::Connect(tr!(
                "Anmeldedienst: {grund}",
                grund = e
            )));
        }
    };
    if welcome.test_mode {
        tracing::warn!("the login service runs in test mode");
    }
    let store = Store::from_env();
    let desktop = store.load::<DesktopSettings>().value;
    let layouts = store.load::<InputSettings>().value.keyboard.layouts;
    orbit_lock::messages::init(&desktop, &layouts);
    rt.set_theme(orbit_look::theme(&desktop));
    let users = login_tiles(welcome.users);
    let pictures: Vec<(usize, PathBuf)> = users
        .iter()
        .enumerate()
        .filter_map(|(i, u)| ui::picture_path(u.icon.as_ref(), &u.avatar).map(|p| (i, p)))
        .collect();
    let default_session = welcome
        .default_session
        .as_ref()
        .and_then(|d| welcome.sessions.iter().position(|s| &s.id == d));
    let spec = Spec {
        screen_keyboard: desktop.accessibility.screen_keyboard,
        sessions: welcome
            .sessions
            .into_iter()
            .map(|s| (s.id, s.name))
            .collect(),
        default_session,
        power: true,
        layouts,
    };
    let daemon = Rc::new(RefCell::new(Daemon {
        conn,
        pending: Default::default(),
    }));
    let d = daemon.clone();
    let effects: ui::EffectFn = Rc::new(move |rt, shared, e| run_effect(rt, shared, &d, e));
    let shared = ui::open(
        rt,
        Surface::Overlay,
        APP_ID,
        Flow::new(Mode::Greeter, users),
        &spec,
        effects,
    )?;
    read_replies(rt, replies, shared.clone(), daemon)?;
    ui::load_pictures(rt, &shared, pictures);
    ui::watch_system(rt, &shared);
    if o.stats {
        let primary = shared.borrow().primary;
        rt.add_timer(Duration::from_millis(100), move |rt| {
            match rt.stats(primary).and_then(|s| s.first_commit) {
                Some(first) => {
                    println!(
                        "{}",
                        tr!(
                            "erstes Bild {bild} ms, Speicher {speicher} MiB",
                            bild = format_args!("{:.1}", first.as_secs_f64() * 1e3),
                            speicher = format_args!(
                                "{:.1}",
                                orbit_lock::rss_kib().unwrap_or(0) as f64 / 1024.0
                            )
                        )
                    );
                    Repeat::Stop
                }
                None => Repeat::After(Duration::from_millis(20)),
            }
        })?;
    }
    Ok(())
}

fn main() -> ExitCode {
    orbit_cli::standard!("[--socket PATH] [--stats]");
    orbit_lock::init_logging();
    orbit_lock::messages::early();
    let options = match parse(orbit_cli::args().skip(1), std::env::var(SOCKET_ENV).ok()) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("orbit-auth: {e}");
            return ExitCode::FAILURE;
        }
    };
    match wayland::run(|rt| setup(rt, &options)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("orbit-auth: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn empty_cache_starts_a_manual_login() {
        let mut flow = Flow::new(Mode::Greeter, login_tiles(Vec::new()));
        assert_eq!(flow.start(), [Command::Begin(String::new())]);
        flow.on_reply(Reply::Prompt {
            echo: true,
            text: "login:".into(),
        });
        assert!(matches!(
            flow.stage(),
            orbit_lock::flow::Stage::Prompt { echo: true, .. }
        ));
    }

    #[test]
    fn ignore_late_success_until_cancel_is_acknowledged() {
        let mut pending = Acks::default();
        pending.0.push_back(Pending::Cancel);
        let success = Reply::AuthSucceeded {
            user: "former".into(),
        };
        assert_eq!(pending.consume(&success), Some(Pending::Cancel));
        assert_eq!(pending.consume(&Reply::Ok), Some(Pending::Cancel));
        assert_eq!(pending.consume(&success), None);
    }

    fn args(v: &[&str]) -> impl Iterator<Item = String> {
        v.iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn socket_from_env_or_option() {
        let o = parse(args(&[]), None).unwrap();
        assert_eq!(o.socket, PathBuf::from(DEFAULT_SOCKET));
        let o = parse(args(&[]), Some("/tmp/a.sock".into())).unwrap();
        assert_eq!(o.socket, PathBuf::from("/tmp/a.sock"));
        let o = parse(
            args(&["--socket", "/tmp/b.sock", "--stats"]),
            Some("/x".into()),
        )
        .unwrap();
        assert_eq!(o.socket, PathBuf::from("/tmp/b.sock"));
        assert!(o.stats);
        assert!(parse(args(&["--socket"]), None).is_err());
    }
}
