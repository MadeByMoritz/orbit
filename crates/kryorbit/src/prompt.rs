// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The question whether a program may use keys. The service starts it as a
//! process of its own, which alone sees the master password and hands back
//! the key of this one application.
use crate::{
    access, crypto,
    identity::Identity,
    known,
    vault::{AppBox, Entry, Error, IndexApp, Key, Policy, Result, Store, Vault},
};
use orbit_auth::Secret;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    io::{Read, Write},
    net::Shutdown,
    os::{fd::AsFd, unix::net::UnixStream},
    process::{Child, Command, Stdio},
};
use zeroize::Zeroizing;

/// Shortest master password.
pub const MIN: usize = 12;

#[derive(Clone, Serialize, Deserialize)]
pub struct Question {
    pub identity: Identity,
    /// Locked items the program wants.
    pub items: Vec<String>,
}
#[derive(Serialize, Deserialize)]
pub struct Answer {
    pub app: String,
    #[serde(with = "crypto::value")]
    pub key: Secret,
}
fn send<T: Serialize>(s: &mut UnixStream, v: &T) -> Result<()> {
    let mut data = Zeroizing::new(Vec::with_capacity(4096));
    data.extend_from_slice(&[0; 4]);
    serde_json::to_writer(&mut *data, v).map_err(|_| Error::Invalid)?;
    let n = u32::try_from(data.len() - 4).map_err(|_| Error::Invalid)?;
    data[..4].copy_from_slice(&n.to_be_bytes());
    Ok(s.write_all(&data)?)
}
fn receive<T: DeserializeOwned>(s: &mut UnixStream) -> Result<T> {
    let mut n = [0; 4];
    s.read_exact(&mut n)?;
    let n = u32::from_be_bytes(n) as usize;
    if n > 1 << 20 {
        return Err(Error::Invalid);
    }
    let mut data = Zeroizing::new(vec![0; n]);
    s.read_exact(&mut data)?;
    serde_json::from_slice(&data).map_err(|_| Error::Invalid)
}

