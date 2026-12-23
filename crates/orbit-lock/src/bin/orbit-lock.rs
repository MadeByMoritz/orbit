// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-lock`: the lock screen.
//!
//! Locks the session with ext-session-lock (one surface per output, the
//! card on the first), authenticates the current user with PAM (service
//! `orbit-lock`) and unlocks only after success. There is no key to
//! quit; if the program dies, the compositor keeps the session locked.
//! After a minute without input it asks the compositor to switch the
//! screens off.
//!
//! `--preview` shows the view as full-screen layer surfaces instead of
//! locking, with a fake account (password `vorschau`), for screenshots.
//! `--stats` prints the time to the first frame and the memory in use.

use std::cell::{Cell, RefCell};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use orbit_auth::pam::{MockAccount, MockPam, PamFactory, SystemPam};
use orbit_auth::protocol::Reply;
use orbit_auth::users;
use orbit_i18n::tr;
use orbit_ipc::{client::Client, Request};
use orbit_kit::theme::Theme;
use orbit_kit::wayland::{self, Repeat, Runtime};
use orbit_lock::finger::{self, News};
use orbit_lock::flow::{Command, Flow, Mode, User};
use orbit_lock::lockauth::{LockAuth, Post};
use orbit_lock::screen::{Effect, Spec};
use orbit_lock::ui::{self, Shared, Surface};
use orbit_settings::{DesktopSettings, InputSettings, Store};
use orbit_shell::live;

const SERVICE: &str = "orbit-lock";
const APP_ID: &str = "org.pinkstaros.Lock";
const PREVIEW_PASSWORD: &str = "vorschau";
/// Screens go dark after this long without input on the lock screen.
const BLANK_AFTER: Duration = Duration::from_secs(60);

struct Options {
    preview: bool,
    /// Shows the hint about the finger in the preview.
    finger: bool,
    stats: bool,
    quit_after: Option<Duration>,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut o = Options {
        preview: false,
        finger: false,
        stats: false,
        quit_after: None,
    };
    let mut args = args.peekable();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--preview" => o.preview = true,
            "--finger" => o.finger = true,
            "--stats" => o.stats = true,
            "--quit-after" => {
                let v = args
                    .next()
                    .ok_or(tr("--quit-after braucht Millisekunden"))?;
                let ms = v
                    .parse()
                    .map_err(|_| tr!("ungültige Dauer: {value}", value = v))?;
                o.quit_after = Some(Duration::from_millis(ms));
            }
            other => return Err(tr!("unbekannte Option {option}", option = other)),
        }
    }
    if o.finger && !o.preview {
        return Err(tr("--finger gibt es nur mit --preview").into());
    }
    if o.quit_after.is_some() && !o.preview {
        return Err(tr("--quit-after gibt es nur mit --preview").into());
    }
    Ok(o)
}

/// The user running this program, with real name and picture.
fn current_user() -> Option<User> {
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let pw = users::all_passwd().into_iter().find(|p| p.uid == uid)?;
    let display_name = if pw.real_name().trim().is_empty() {
        pw.name.clone()
    } else {
        pw.real_name().to_owned()
    };
    Some(User {
        avatar: users::default_avatar(&pw.name).to_owned(),
        name: pw.name,
        display_name,
        icon: None,
    })
}

/// Profile picture from AccountsService, off the loop.
fn complete_user(rt: &mut Runtime, shared: &Shared, name: String) {
    let s = shared.clone();
    let work = move || {
        let account = users::accounts::AccountsService::connect().and_then(|a| a.find_user(&name));
        match account {
            Ok(a) => a.icon_file,
            Err(e) => {
                tracing::debug!(error = %e, "AccountsService not available");
                None
            }
        }
    };
    let done = move |rt: &mut Runtime, icon: Option<std::path::PathBuf>| {
        let avatar = s
            .borrow()
            .screen
            .flow()
            .users()
            .first()
            .map(|u| u.avatar.clone())
            .unwrap_or_default();
        if let Some(path) = ui::picture_path(icon.as_ref(), &avatar) {
            ui::load_pictures(rt, &s, vec![(0, path)]);
        }
    };
    if let Err(e) = ui::load_async(rt, work, done) {
        tracing::warn!(error = %e, "cannot ask AccountsService");
    }
}

fn screen_off() {
    let Some(path) = orbit_ipc::socket_path() else {
        return;
    };
    let request = Request::Action {
        action: "screen-off".into(),
    };
    match Client::connect(&path).and_then(|mut c| c.request(&request)) {
        Ok(_) => tracing::debug!("screens off"),
        Err(e) => tracing::debug!(error = %e, "cannot switch the screens off"),
    }
}

fn theme(layouts: &[String]) -> Theme {
    let store = Store::from_env();
    let desktop = store.load::<DesktopSettings>().value;
    orbit_lock::messages::init(&desktop, layouts);
    orbit_look::current(&store)
}

fn layouts() -> Vec<String> {
    Store::from_env()
        .load::<InputSettings>()
        .value
        .keyboard
        .layouts
}

fn setup(rt: &mut Runtime, o: &Options, unlocked: Rc<Cell<bool>>) -> Result<(), wayland::Error> {
    let Some(user) = current_user() else {
        tracing::error!("the current user is unknown, not locking");
        rt.quit();
        return Ok(());
    };
    let layouts = layouts();
    rt.set_theme(theme(&layouts));
    let name = user.name.clone();
    let factory: Arc<dyn PamFactory> = if o.preview {
        Arc::new(MockPam::new(
            vec![MockAccount::new(&name, PREVIEW_PASSWORD)],
            Duration::from_secs(2),
        ))
    } else {
        Arc::new(SystemPam::new())
    };
    let shared_slot: Rc<RefCell<Option<Shared>>> = Rc::default();
    let slot = shared_slot.clone();
    let auth_cell: Rc<RefCell<Option<LockAuth>>> = Rc::default();
    let auth_for_replies = auth_cell.clone();
    let unlocked_effects = unlocked.clone();
    let unlocked_fingers = unlocked.clone();
    let replies = rt.channel(move |rt, (attempt, reply): (u64, Reply)| {
        let current = auth_for_replies
            .borrow()
            .as_ref()
            .is_some_and(|a| a.is_current(attempt));
        if !current {
            return;
        }
        if matches!(
            reply,
            Reply::AuthSucceeded { .. } | Reply::AuthFailed { .. }
        ) {
            if let Some(a) = auth_for_replies.borrow_mut().as_mut() {
                a.finished();
            }
        }
        let Some(shared) = slot.borrow().clone() else {
            return;
        };
        let effects = ui::with_screen(rt, &shared, |screen, app| screen.reply(app, reply))
            .unwrap_or_default();
        for e in effects {
            run_effect(rt, &auth_for_replies, &unlocked, e);
        }
    })?;
    let replies = Mutex::new(replies);
    let post: Post = Arc::new(move |attempt, reply| {
        if let Ok(tx) = replies.lock() {
            tx.send((attempt, reply));
        }
    });
    *auth_cell.borrow_mut() = Some(LockAuth::new(factory, SERVICE, post));

    let surface = if o.preview {
        Surface::Overlay
    } else {
        Surface::Lock
    };
    let spec = Spec {
        layouts,
        screen_keyboard: Store::from_env()
            .load::<DesktopSettings>()
            .value
            .accessibility
            .screen_keyboard,
        ..Spec::default()
    };
    let auth_fx = auth_cell.clone();
    let unlocked_fx = unlocked_effects;
    let effects: ui::EffectFn = Rc::new(move |rt, _shared, e| {
        run_effect(rt, &auth_fx, &unlocked_fx, e);
    });
    let flow = Flow::new(Mode::Lock, vec![user]);
    let shared = ui::open(rt, surface, APP_ID, flow, &spec, effects)?;
    *shared_slot.borrow_mut() = Some(shared.clone());
    let fingers = shared.clone();
    let auth_fingers = auth_cell.clone();
    let heard = rt.channel(move |rt, news: News| {
        let effects = ui::with_screen(rt, &fingers, |screen, app| screen.finger(app, news))
            .unwrap_or_default();
        for e in effects {
            run_effect(rt, &auth_fingers, &unlocked_fingers, e);
        }
    })?;
    if o.preview {
        if o.finger {
            heard.send(News::Ready);
        }
    } else if let Err(e) = finger::watch(Arc::new(SystemPam::new()), name.clone(), move |news| {
        heard.send(news);
    }) {
        tracing::warn!(error = %e, "no unlocking with a finger");
    }
    complete_user(rt, &shared, name);
    ui::watch_system(rt, &shared);
    if Store::from_env()
        .load::<DesktopSettings>()
        .value
        .notifications
        .on_lock_screen
    {
        follow_news(rt, &shared)?;
    }
    if !o.preview {
        ui::on_idle(rt, &shared, BLANK_AFTER, |_| screen_off());
    }
    let primary = shared.borrow().primary;
    if o.stats {
        rt.add_timer(Duration::from_millis(100), move |rt| {
            match rt.stats(primary).and_then(|s| s.first_commit) {
                Some(first) => {
                    let rss = orbit_lock::rss_kib().unwrap_or(0);
                    println!(
                        "{}",
                        tr!(
                            "erstes Bild {bild} ms, Speicher {speicher} MiB",
                            bild = format_args!("{:.1}", first.as_secs_f64() * 1e3),
                            speicher = format_args!("{:.1}", rss as f64 / 1024.0)
                        )
                    );
                    Repeat::Stop
                }
                None => Repeat::After(Duration::from_millis(20)),
            }
        })?;
    }
    if let Some(after) = o.quit_after {
        rt.add_timer(after, |rt| {
            rt.quit();
            Repeat::Stop
        })?;
    }
    Ok(())
}