/// Closes the dialog when dropped.
pub struct Handle(UnixStream);
impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}
pub struct Dialog {
    child: Child,
    socket: UnixStream,
    handle: Option<Handle>,
}
impl Dialog {
    pub fn handle(&mut self) -> Option<Handle> {
        self.handle.take()
    }
    /// `None` if the user closed it.
    pub fn wait(mut self) -> Option<Answer> {
        let answer = receive(&mut self.socket).ok();
        // It has nothing left to do. Not reaped yet, so the ID is its own.
        let _ = self.child.kill();
        let _ = self.child.wait();
        answer
    }
}
pub fn start(q: &Question) -> Result<Dialog> {
    #[cfg(test)]
    let mut cmd = tests::stand_in();
    #[cfg(not(test))]
    let mut cmd = {
        let mut cmd = Command::new("/proc/self/exe");
        cmd.arg("--prompt");
        cmd
    };
    let (mut ours, theirs) = UnixStream::pair()?;
    let child = cmd
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(theirs)))
        .stdout(Stdio::null())
        .spawn()?;
    let handle = Some(Handle(ours.try_clone()?));
    let mut dialog = Dialog {
        child,
        socket: ours.try_clone()?,
        handle,
    };
    if let Err(e) = send(&mut ours, q) {
        dialog.handle = None;
        dialog.wait();
        return Err(e);
    }
    Ok(dialog)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// No vault yet.
    Setup,
    /// A program without a permission.
    New,
    /// A permission from before that needs the password once per session.
    Unlock,
    /// The program was replaced or moved.
    Changed,
    /// It may use Kryorbit and asks for one of the collected keys.
    Share,
}
/// What the dialog works on. No windows here.
#[derive(Clone)]
pub struct Case {
    store: Store,
    q: Question,
    pub mode: Mode,
    app: Option<String>,
    pub name: String,
    pub icon: String,
    /// Whose keys it would take over, if that is not obvious.
    pub before: Option<String>,
    /// The permission without a question ends with this.
    pub ends: bool,
    /// The second factor is needed as well.
    pub code: bool,
    pub choices: Vec<Policy>,
}
/// The password was right. What is left is which keys it is about.
pub struct Offer {
    key: Key,
    policy: Policy,
    ids: Vec<String>,
    pub names: Vec<String>,
}
pub enum Step {
    Done(Answer),
    Share(Offer),
}
impl Case {
    pub fn load(store: Store, q: Question) -> Result<Self> {
        let shown = known::describe(&q.identity);
        let index = store.index()?;
        let own = index.app(&q.identity);
        let (mode, app) = if !store.exists()? {
            (Mode::Setup, None)
        } else if let Some(a) = own {
            let foreign = q.items.iter().any(|i| !index.has(Some(&a.id), i));
            (if foreign { Mode::Share } else { Mode::Unlock }, Some(a))
        } else if let Some(a) = index.successor(&q.identity, &q.items) {
            (Mode::Changed, Some(a))
        } else {
            (Mode::New, None)
        };
        let code = index.two
            && match mode {
                Mode::Unlock => app.is_some_and(|a| a.policy == Policy::Code),
                _ => true,
            };
        let mut choices = vec![];
        if matches!(mode, Mode::Setup | Mode::New) {
            choices.push(Policy::Password);
            if index.two {
                choices.push(Policy::Code);
            }
            if q.identity.may_skip_password() {
                choices.push(Policy::Always);
            }
        }
        let old = app.filter(|_| mode == Mode::Changed);
        let before = old.filter(|a| a.identity.path() != q.identity.path());
        let ends =
            |a: &IndexApp| a.policy == Policy::Always && access::ends(&a.identity, &q.identity);
        Ok(Self {
            store,
            mode,
            app: app.map(|a| a.id.clone()),
            before: before.map(|a| format!("{} · {}", a.name, a.identity.detail())),
            ends: old.is_some_and(ends),
            name: shown.name,
            icon: shown.icon,
            code,
            choices,
            q,
        })
    }
    /// The same question for the vault as it is now.
    fn again(&self) -> Result<Self> {
        Self::load(self.store.clone(), self.q.clone())
    }
    pub fn detail(&self) -> String {
        self.q.identity.detail()
    }
    pub fn interpreter(&self) -> bool {
        self.q.identity.interpreter()
    }
    pub fn submit(&self, pw: &Secret, code: &Secret, policy: Policy) -> Result<Step> {
        let g = self.store.guard()?;
        if self.mode == Mode::Setup {
            let key = self.store.create(&g, &Vault::default(), pw)?;
            drop(g);
            return self.finish(key, policy, None).map(Step::Done);
        }
        let (v, key) = access::authenticate(&self.store, &g, pw, self.code.then_some(code))?;
        let app = self.app.as_ref().and_then(|a| v.app(a));
        // Opening the vault brought an outdated index up to date. What the
        // dialog showed may have been wrong, the missing code above all.
        let asks = self.mode != Mode::Unlock || app.is_some_and(|a| a.policy == Policy::Code);
        let known = v.apps.iter().any(|a| a.identity == self.q.identity);
        if (v.two() && asks && !self.code) || (self.app.is_none() && known) {
            return Err(Error::Changed);
        }
        let own = match app {
            Some(a) => self.store.app_box(&g, a)?,
            None => AppBox::default(),
        };
        drop(g);
        let hidden = app.map(|a| &a.hidden);
        // Browsers ask for their keys one after the other. All that name the
        // program come up at once, or each would need the password again.
        // Whatever already has a counterpart in its box is no longer offered.
        let has = |e: &Entry| own.items.iter().any(|i| i.id == e.id);
        let like = |e: &Entry| own.items.iter().any(|i| i.attrs() == e.attrs());
        let wanted = v.entries.iter().filter(|e| {
            let found = known::belongs(&self.q.identity, e) && !like(e);
            (found || self.q.items.contains(&e.id))
                && !has(e)
                && hidden.is_none_or(|h| !h.contains(&e.id))
        });
        let (ids, names): (Vec<_>, Vec<_>) = wanted.map(|e| (e.id.clone(), e.name.clone())).unzip();
        if ids.is_empty() {
            return self.finish(key, policy, None).map(Step::Done);
        }
        Ok(Step::Share(Offer {
            key,
            policy,
            ids,
            names,
        }))
    }
    /// `yes` shares the keys that were found, otherwise the program starts
    /// with a new one and is not offered these again.
    pub fn share(&self, offer: Offer, yes: bool) -> Result<Answer> {
        self.finish(offer.key, offer.policy, Some((&offer.ids, yes)))
    }
    fn finish(&self, key: Key, policy: Policy, keys: Option<(&[String], bool)>) -> Result<Answer> {
        let s = &self.store;
        let g = s.guard()?;
        let mut v = s.load(&g, &key)?;
        let app = match &self.app {
            Some(id) => {
                // The key handed out has to be the one of the box.
                access::settle(s, &g, &mut v, &key, id)?;
                if self.mode == Mode::Changed {
                    let identity = self.q.identity.clone();
                    access::set_identity(s, &g, &mut v, &key, id, identity)?;
                }
                id.clone()
            }
            None => {
                let identity = self.q.identity.clone();
                access::add(s, &g, &mut v, &key, &self.name, identity, policy)?
            }
        };
        match keys {
            Some((ids, true)) => access::share(s, &g, &v, &app, ids)?,
            Some((ids, false)) => access::hide(s, &g, &mut v, &key, &app, ids)?,
            None => {}
        }
        let a = v.app(&app).ok_or(Error::Changed)?;
        Ok(Answer {
            key: Secret::from_bytes(a.key.expose()),
            app,
        })
    }
}
/// Only the service may ask. Any other program could have the master password
/// entered in the name of one it is not.
fn from_service(s: &UnixStream) -> Result<()> {
    let peer = rustix::net::sockopt::socket_peercred(s).map_err(|_| Error::Invalid)?;
    let pid: zbus::Result<u32> = zbus::block_on(async {
        let c = zbus::Connection::session().await?;
        let name = "org.freedesktop.DBus";
        let bus = zbus::Proxy::new(&c, name, "/org/freedesktop/DBus", name).await?;
        bus.call("GetConnectionUnixProcessID", &(crate::source::OWN,))
            .await
    });
    if pid.is_ok_and(|pid| i64::from(pid) == i64::from(peer.pid.as_raw_nonzero().get())) {
        return Ok(());
    }
    tracing::error!("not asked by the service");
    Err(Error::Invalid)
}
/// At least 12 characters, the same twice.
pub fn check_new(pw: &Secret, again: &Secret) -> bool {
    pw.ct_eq(again.expose()) && pw.expose_str().unwrap_or_default().trim().chars().count() >= MIN
}

pub use window::run;
mod window {
    use super::*;
    use crate::parts::Picture;
    use orbit_i18n::{tr, trn};
    use orbit_kit::{
        geom::Size,
        layout::{Axis, CrossAlign, Flex, MainAlign},
        wayland::{self, Edges, KeyboardMode, Layer, WindowDesc, WindowKind},
        widgets::{Button, ButtonKind, Dialog, Label, LabelStyle, Radio, RadioGroup},
        Action, ActionKind, App, WidgetId,
    };
    use orbit_lock::password::PasswordField;
    use orbit_shell::ui::{common::shine_through, rows::PopupFrame};
    use std::{cell::RefCell, rc::Rc, time::Duration};

    const SIZE: Size = Size::new(520., 620.);
    const WIDTH: f32 = 500.;
    const TEXT_WIDTH: f32 = 404.;

    /// How a permission is worded everywhere.
    pub fn policy_text(p: Policy) -> &'static str {
        match p {
            Policy::Password => tr("Einmal pro Sitzung mit dem Master-Passwort"),
            Policy::Code => tr("Einmal pro Sitzung mit Master-Passwort und 2FA-Code"),
            Policy::Always => tr("Dauerhaft ohne Abfrage"),
        }
    }
    fn heading(c: &Case) -> String {
        let text = match c.mode {
            Mode::Setup => tr("Schlüsselbund einrichten"),
            Mode::New => tr("{app} möchte Schlüssel speichern und lesen"),
            Mode::Unlock => tr("{app} möchte auf eigene Schlüssel zugreifen"),
            Mode::Changed => tr("{app} wurde geändert"),
            Mode::Share => tr("{app} fragt nach einem vorhandenen Schlüssel"),
        };
        text.replace("{app}", &c.name)
    }
    fn explanation(c: &Case) -> String {
        let text = match c.mode {
            Mode::Setup => tr("{app} möchte einen Schlüssel speichern. Kryorbit bewahrt Schlüssel verschlüsselt auf diesem Computer auf. Ohne das Master-Passwort sind sie verloren."),
            Mode::New | Mode::Unlock | Mode::Share => tr("Die Freigabe gilt nur für dieses Programm. Alle anderen bleiben gesperrt."),
            Mode::Changed => tr("Das Programm wurde ersetzt oder liegt an einem anderen Ort. Nur bestätigen, wenn eine Aktualisierung der Grund ist."),
        };
        text.replace("{app}", &c.name)
    }
    #[derive(Default)]
    struct Fields {
        password: Option<WidgetId>,
        again: Option<WidgetId>,
        code: Option<WidgetId>,
        radios: Option<WidgetId>,
        note: Option<WidgetId>,
        ok: Option<WidgetId>,
        other: Option<WidgetId>,
        cancel: Option<WidgetId>,
    }
    pub(super) struct Ui {
        case: Case,
        f: Fields,
        /// Kept while only the code has to be entered again.
        password: Secret,
        policy: Policy,
        offer: Option<Offer>,
        busy: bool,
        failures: u32,
    }
    pub(super) enum Do {
        Nothing,
        Submit(Secret, Secret),
        Share(bool),
        Cancel,
    }
    impl Ui {
        pub(super) fn new(case: Case) -> Self {
            Self {
                case,
                f: Fields::default(),
                password: Secret::new(),
                policy: Policy::Password,
                offer: None,
                busy: false,
                failures: 0,
            }
        }
        pub(super) fn draw(&mut self, app: &mut App) {
            if let Some(old) = app.root() {
                app.remove(old);
            }
            self.f = Fields::default();
            let c = &self.case;
            let root = app.add(
                Flex::column()
                    .main(MainAlign::Center)
                    .cross(CrossAlign::Center),
            );
            let frame = app.add_child(root, PopupFrame::new("", WIDTH).padding(0.));
            // Cancel, sometimes another choice, and the usual one last.
            let last = if self.offer.is_some() { 2 } else { 1 };
            let dialog = app.add_child(frame, Dialog::new().default_button(last).cancel_button(0));
            let top = app.add_child(dialog, Flex::row().spacing(16.).cross(CrossAlign::Start));
            app.add_child(top, Picture::new(&c.icon, 48.));
            let col = app.add_child(top, Flex::column().spacing(8.).cross(CrossAlign::Stretch));
            app.update_props(col, |p| {
                p.min.w = TEXT_WIDTH;
                p.max.w = TEXT_WIDTH;
            });
            let plain = |s: &str| s.replace('&', "&&");
            let title = if let Some(offer) = &self.offer {
                trn!(
                    "Vorhandenen Schlüssel für {name} freigeben?",
                    "Vorhandene Schlüssel für {name} freigeben?",
                    offer.names.len(),
                    name = c.name
                )
            } else {
                heading(c)
            };
            app.add_child(
                col,
                Label::paragraph(&plain(&title)).style(LabelStyle::Bold),
            );
            app.add_child(
                col,
                Label::paragraph(&plain(&c.detail())).style(LabelStyle::Dim),
            );
            if let Some(o) = &self.offer {
                for name in o.names.iter().take(6) {
                    app.add_child(col, Label::paragraph(&plain(&format!("• {name}"))));
                }
                if o.names.len() > 6 {
                    let more =
                        tr("und {n} weitere").replace("{n}", &(o.names.len() - 6).to_string());
                    app.add_child(col, Label::paragraph(&more));
                }
                app.add_child(col, Label::paragraph(tr("Das Programm erhält eine eigene Kopie. Mit einem neuen Schlüssel kann es früher gespeicherte Anmeldungen und Daten nicht mehr lesen.")));
            } else {
                app.add_child(col, Label::paragraph(&plain(&explanation(c))));
                if let Some(old) = &c.before {
                    let text = tr("Es übernimmt damit alle Schlüssel von: {app}");
                    let text = text.replace("{app}", old);
                    app.add_child(col, Label::paragraph(&plain(&text)));
                }
                if c.ends {
                    app.add_child(col, Label::paragraph(tr("Die dauerhafte Freigabe endet. Danach fragt Kryorbit einmal pro Sitzung.")));
                }
                if c.interpreter() {
                    app.add_child(col, Label::paragraph(tr("Dieses Programm führt andere Programme oder Skripte aus. Die Freigabe gilt für alle davon.")));
                }
                if c.choices.len() > 1 {
                    let group = app.add_child(col, RadioGroup::new(Axis::Vertical));
                    for p in &c.choices {
                        let radio = Radio::new(policy_text(*p)).checked(*p == self.policy);
                        app.add_child(group, radio);
                    }
                    let at = c.choices.iter().position(|p| *p == self.policy);
                    app.with_widget::<RadioGroup, _>(group, |g, cx| g.select(cx, at));
                    self.f.radios = Some(group);
                }
                let field = |app: &mut App, text: &str| {
                    let id = app.add_child(col, PasswordField::new().placeholder(text));
                    app.update_props(id, |p| p.min = Size::new(0., 36.));
                    Some(id)
                };
                if c.mode == Mode::Setup {
                    let text = tr("Neues Master-Passwort (mindestens 12 Zeichen)");
                    self.f.password = field(app, text);
                    self.f.again = field(app, tr("Master-Passwort wiederholen"));
                } else {
                    if self.password.is_empty() {
                        self.f.password = field(app, tr("Master-Passwort"));
                    }
                    if c.code {
                        self.f.code = field(app, tr("2FA-Code aus der Authenticator-App"));
                    }
                }
            }
            let note = app.add_child(col, Label::paragraph(""));
            app.update_props(note, |p| p.hidden = true);
            self.f.note = Some(note);
            self.f.cancel = Some(app.add_child(dialog, Button::new(tr("Abbrechen"))));
            let ok = match (c.mode, &self.offer) {
                (_, Some(_)) => {
                    let text = tr("Neu anlegen");
                    self.f.other = Some(app.add_child(dialog, Button::new(text)));
                    tr("Freigeben")
                }
                (Mode::Setup, _) => tr("Einrichten und erlauben"),
                (Mode::Unlock, _) => tr("Entsperren"),
                (Mode::Share, _) => tr("Weiter"),
                _ => tr("Erlauben"),
            };
            let ok = Button::new(ok).kind(ButtonKind::Default);
            self.f.ok = Some(app.add_child(dialog, ok));
            app.set_root(root);
            app.set_focus(self.f.password.or(self.f.code).or(self.f.ok));
        }
        pub(super) fn say(&self, app: &mut App, text: &str) {
            if let Some(id) = self.f.note {
                app.with_widget::<Label, _>(id, |l, cx| l.set_text(cx, text));
                app.update_props(id, |p| p.hidden = text.is_empty());
            }
        }
        fn enable(&mut self, app: &mut App, on: bool) {
            self.busy = !on;
            let f = &self.f;
            let ids = [f.password, f.again, f.code, f.radios, f.ok, f.other];
            for id in ids.into_iter().flatten() {
                app.update_props(id, |p| p.disabled = !on);
            }
        }
        pub(super) fn action(&mut self, app: &mut App, a: &Action) -> Do {
            let at = Some(a.source);
            match a.kind {
                ActionKind::Clicked if at == self.f.cancel => Do::Cancel,
                ActionKind::Selected(Some(i)) if at == self.f.radios => {
                    if let Some(p) = self.case.choices.get(i) {
                        self.policy = *p;
                    }
                    Do::Nothing
                }
                ActionKind::Clicked if self.busy => Do::Nothing,
                ActionKind::Clicked if self.offer.is_some() => {
                    if at == self.f.ok {
                        Do::Share(true)
                    } else if at == self.f.other {
                        Do::Share(false)
                    } else {
                        Do::Nothing
                    }
                }
                ActionKind::Clicked => {
                    let own = [self.f.ok, self.f.password, self.f.again, self.f.code];
                    if own.contains(&at) {
                        self.answer(app, a.source)
                    } else {
                        Do::Nothing
                    }
                }
                _ => Do::Nothing,
            }
        }
        /// Enter goes on to the next empty field, then answers.
        fn answer(&mut self, app: &mut App, source: WidgetId) -> Do {
            let fields = [self.f.password, self.f.again, self.f.code];
            let empty = fields.into_iter().flatten().find(|id| {
                app.widget::<PasswordField>(*id)
                    .is_some_and(PasswordField::is_empty)
            });
            if let Some(id) = empty {
                if Some(source) == self.f.ok {
                    self.say(app, tr("Bitte alle Felder ausfüllen."));
                }
                app.set_focus(Some(id));
                return Do::Nothing;
            }
            let mut take = |id: Option<WidgetId>| {
                id.and_then(|id| app.with_widget::<PasswordField, _>(id, |f, cx| f.take(cx)))
            };
            let pw =
                take(self.f.password).unwrap_or_else(|| Secret::from_bytes(self.password.expose()));
            let again = take(self.f.again);
            let code = take(self.f.code).unwrap_or_default();
            if again.is_some_and(|again| !check_new(&pw, &again)) {
                self.say(
                    app,
                    tr("Mindestens 12 Zeichen und zweimal dieselbe Eingabe."),
                );
                app.set_focus(self.f.password);
                return Do::Nothing;
            }
            Do::Submit(pw, code)
        }
        /// The password was right, only the code was not.
        fn failed(&mut self, app: &mut App, e: Error, pw: Secret) {
            self.enable(app, true);
            // A key that was chosen is used up, and so is an outdated question.
            if e == Error::Changed || self.f.other.is_some() {
                if let Ok(case) = self.case.again() {
                    self.case = case;
                }
                self.password.clear();
                self.offer = None;
                self.draw(app);
            }
            let text = match e {
                Error::Auth => {
                    self.failures += 1;
                    tr("Das Master-Passwort ist falsch.")
                }
                Error::Code | Error::Replay => {
                    self.password = pw;
                    self.draw(app);
                    if e == Error::Replay {
                        tr("Dieser Code wurde schon verwendet. Bitte den nächsten abwarten.")
                    } else {
                        self.failures += 1;
                        tr("Der 2FA-Code ist falsch.")
                    }
                }
                Error::Changed => tr("Die Daten haben sich inzwischen geändert. Bitte erneut versuchen."),
                Error::Busy => tr("Kryorbit ist gerade beschäftigt. Bitte noch einmal versuchen."),
                Error::Seal => tr("Dauerhafte Freigaben sind auf diesem System nicht verfügbar. Bitte eine andere Freigabe wählen."),
                _ => tr("Der Schlüsselbund konnte nicht gespeichert werden. Es wurde nichts freigegeben."),
            };
            self.say(app, text);
            app.set_focus(self.f.password.or(self.f.code));
        }
    }
    /// Main of the dialog process. The question comes in on standard input.
    pub fn run() -> Result<()> {
        let fd = std::io::stdin().as_fd().try_clone_to_owned()?;
        let mut socket = UnixStream::from(fd);
        from_service(&socket)?;
        let q: Question = receive(&mut socket)?;
        let case = Case::load(Store::open(Store::default_dir())?, q)?;
        let ui = Rc::new(RefCell::new(Ui::new(case)));
        let mut hangup = socket.try_clone()?;
        type Outcome = (std::result::Result<Step, Error>, Secret);
        wayland::run(move |rt| {
            orbit_look::follow(rt, shine_through)?;
            let layer = Layer::Overlay;
            let mut desc = WindowDesc::layer("orbit-dialog", SIZE, layer, Edges::default());
            if let WindowKind::Layer(l) = &mut desc.kind {
                l.keyboard = KeyboardMode::Exclusive;
            }
            let w = rt.open_window(desc, |app| ui.borrow_mut().draw(app))?;
            // The service took the question back, or it is gone itself.
            let gone = rt.channel(|rt, ()| rt.quit())?;
            std::thread::spawn(move || {
                let _ = hangup.read(&mut [0; 1]);
                gone.send(());
            });
            let state = ui.clone();
            let tx = rt.channel(move |rt, (result, pw): Outcome| {
                let mut u = state.borrow_mut();
                match result {
                    Ok(Step::Done(answer)) => {
                        let _ = send(&mut socket, &answer);
                        rt.quit();
                    }
                    Ok(Step::Share(offer)) => {
                        u.offer = Some(offer);
                        u.busy = false;
                        if let Some(app) = rt.ui(w) {
                            u.draw(app);
                        }
                    }
                    Err(e) => {
                        if let Some(app) = rt.ui(w) {
                            u.failed(app, e, pw);
                        }
                    }
                }
            })?;
            rt.on_close(w, |rt| rt.quit());
            rt.on_action(w, move |rt, a| {
                let mut u = ui.borrow_mut();
                let Some(app) = rt.ui(w) else { return };
                let work: Box<dyn FnOnce() -> Outcome + Send> = match u.action(app, &a) {
                    Do::Nothing => return,
                    Do::Cancel => {
                        rt.quit();
                        return;
                    }
                    Do::Submit(pw, code) => {
                        let (case, policy) = (u.case.clone(), u.policy);
                        let wait = match u.failures {
                            0 => Duration::ZERO,
                            n => Duration::from_secs(1 << n.min(5)),
                        };
                        Box::new(move || {
                            std::thread::sleep(wait);
                            (case.submit(&pw, &code, policy), pw)
                        })
                    }
                    Do::Share(yes) => {
                        let Some(offer) = u.offer.take() else { return };
                        let case = u.case.clone();
                        Box::new(move || (case.share(offer, yes).map(Step::Done), Secret::new()))
                    }
                };
                u.enable(app, false);
                u.say(app, tr("Wird geprüft …"));
                let tx = tx.clone();
                std::thread::spawn(move || tx.send(work()));
            });
            Ok(())
        })
        .map_err(|e| {
            tracing::error!("dialog not shown: {e}");
            Error::Storage
        })
    }
}
pub use window::policy_text;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub mod tests {
    use super::*;
    use crate::vault::tests::{entry, store};
    use std::sync::Mutex;
    /// Runs this test program in place of the dialog.
    pub static ANSWER: Mutex<Vec<String>> = Mutex::new(Vec::new());
    pub fn stand_in() -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--ignored", "--exact", "prompt::tests::dialog"]);
        cmd.env("KRYORBIT_TEST_ANSWER", ANSWER.lock().unwrap().join(" "));
        cmd
    }
    /// Answers like a user: "<password> <policy> <share|new>", "no" cancels.
    #[test]
    #[ignore = "stands in for the dialog in other tests"]
    fn dialog() {
        let Ok(answer) = std::env::var("KRYORBIT_TEST_ANSWER") else {
            return;
        };
        let parts: Vec<_> = answer.split(' ').collect();
        let mut s = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
        let q: Question = receive(&mut s).unwrap();
        let dir = std::env::var_os("KRYORBIT_TEST_DIR").unwrap();
        let mut log = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(std::path::Path::new(&dir).join("asked"))
            .unwrap();
        let case = Case::load(
            Store::open(std::path::Path::new(&dir).join("test")).unwrap(),
            q,
        )
        .unwrap();
        writeln!(log, "{:?} {}", case.mode, case.name).unwrap();
        if parts[0] == "no" {
            return;
        }
        let policy = match parts[1] {
            "always" => Policy::Always,
            "code" => Policy::Code,
            _ => Policy::Password,
        };
        let step = case.submit(&Secret::from(parts[0]), &Secret::new(), policy);
        let answer = match step.unwrap() {
            Step::Done(a) => a,
            Step::Share(o) => case.share(o, parts[2] == "share").unwrap(),
        };
        send(&mut s, &answer).unwrap();
    }
    fn ask(s: &Store, path: &str, items: &[String]) -> Case {
        let q = Question {
            identity: Identity::System(path.into()),
            items: items.to_vec(),
        };
        Case::load(s.clone(), q).unwrap()
    }
    #[test]
    fn every_question_leads_to_one_key() {
        let (_d, s) = store();
        let pw = Secret::from("fixture master password");
        let none = Secret::new();
        let case = ask(&s, "/usr/bin/true", &[]);
        assert_eq!(case.mode, Mode::Setup);
        let Step::Done(first) = case.submit(&pw, &none, Policy::Password).unwrap() else {
            panic!()
        };
        let g = s.guard().unwrap();
        let (mut v, key) = s.unlock(&g, &pw).unwrap();
        v.entries.push(entry("Found", &[("n", "a")], b"value"));
        let ids = [v.entries[0].id.clone()];
        s.save(&g, &v, &key).unwrap();
        drop(g);
        // Its own permission does not include the collected key.
        let case = ask(&s, "/usr/bin/true", &ids);
        assert_eq!(case.mode, Mode::Share);
        let wrong = Secret::from("not the password at all");
        assert!(matches!(
            case.submit(&wrong, &none, Policy::Password),
            Err(Error::Auth)
        ));
        let Step::Share(offer) = case.submit(&pw, &none, Policy::Password).unwrap() else {
            panic!()
        };
        assert_eq!(offer.names, ["Found"]);
        let again = case.share(offer, true).unwrap();
        assert!(again.app == first.app && again.key.ct_eq(first.key.expose()));
        assert_eq!(ask(&s, "/usr/bin/true", &ids).mode, Mode::Unlock);
        // Another program gets another key and can decline the found one.
        let case = ask(&s, "/usr/bin/false", &ids);
        assert_eq!(case.mode, Mode::New);
        let Step::Share(offer) = case.submit(&pw, &none, Policy::Password).unwrap() else {
            panic!()
        };
        let second = case.share(offer, false).unwrap();
        assert!(!second.key.ct_eq(first.key.expose()));
        let index = s.index().unwrap();
        assert!(!index.has(Some(&second.app), &ids[0]));
        assert_eq!(index.apps[1].hidden, ids);
        // Replaced by something at the same place that is not the system's.
        let q = Question {
            identity: Identity::Own {
                path: "/usr/bin/true".into(),
                digest: vec![1],
            },
            items: ids.to_vec(),
        };
        let case = Case::load(s.clone(), q).unwrap();
        assert_eq!(case.mode, Mode::Changed);
        let Step::Done(a) = case.submit(&pw, &none, Policy::Password).unwrap() else {
            panic!()
        };
        assert_eq!(a.app, first.app);
    }
    #[test]
    fn a_new_password_has_twelve_characters() {
        let ok = |a: &str, b: &str| check_new(&Secret::from(a), &Secret::from(b));
        // Characters count, not bytes.
        let accents = "\u{e9}".repeat(12);
        assert!(ok("twelve chars", "twelve chars") && ok(&accents, &accents));
        assert!(!ok(&accents[..22], &accents[..22]));
        assert!(!ok("eleven char", "eleven char") && !ok("eleven char ", "eleven char "));
        assert!(!ok("twelve chars", "twelve charz"));
    }
    #[test]
    fn an_outdated_index_is_noticed() {
        let (_d, s) = store();
        let pw = Secret::from("fixture master password");
        let none = Secret::new();
        let g = s.guard().unwrap();
        let mut v = Vault::default();
        let key = s.create(&g, &v, &pw).unwrap();
        let before = std::fs::read(s.dir.join("index")).unwrap();
        let system = |p: &str| Identity::System(p.into());
        let at = system("/usr/bin/true");
        access::add(&s, &g, &mut v, &key, "A", at, Policy::Password).unwrap();
        v.seed = Secret::from("12345678901234567890");
        s.save(&g, &v, &key).unwrap();
        // The computer went down before the index was written.
        std::fs::write(s.dir.join("index"), before).unwrap();
        drop(g);
        for path in ["/usr/bin/true", "/usr/bin/false"] {
            let index = s.dir.join("index");
            let now = std::fs::read(&index).unwrap();
            let mut case = ask(&s, path, &[]);
            if path.ends_with("false") {
                assert!(case.code);
                case.code = false;
            } else {
                assert!(case.mode == Mode::New && !case.code);
            }
            let result = case.submit(&pw, &none, Policy::Password);
            assert!(matches!(result, Err(Error::Changed)), "{path}");
            assert!(path.ends_with("false") || std::fs::read(&index).unwrap() != now);
        }
        let case = ask(&s, "/usr/bin/true", &[]).again().unwrap();
        assert_eq!((case.mode, case.code), (Mode::Unlock, false));
        assert!(case.submit(&pw, &none, Policy::Password).is_ok());
    }
    #[test]
    fn all_keys_of_a_program_come_up_at_once() {
        let (_d, s) = store();
        let pw = Secret::from("fixture master password");
        let v = Vault {
            entries: vec![
                entry("Browser", &[("application", "chrome")], b"1"),
                entry("Portal", &[("app_id", "com.google.Chrome")], b"2"),
                entry("Other", &[("application", "chromium")], b"3"),
            ],
            ..Default::default()
        };
        let ids = [v.entries[1].id.clone()];
        s.create(&s.guard().unwrap(), &v, &pw).unwrap();
        let chrome = "/opt/google/chrome/chrome";
        // Before it names a single key, and with only one of them.
        for items in [&[][..], &ids] {
            let case = ask(&s, chrome, items);
            let step = case.submit(&pw, &Secret::new(), Policy::Password).unwrap();
            let Step::Share(offer) = step else { panic!() };
            assert_eq!(offer.names, ["Browser", "Portal"]);
            if !items.is_empty() {
                case.share(offer, true).unwrap();
            }
        }
        // Nothing is left to ask, also after the next login.
        let case = ask(&s, chrome, &ids);
        assert_eq!(case.mode, Mode::Unlock);
        let step = case.submit(&pw, &Secret::new(), Policy::Password).unwrap();
        assert!(matches!(step, Step::Done(_)));
    }
    #[test]
    fn a_wrong_code_is_told_from_a_wrong_password() {
        let (_d, s) = store();
        let pw = Secret::from("fixture master password");
        let v = Vault {
            seed: Secret::from("12345678901234567890"),
            ..Default::default()
        };
        s.create(&s.guard().unwrap(), &v, &pw).unwrap();
        let case = ask(&s, "/usr/bin/true", &[]);
        assert!(case.code && case.choices.contains(&Policy::Code));
        let submit = |c: &str| case.submit(&pw, &Secret::from(c), Policy::Code).map(|_| ());
        assert_eq!(submit("000"), Err(Error::Code));
        let now = crate::vault::code(&v.seed, crate::vault::step().unwrap());
        let now = now.expose_str().unwrap();
        submit(now).unwrap();
        let case = ask(&s, "/usr/bin/false", &[]);
        let again = case
            .submit(&pw, &Secret::from(now), Policy::Password)
            .map(|_| ());
        assert_eq!(again, Err(Error::Replay));
    }
}