/// Names the programs that sent notifications since now.
fn follow_news(rt: &mut Runtime, shared: &Shared) -> Result<(), wayland::Error> {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let shared = shared.clone();
    let news = rt.channel(move |rt, summary: orbit_shell::bridge::Summary| {
        let (names, count) = orbit_lock::status::news_since(&summary, since);
        ui::with_screen(rt, &shared, |screen, app| {
            screen.set_news(app, &names, count);
        });
    })?;
    live::follow_notifyd(live::BridgeWriter::default(), move |s| news.send(s));
    Ok(())
}

fn run_effect(
    rt: &mut Runtime,
    auth: &Rc<RefCell<Option<LockAuth>>>,
    unlocked: &Rc<Cell<bool>>,
    effect: Effect,
) {
    match effect {
        Effect::Auth(Command::Unlock) => {
            tracing::info!("unlocking");
            unlocked.set(true);
            rt.unlock();
            rt.quit();
        }
        Effect::Auth(cmd) => {
            if let Some(a) = auth.borrow_mut().as_mut() {
                a.handle(cmd);
            }
        }
        Effect::PowerOff | Effect::Reboot => {}
    }
}

fn main() -> ExitCode {
    orbit_cli::standard!("[--stats]", "--preview [--finger] [--quit-after MS]");
    orbit_lock::init_logging();
    orbit_lock::messages::early();
    let options = match parse(orbit_cli::args().skip(1)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("orbit-lock: {e}");
            return ExitCode::FAILURE;
        }
    };
    let unlocked: Rc<Cell<bool>> = Rc::default();
    let result = wayland::run(|rt| setup(rt, &options, unlocked.clone()));
    match result {
        Ok(()) if options.preview || unlocked.get() => ExitCode::SUCCESS,
        Ok(()) => {
            tracing::error!("the compositor refused or ended the lock");
            ExitCode::FAILURE
        }
        Err(e) => {
            tracing::error!(error = %e, "lock screen failed");
            eprintln!("orbit-lock: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> impl Iterator<Item = String> {
        v.iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn options() {
        let o = parse(args(&[])).unwrap();
        assert!(!o.preview && !o.stats);
        let o = parse(args(&["--preview", "--stats", "--quit-after", "500"])).unwrap();
        assert!(o.preview && o.stats);
        assert_eq!(o.quit_after, Some(Duration::from_millis(500)));
        assert!(
            parse(args(&["--quit-after", "500"])).is_err(),
            "never ends a real lock"
        );
        assert!(parse(args(&["--test-auth"])).is_err());
        assert!(parse(args(&["--weg"])).is_err());
    }

    #[test]
    fn knows_the_current_user() {
        let u = current_user().unwrap();
        assert!(!u.name.is_empty());
    }
}
