// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The window: collected keys, permissions of applications, taking over
//! another keyring, and the protection of the vault.
use crate::{
    crypto, daemon,
    identity::Identity,
    known::KNOWN,
    migrate::{Outcome, Report},
    parts::{Line, Picture},
    prompt::{check_new, policy_text},
    qr, screen,
    vault::{Error, Key, Policy, Result, Store},
    work::{self, Critical, Done, Job, Model, Situation},
};
use orbit_auth::Secret;
use orbit_i18n::{tr, trn, Language};
use orbit_kit::{
    geom::{Insets, Size},
    layout::{Axis, CrossAlign, Flex, Surface, Wrap},
    wayland::{self, WindowDesc},
    widgets::{
        Button, ButtonKind, ComboBox, GroupBox, Label, LabelStyle, Radio, RadioGroup, ScrollArea,
        TextField,
    },
    Action, ActionKind, App, WidgetId,
};
use orbit_lock::password::PasswordField;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// Without any input for this long, the window locks itself.
const IDLE: Duration = Duration::from_secs(300);
/// A shown value disappears again.
const SHOWN: Duration = Duration::from_secs(30);

#[derive(Clone, PartialEq)]
enum Page {
    Locked,
    Keys,
    Key(String),
    Edit(Option<String>),
    Value(String),
    Apps,
    App(String),
    AddApp,
    Suggest,
    Migrate,
    Security,
    Enroll,
    Password,
    Confirm,
}
#[derive(Clone)]
enum Cmd {
    Go(Page),
    Submit,
    Lock,
    Import,
    UnlockRing(usize),
    Switch(daemon::Choice),
    Share(String, String),
    Restore(String, usize),
    Launch(String),
    OpenOld,
    Ask(Critical),
}
struct Ui {
    store: Store,
    /// No vault yet.
    first: bool,
    key: Option<Arc<Key>>,
    model: Model,
    situation: Option<Situation>,
    page: Page,
    /// What the confirmation is about and where it came from.
    asked: Option<(Critical, Page)>,
    message: String,
    busy: bool,
    value: Zeroizing<String>,
    seed: Secret,
    recovery: Secret,
    offers: Vec<(usize, Policy, WidgetId)>,
    buttons: Vec<(WidgetId, Cmd)>,
    password: Option<WidgetId>,
    new: Option<WidgetId>,
    again: Option<WidgetId>,
    code: Option<WidgetId>,
    name: Option<WidgetId>,
    program: Option<WidgetId>,
    policies: Option<(WidgetId, Vec<Policy>)>,
    note: Option<WidgetId>,
    /// The page on screen and its scroll area.
    drawn: Option<(Page, WidgetId)>,
    policy: Policy,
    until: Instant,
    failures: u32,
}

/// Labels treat `&` as the mark of a shortcut.
fn plain(s: &str) -> String {
    s.replace('&', "&&")
}
fn note(a: &mut App, p: WidgetId, text: &str) -> WidgetId {
    a.add_child(p, Label::paragraph(text))
}
fn dim(a: &mut App, p: WidgetId, text: &str) -> WidgetId {
    a.add_child(p, Label::paragraph(text).style(LabelStyle::Dim))
}
fn group(a: &mut App, p: WidgetId, title: &str) -> WidgetId {
    let g = a.add_child(p, GroupBox::new(&plain(title)));
    let column = Flex::column().spacing(8.).cross(CrossAlign::Stretch);
    a.add_child(g, column)
}
fn row(a: &mut App, p: WidgetId) -> WidgetId {
    a.add_child(p, Wrap::new().spacing(8.))
}
fn secret(a: &mut App, id: Option<WidgetId>) -> Secret {
    id.and_then(|id| a.with_widget::<PasswordField, _>(id, |f, cx| f.take(cx)))
        .unwrap_or_default()
}
fn text(a: &App, id: Option<WidgetId>) -> String {
    id.and_then(|id| a.widget::<TextField>(id))
        .map(|f| f.text().trim().to_owned())
        .unwrap_or_default()
}
/// Local date and time to the minute.
fn date(at: u64) -> String {
    let Ok(at) = libc::time_t::try_from(at) else {
        return String::new();
    };
    if at == 0 {
        return "–".into();
    }
    // SAFETY: an all-zero tm is valid, and localtime_r only writes into it.
    let t = unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&at, &mut t);
        t
    };
    let (y, m, d) = (t.tm_year + 1900, t.tm_mon + 1, t.tm_mday);
    let (h, min) = (t.tm_hour, t.tm_min);
    match orbit_i18n::language() {
        Language::German => format!("{d:02}.{m:02}.{y}, {h:02}:{min:02}"),
        Language::English => format!("{y}-{m:02}-{d:02}, {h:02}:{min:02}"),
    }
}
fn outcome_text(o: Outcome) -> &'static str {
    match o {
        Outcome::Imported => tr("übernommen"),
        Outcome::Same => tr("übersprungen: bereits vorhanden"),
        Outcome::Volatile => tr("übersprungen: gilt nur für diese Sitzung"),
        Outcome::Locked => tr("fehlgeschlagen: Schlüsselbund gesperrt"),
        Outcome::Unreadable => tr("fehlgeschlagen: nicht lesbar"),
        Outcome::TooLarge => tr("fehlgeschlagen: größer als 256 KiB"),
        Outcome::Full => tr("fehlgeschlagen: Kryorbit ist voll"),
        Outcome::Unverified => tr("fehlgeschlagen: Kontrolle nach dem Speichern"),
    }
}
fn error_text(e: Error) -> &'static str {
    match e {
        Error::Auth => tr("Das Master-Passwort ist falsch."),
        Error::Code => tr("Der 2FA-Code ist falsch."),
        Error::Replay => tr("Dieser Code wurde schon verwendet. Bitte den nächsten abwarten."),
        Error::Invalid => tr("Die Eingaben sind unvollständig oder ungültig."),
        Error::Changed => tr("Die Daten haben sich inzwischen geändert. Bitte erneut versuchen."),
        Error::Busy => tr("Kryorbit ist gerade beschäftigt. Bitte noch einmal versuchen."),
        Error::Full => tr("Der Wert ist zu groß oder Kryorbit ist voll."),
        Error::Script => tr("Das ist ein Skript. Bitte das eigentliche Programm angeben."),
        Error::Seal => tr("Dauerhafte Freigaben sind auf diesem System nicht verfügbar. Bitte eine andere Freigabe wählen."),
        Error::Missing => tr("Kein anderer Schlüsselbund erreichbar."),
        Error::Cancelled => tr("Abgebrochen."),
        Error::Source => tr("Der bisherige Schlüsselbund antwortet nicht. Bitte erneut versuchen."),
        Error::Storage => tr("Lesen oder Speichern fehlgeschlagen. Zugriffsrechte und freien Speicher prüfen."),
    }
}
/// A secret to write down.
fn readable(a: &mut App, p: WidgetId, text: &[u8]) {
    let id = a.add_child(p, PasswordField::read_only(Secret::from_bytes(text)));
    a.with_widget::<PasswordField, _>(id, |f, cx| f.set_echo(cx, true));
}
/// "7 found, 7 imported, 0 skipped, 0 failed".
fn summary(r: &Report) -> String {
    tr!(
        "{a} gefunden · {b} übernommen · {c} übersprungen · {d} fehlgeschlagen",
        a = r.found(),
        b = r.imported(),
        c = r.skipped(),
        d = r.failed()
    )
}

impl Ui {
    fn new(store: Store) -> Result<Self> {
        Ok(Self {
            first: !store.exists()?,
            store,
            key: None,
            model: Model::default(),
            situation: None,
            page: Page::Locked,
            asked: None,
            message: String::new(),
            busy: false,
            value: Zeroizing::default(),
            seed: Secret::new(),
            recovery: Secret::new(),
            offers: vec![],
            buttons: vec![],
            password: None,
            new: None,
            again: None,
            code: None,
            name: None,
            program: None,
            policies: None,
            note: None,
            drawn: None,
            policy: Policy::Password,
            until: Instant::now() + IDLE,
            failures: 0,
        })
    }
    fn button(&mut self, a: &mut App, p: WidgetId, title: &str, c: Cmd) -> WidgetId {
        let mut b = Button::new(title);
        if matches!(c, Cmd::Submit) {
            b = b.kind(ButtonKind::Default);
        }
        let id = a.add_child(p, b);
        self.buttons.push((id, c));
        id
    }
    fn field(a: &mut App, p: WidgetId, label: &str) -> Option<WidgetId> {
        let id = a.add_child(p, PasswordField::new().placeholder(label));
        a.update_props(id, |p| p.min = Size::new(0., 34.));
        Some(id)
    }
    /// Submit and cancel at the end of a form.
    fn finish(&mut self, a: &mut App, p: WidgetId, title: &str, back: Page) {
        let r = row(a, p);
        self.button(a, r, title, Cmd::Submit);
        self.button(a, r, tr("Abbrechen"), Cmd::Go(back));
    }
    fn say(&mut self, a: &mut App, text: &str) {
        text.clone_into(&mut self.message);
        if let Some(id) = self.note {
            a.with_widget::<Label, _>(id, |l, cx| l.set_text(cx, text));
            a.update_props(id, |p| p.hidden = text.is_empty());
        }
    }

    fn draw(&mut self, a: &mut App) {
        // The same page again stays where it was scrolled to.
        let drawn = self.drawn.take().filter(|(p, _)| *p == self.page);
        let scroll = drawn.and_then(|(_, id)| a.widget::<ScrollArea>(id).cloned());
        if let Some(id) = a.root() {
            a.remove(id);
        }
        self.buttons.clear();
        self.offers.clear();
        self.policies = None;
        for f in [
            &mut self.password,
            &mut self.new,
            &mut self.again,
            &mut self.code,
            &mut self.name,
            &mut self.program,
        ] {
            *f = None;
        }
        let root = a.add(
            Flex::column()
                .cross(CrossAlign::Stretch)
                .surface(Surface::Window),
        );
        a.set_root(root);
        if self.key.is_some() {
            let bar = a.add_child(
                root,
                Flex::row()
                    .spacing(6.)
                    .padding(Insets::all(8.))
                    .cross(CrossAlign::Center)
                    .surface(Surface::Chrome),
            );
            let pages = [
                (tr("Schlüssel"), Page::Keys),
                (tr("Apps"), Page::Apps),
                (tr("Übernahme"), Page::Migrate),
                (tr("Sicherheit"), Page::Security),
            ];
            let here = match &self.page {
                Page::Confirm => self.asked.as_ref().map_or(&self.page, |(_, p)| p),
                p => p,
            };
            let here = match here {
                Page::Key(_) | Page::Edit(_) | Page::Value(_) => Page::Keys,
                Page::App(_) | Page::AddApp | Page::Suggest => Page::Apps,
                Page::Enroll | Page::Password => Page::Security,
                p => p.clone(),
            };
            for (title, page) in pages {
                let b = Button::new(title)
                    .kind(ButtonKind::Toggle)
                    .checked(page == here);
                self.buttons.push((a.add_child(bar, b), Cmd::Go(page)));
            }
            let gap = a.add_child(bar, Label::new(""));
            a.update_props(gap, |p| p.flex = 1.);
            self.button(a, bar, tr("Sperren"), Cmd::Lock);
        }
        let frame = Flex::column().padding(Insets::xy(16., 8.));
        let strip = a.add_child(root, frame.cross(CrossAlign::Stretch));
        let id = a.add_child(
            strip,
            Label::paragraph(&plain(&self.message)).style(LabelStyle::Bold),
        );
        let empty = self.message.is_empty();
        a.update_props(id, |p| p.hidden = empty);
        self.note = Some(id);
        let scroll = a.add_child(root, scroll.unwrap_or_else(ScrollArea::vertical));
        self.drawn = Some((self.page.clone(), scroll));
        a.update_props(scroll, |p| p.flex = 1.);
        let page = a.add_child(
            scroll,
            Flex::column()
                .spacing(12.)
                .padding(Insets::xy(16., 10.))
                .cross(CrossAlign::Stretch),
        );
        match self.page.clone() {
            Page::Locked => self.locked(a, page),
            Page::Keys => self.keys(a, page),
            Page::Key(id) => self.key(a, page, &id),
            Page::Edit(id) => self.edit(a, page, id),
            Page::Value(id) => self.shown(a, page, id),
            Page::Apps => self.apps(a, page),
            Page::App(id) => self.app(a, page, &id),
            Page::AddApp => self.add_app(a, page),
            Page::Suggest => self.suggest(a, page),
            Page::Migrate => self.migrate(a, page),
            Page::Security => self.security(a, page),
            Page::Enroll => self.enroll(a, page),
            Page::Password => self.new_password(a, page),
            Page::Confirm => self.confirm(a, page),
        }
        let first = [self.name, self.program, self.password, self.new, self.code];
        if let Some(id) = first.into_iter().flatten().next() {
            a.set_focus(Some(id));
        }
    }
    fn locked(&mut self, a: &mut App, p: WidgetId) {
        let title = if self.first {
            tr("Schlüsselbund einrichten")
        } else {
            tr("Schlüsselbund entsperren")
        };
        a.add_child(p, Label::new(title).style(LabelStyle::Heading));
        if self.first {
            note(a, p, tr("Kryorbit bewahrt Passwörter und Schlüssel von Programmen verschlüsselt auf diesem Computer auf. Ohne das Master-Passwort sind sie verloren, es lässt sich nicht zurücksetzen."));
            self.new = Self::field(a, p, tr("Neues Master-Passwort (mindestens 12 Zeichen)"));
            self.again = Self::field(a, p, tr("Master-Passwort wiederholen"));
        } else {
            self.password = Self::field(a, p, tr("Master-Passwort"));
            // Not known before the first unlock after an update.
            let two = self.store.index().map(|i| i.two);
            if two.unwrap_or(true) {
                let text = if two.is_ok() {
                    tr("2FA-Code oder Wiederherstellungscode")
                } else {
                    tr("2FA-Code, falls eingerichtet")
                };
                self.code = Self::field(a, p, text);
                dim(
                    a,
                    p,
                    tr("Der Wiederherstellungscode gilt einmal und schaltet 2FA ab."),
                );
            }
        }
        let r = row(a, p);
        let title = if self.first {
            tr("Einrichten")
        } else {
            tr("Entsperren")
        };
        self.button(a, r, title, Cmd::Submit);
    }

    fn keys(&mut self, a: &mut App, p: WidgetId) {
        note(a, p, tr("Diese Schlüssel gehören zum Tresor. Ein Programm erhält nur eine eigene Kopie, und nur nach einer Freigabe."));
        let r = row(a, p);
        self.button(
            a,
            r,
            tr("Schlüssel hinzufügen …"),
            Cmd::Go(Page::Edit(None)),
        );
        if self.model.keys.is_empty() {
            dim(a, p, tr("Noch keine Schlüssel. Unter „Übernahme“ lassen sich die Schlüssel aus GNOME Keyring übernehmen."));
        }
        for i in 0..self.model.keys.len() {
            let k = &self.model.keys[i];
            let (id, name) = (k.id.clone(), k.name.clone());
            let mut about = vec![];
            if !k.belongs.is_empty() {
                about.push(tr!(
                    "Wird verwendet von {apps}",
                    apps = k.belongs.join(", ")
                ));
            }
            about.push(if k.shared.is_empty() {
                tr("Für kein Programm freigegeben").to_owned()
            } else {
                tr!("Freigegeben für {apps}", apps = k.shared.join(", "))
            });
            let g = group(
                a,
                p,
                if name.is_empty() {
                    tr("Ohne Namen")
                } else {
                    &name
                },
            );
            let line = a.add_child(g, Line::new(0));
            dim(a, line, &plain(&about.join(" · ")));
            self.button(a, line, tr("Öffnen"), Cmd::Go(Page::Key(id)));
        }
    }
    fn key(&mut self, a: &mut App, p: WidgetId, id: &str) {
        let Some(k) = self.model.keys.iter().find(|k| k.id == id) else {
            return;
        };
        a.add_child(p, Label::paragraph(&plain(&k.name)).style(LabelStyle::Bold));
        let g = group(a, p, tr("Angaben"));
        if !k.origin.is_empty() {
            note(
                a,
                g,
                &plain(&tr!("Übernommen aus: {ring}", ring = k.origin)),
            );
        }
        if k.created > 0 {
            let line = tr!(
                "Erstellt: {a} · Geändert: {b}",
                a = date(k.created),
                b = date(k.modified)
            );
            note(a, g, &line);
        }
        for (key, value) in &k.attrs {
            dim(a, g, &plain(&format!("{key}: {value}")));
        }
        if !k.program.is_empty() {
            note(
                a,
                g,
                &plain(&tr!("Startprogramm: {path}", path = k.program)),
            );
        }
        let (program, service, automatic) = (!k.program.is_empty(), k.service, k.automatic);
        let share: Vec<_> = self
            .model
            .apps
            .iter()
            .filter(|x| !k.shared.contains(&x.shown.name) && !x.broken)
            .map(|x| (x.id.clone(), x.shown.name.clone()))
            .collect();
        let shared = k.shared.join(", ");
        let r = row(a, p);
        let ask = |c: Critical| Cmd::Ask(c);
        self.button(a, r, tr("Wert anzeigen …"), ask(Critical::Show(id.into())));
        self.button(
            a,
            r,
            tr("Bearbeiten …"),
            Cmd::Go(Page::Edit(Some(id.into()))),
        );
        self.button(a, r, tr("Löschen …"), ask(Critical::Delete(id.into())));
        if service {
            let g = group(a, p, tr("Freigaben"));
            if shared.is_empty() {
                note(a, g, tr("Für kein Programm freigegeben"));
            } else {
                note(a, g, &plain(&tr!("Freigegeben für {apps}", apps = shared)));
            }
            if !share.is_empty() {
                dim(a, g, tr("Eine Kopie geben an:"));
                let r = row(a, g);
                for (app, name) in share {
                    self.button(a, r, &plain(&name), Cmd::Share(id.into(), app));
                }
            }
        }
        if program {
            let g = group(a, p, tr("Programm mit diesem Schlüssel starten"));
            let r = row(a, g);
            self.button(a, r, tr("Starten"), Cmd::Launch(id.into()));
            if automatic {
                note(a, g, tr("Eine Startfreigabe ohne Abfrage ist aktiv."));
                self.button(
                    a,
                    r,
                    tr("Startfreigabe entziehen …"),
                    ask(Critical::Automatic(id.into())),
                );
            } else if !service {
                self.button(
                    a,
                    r,
                    tr("Start ohne Abfrage erlauben …"),
                    ask(Critical::Automatic(id.into())),
                );
            }
        }
        let r = row(a, p);
        self.button(a, r, tr("Zurück"), Cmd::Go(Page::Keys));
    }
    fn edit(&mut self, a: &mut App, p: WidgetId, id: Option<String>) {
        let old = id
            .as_ref()
            .and_then(|id| self.model.keys.iter().find(|k| k.id == *id));
        let title = if id.is_some() {
            tr("Schlüssel bearbeiten")
        } else {
            tr("Neuer Schlüssel")
        };
        a.add_child(p, Label::new(title).style(LabelStyle::Heading));
        let name = old.map_or("", |k| k.name.as_str());
        self.name = Some(a.add_child(p, TextField::new(name).placeholder(tr("Name"))));
        let label = if id.is_some() {
            tr("Neuer Wert (leer lassen, um ihn zu behalten)")
        } else {
            tr("Wert")
        };
        self.new = Self::field(a, p, label);
        if old.is_none_or(|k| !k.service) {
            let program = old.map_or("", |k| k.program.as_str());
            let field = TextField::new(program).placeholder(tr("/usr/bin/…"));
            self.program = Some(a.add_child(p, field));
            dim(a, p, tr("Optional: ein Programm, das Kryorbit mit diesem Schlüssel starten kann. Es muss dafür eingerichtet sein."));
        } else {
            dim(
                a,
                p,
                tr("Kopien, die Programme schon haben, ändern sich dadurch nicht."),
            );
        }
        let back = id.map_or(Page::Keys, Page::Key);
        self.finish(a, p, tr("Speichern"), back);
        a.set_focus(self.name);
    }
    fn shown(&mut self, a: &mut App, p: WidgetId, id: String) {
        a.add_child(
            p,
            Label::new(tr("Wert des Schlüssels")).style(LabelStyle::Heading),
        );
        dim(
            a,
            p,
            tr("Das Auge zeigt den Text. Nach 30 Sekunden wird er wieder verborgen."),
        );
        // One field holds only a line; long values go on below.
        let mut rest = self.value.as_str();
        for _ in 0..40 {
            if rest.is_empty() {
                break;
            }
            let end = rest.char_indices().nth(60).map_or(rest.len(), |(n, _)| n);
            let part = Secret::from(&rest[..end]);
            a.add_child(p, PasswordField::read_only(part));
            rest = &rest[end..];
        }
        if !rest.is_empty() {
            dim(
                a,
                p,
                tr("Der Wert ist länger und wird hier nicht vollständig angezeigt."),
            );
        }
        let r = row(a, p);
        self.button(a, r, tr("Zurück"), Cmd::Go(Page::Key(id)));
    }

    fn apps(&mut self, a: &mut App, p: WidgetId) {
        note(a, p, tr("Jedes Programm hat einen eigenen Bereich. Eines zu entsperren, öffnet kein anderes."));
        let r = row(a, p);
        if !self.model.suggestions().is_empty() {
            self.button(
                a,
                r,
                tr("Bekannte Programme freigeben …"),
                Cmd::Go(Page::Suggest),
            );
        }
        self.button(a, r, tr("Programm hinzufügen …"), Cmd::Go(Page::AddApp));
        if self.model.apps.is_empty() {
            dim(a, p, tr("Noch keine Freigaben. Programme fragen selbst danach, wenn sie einen Schlüssel brauchen."));
        }
        for i in 0..self.model.apps.len() {
            let x = &self.model.apps[i];
            let id = x.id.clone();
            let state = if x.broken {
                tr("Beschädigt").to_owned()
            } else {
                let n = trn!("{n} Schlüssel", "{n} Schlüssel", x.items.len());
                format!("{} · {n}", policy_text(x.policy))
            };
            let (name, icon) = (x.shown.name.clone(), x.shown.icon.clone());
            let detail = x.identity.detail();
            let g = group(a, p, &name);
            let line = a.add_child(g, Line::new(1));
            a.add_child(line, Picture::new(&icon, 32.));
            let col = a.add_child(line, Flex::column().spacing(4.).cross(CrossAlign::Stretch));
            note(a, col, &state);
            dim(a, col, &plain(&detail));
            self.button(a, line, tr("Verwalten"), Cmd::Go(Page::App(id)));
        }
    }
    fn app(&mut self, a: &mut App, p: WidgetId, id: &str) {
        let Some(i) = self.model.apps.iter().position(|x| x.id == id) else {
            return;
        };
        let x = &self.model.apps[i];
        let name = plain(&x.shown.name);
        a.add_child(p, Label::paragraph(&name).style(LabelStyle::Bold));
        dim(a, p, &plain(&x.identity.detail()));
        if x.broken {
            note(a, p, tr("Der Bereich dieses Programms ist beschädigt. Kryorbit ändert nichts daran. Unter „Übernahme“ steht, wo Sicherungen liegen."));
        }
        let g = group(a, p, tr("Zugriff"));
        let choices = self.choices(&self.model.apps[i].identity);
        let now = self.model.apps[i].policy;
        self.policy_group(a, g, choices, now);
        if self.model.apps[i].identity.interpreter() {
            dim(a, g, tr("Dieses Programm führt andere Programme oder Skripte aus. Die Freigabe gilt für alle davon."));
        }
        let g = group(a, p, tr("Schlüssel dieses Programms"));
        if self.model.apps[i].items.is_empty() {
            dim(a, g, tr("Keine"));
        }
        for (name, at) in &self.model.apps[i].items {
            note(a, g, &plain(&format!("{name} · {}", date(*at))));
        }
        if !self.model.apps[i].old.is_empty() {
            let g = group(a, p, tr("Ersetzte und gelöschte Werte"));
            dim(a, g, tr("Wenn ein Programm nach einem Fehler frühere Daten nicht mehr lesen kann, hilft oft der vorige Wert."));
            for n in (0..self.model.apps[i].old.len()).rev() {
                let (name, at) = self.model.apps[i].old[n].clone();
                let line = row(a, g);
                a.add_child(line, Label::new(&plain(&format!("{name} · {}", date(at)))));
                self.button(a, line, tr("Wiederherstellen"), Cmd::Restore(id.into(), n));
            }
        }
        let r = row(a, p);
        self.button(a, r, tr("Zurück"), Cmd::Go(Page::Apps));
        let c = Cmd::Ask(Critical::Remove(id.into()));
        self.button(a, r, tr("Freigabe entziehen …"), c);
    }
    fn choices(&self, identity: &Identity) -> Vec<Policy> {
        let mut list = vec![Policy::Password];
        if self.model.two {
            list.push(Policy::Code);
        }
        if identity.may_skip_password() {
            list.push(Policy::Always);
        }
        list
    }
    fn policy_group(&mut self, a: &mut App, p: WidgetId, list: Vec<Policy>, now: Policy) {
        let g = a.add_child(p, RadioGroup::new(Axis::Vertical));
        for x in &list {
            a.add_child(g, Radio::new(policy_text(*x)).checked(*x == now));
        }
        let at = list.iter().position(|x| *x == now);
        a.with_widget::<RadioGroup, _>(g, |g, cx| g.select(cx, at));
        dim(a, p, tr("„Dauerhaft“ gilt auch bei gesperrtem Kryorbit. Der Schlüssel des Programms ist dann nur noch durch die Anmeldung am Benutzerkonto geschützt."));
        self.policies = Some((g, list));
    }
    fn add_app(&mut self, a: &mut App, p: WidgetId) {
        a.add_child(
            p,
            Label::new(tr("Programm hinzufügen")).style(LabelStyle::Heading),
        );
        note(a, p, tr("Normalerweise fragt ein Programm selbst nach einer Freigabe. Hier lässt sie sich vorher einrichten."));
        self.program = Some(a.add_child(p, TextField::new("").placeholder(tr("/usr/bin/…"))));
        self.policy = Policy::Password;
        let mut list = vec![Policy::Password];
        if self.model.two {
            list.push(Policy::Code);
        }
        list.push(Policy::Always);
        self.policy_group(a, p, list, Policy::Password);
        self.password = Self::field(a, p, tr("Master-Passwort"));
        self.finish(a, p, tr("Hinzufügen"), Page::Apps);
    }
    fn suggest(&mut self, a: &mut App, p: WidgetId) {
        a.add_child(
            p,
            Label::new(tr("Bekannte Programme freigeben")).style(LabelStyle::Heading),
        );
        note(a, p, tr("Für diese Programme liegen passende Schlüssel vor. Jedes erhält eine Kopie der eigenen Schlüssel und behält so Anmeldungen und Daten."));
        for s in self.model.suggestions() {
            let k = &KNOWN[s.known];
            let g = group(a, p, k.name);
            let count = trn!("{n} Schlüssel", "{n} Schlüssel", s.keys);
            dim(a, g, &format!("{} · {count}", k.path));
            let mut list = vec![Policy::Password, Policy::Always];
            if self.model.two {
                list.insert(1, Policy::Code);
            }
            let mut names: Vec<_> = list.iter().map(|x| policy_text(*x)).collect();
            names.push(tr("Nicht freigeben"));
            // Browsers are started all the time; the rest asks once.
            let default = if s.known == 0 { list.len() - 1 } else { 0 };
            let combo = ComboBox::new(&names).selected(default).width(420.);
            let id = a.add_child(g, combo);
            self.offers.push((s.known, Policy::Password, id));
        }
        dim(a, p, tr("„Dauerhaft“ gilt auch bei gesperrtem Kryorbit. Der Schlüssel des Programms ist dann nur noch durch die Anmeldung am Benutzerkonto geschützt."));
        self.password = Self::field(a, p, tr("Master-Passwort"));
        self.finish(a, p, tr("Freigeben"), Page::Apps);
    }

    fn migrate(&mut self, a: &mut App, p: WidgetId) {
        let g = group(a, p, tr("1. Schlüssel übernehmen"));
        note(a, g, tr("Kryorbit kopiert alle Schlüssel mit ihren Angaben. Die Originale bleiben unverändert. Vorher werden die Dateien von GNOME Keyring gesichert."));
        let mut ready = false;
        match self.situation.as_ref().map(|s| &s.rings) {
            None => {
                dim(a, g, tr("Der bisherige Schlüsselbund wird gelesen …"));
            }
            Some(None) if self.situation.as_ref().is_some_and(|s| s.closed) => {
                dim(
                    a,
                    g,
                    tr("GNOME Keyring ruht, solange Kryorbit der Schlüsseldienst ist."),
                );
                let r = row(a, g);
                self.button(a, r, tr("Weitere Schlüssel übernehmen …"), Cmd::OpenOld);
            }
            Some(None) => {
                dim(a, g, tr("Es ist kein anderer Schlüsselbund erreichbar."));
            }
            Some(Some(rings)) => {
                let list: Vec<_> = rings
                    .iter()
                    .map(|r| (r.name.clone(), r.locked, r.keys))
                    .collect();
                for (i, (name, locked, keys)) in list.into_iter().enumerate() {
                    let line = row(a, g);
                    let mut about = trn!(
                        "{name}: {n} Schlüssel",
                        "{name}: {n} Schlüssel",
                        keys,
                        name = name
                    );
                    if locked {
                        about = tr!("{name}: gesperrt", name = name);
                    }
                    a.add_child(line, Label::new(&plain(&about)));
                    if locked {
                        self.button(a, line, tr("Entsperren …"), Cmd::UnlockRing(i));
                    }
                    ready |= keys > 0 && !locked;
                }
            }
        }
        if ready {
            let r = row(a, g);
            self.button(a, r, tr("Alle Schlüssel übernehmen"), Cmd::Import);
        }
        if let Some(r) = self.model.report.clone() {
            self.report(a, p, &r);
        }
        let imported = self.model.report.is_some();
        let g = group(a, p, tr("2. Programme freigeben"));
        if !imported {
            dim(
                a,
                g,
                tr("Nach der Übernahme stehen hier Programme, zu denen Schlüssel passen."),
            );
        } else if self.model.suggestions().is_empty() {
            dim(a, g, tr("Für die übernommenen Schlüssel sind keine weiteren Vorschläge offen. Andere Programme fragen selbst."));
        } else {
            note(
                a,
                g,
                tr("Danach starten die gewählten Programme mit ihren bisherigen Anmeldungen."),
            );
            let r = row(a, g);
            self.button(
                a,
                r,
                tr("Bekannte Programme freigeben …"),
                Cmd::Go(Page::Suggest),
            );
        }
        let g = group(a, p, tr("3. Kryorbit als Schlüsseldienst verwenden"));
        let Some(s) = &self.situation else { return };
        let text = match (s.active, s.serving) {
            (true, daemon::Serving::Kryorbit) => tr(
                "Kryorbit ist der Schlüsseldienst dieser Sitzung und startet bei jeder Anmeldung.",
            ),
            (true, _) => tr("Kryorbit ist gewählt und übernimmt mit der nächsten Anmeldung."),
            (false, _) => tr("Programme verwenden zurzeit GNOME Keyring."),
        };
        note(a, g, text);
        let (active, other) = (s.active, s.closed || s.rings.is_some());
        if active {
            if other {
                let r = row(a, g);
                self.button(
                    a,
                    r,
                    tr("Zurück zu GNOME Keyring"),
                    Cmd::Switch(daemon::Choice::Gnome),
                );
                dim(a, g, tr("Neue und geänderte Schlüssel der Programme werden dabei zusätzlich nach GNOME Keyring kopiert. Dort wird nichts ersetzt."));
            }
        } else {
            if !imported {
                dim(a, g, tr("Zuerst die Schlüssel übernehmen. Sonst finden Programme ihre bisherigen Anmeldungen nicht."));
            }
            let complete = self.model.report.as_ref().is_some_and(Report::complete);
            if imported && !complete {
                dim(a, g, tr("Nicht alle Schlüssel wurden übernommen. Was im Bericht fehlt, ist nach der Umstellung für Programme nicht erreichbar."));
            }
            if imported {
                let text = tr("Kryorbit jetzt verwenden");
                let r = row(a, g);
                self.button(a, r, text, Cmd::Switch(daemon::Choice::Kryorbit));
                dim(a, g, tr("Geöffnete Programme danach neu starten. GNOME Keyring bleibt mit allen Originalen installiert."));
            }
        }
    }
    fn report(&mut self, a: &mut App, p: WidgetId, r: &Report) {
        let g = group(a, p, &tr!("Bericht vom {date}", date = date(r.at)));
        a.add_child(g, Label::paragraph(&summary(r)).style(LabelStyle::Bold));
        for line in &r.lines {
            let name = if line.name.is_empty() {
                tr("Ohne Namen")
            } else {
                &line.name
            };
            note(
                a,
                g,
                &plain(&format!("{name} – {}", outcome_text(line.outcome))),
            );
        }
        for ring in &r.locked {
            note(
                a,
                g,
                &plain(&tr!("{name}: gesperrt, Inhalt unbekannt", name = ring)),
            );
        }
        if r.failed() > 0 || !r.locked.is_empty() {
            dim(a, g, tr("Was fehlt, bleibt in GNOME Keyring. Gesperrte Schlüsselbunde vorher entsperren. Andere Schlüssel sind oft nach der nächsten Anmeldung lesbar."));
        }
        if r.complete() {
            dim(a, g, tr("Alle übernommenen Schlüssel wurden nach dem Speichern von der Festplatte gelesen und verglichen."));
        }
        let dir = self.store.dir.join("backup").join(&r.backup);
        dim(
            a,
            g,
            &plain(&tr!("Sicherung: {path}", path = dir.display())),
        );
    }

    fn security(&mut self, a: &mut App, p: WidgetId) {
        let g = group(a, p, tr("Master-Passwort"));
        note(
            a,
            g,
            tr("Es verschlüsselt den Tresor und lässt sich nicht zurücksetzen."),
        );
        let r = row(a, g);
        self.button(a, r, tr("Passwort ändern …"), Cmd::Go(Page::Password));
        let g = group(a, p, tr("Zweiter Faktor (2FA)"));
        if self.model.two {
            note(
                a,
                g,
                tr("Aktiv. Kryorbit und neue Freigaben verlangen zusätzlich einen Code."),
            );
            let r = row(a, g);
            self.button(a, r, tr("2FA abschalten …"), Cmd::Ask(Critical::DisableTwo));
        } else {
            note(a, g, tr("Nicht aktiv. Mit einer Authenticator-App verlangen Kryorbit und neue Freigaben zusätzlich einen Code."));
            let r = row(a, g);
            self.button(a, r, tr("2FA einrichten …"), Cmd::Go(Page::Enroll));
        }
        dim(a, g, tr("Der Code schützt die Bedienung an diesem Computer. Kopierte Tresor-Dateien schützt allein das Master-Passwort."));
        let g = group(a, p, tr("Automatisch sperren"));
        note(a, g, tr("Dieses Fenster sperrt sich nach fünf Minuten ohne Eingabe und mit dem Bildschirm. Mit dem Bildschirm werden auch alle Programme gesperrt, die nicht dauerhaft freigegeben sind."));
    }
    fn enroll(&mut self, a: &mut App, p: WidgetId) {
        a.add_child(
            p,
            Label::new(tr("2FA einrichten")).style(LabelStyle::Heading),
        );
        note(a, p, tr("Den Code mit einer Authenticator-App scannen und die angezeigten sechs Ziffern eingeben."));
        let seed = crypto::base32(self.seed.expose());
        let uri = Zeroizing::new(format!(
            "otpauth://totp/PinkStarOS:Kryorbit?secret={}&issuer=PinkStarOS",
            seed.as_str()
        ));
        let line = a.add_child(p, Line::new(1));
        a.add_child(line, qr::QrView::new(&uri));
        let col = a.add_child(line, Flex::column().spacing(8.).cross(CrossAlign::Stretch));
        a.add_child(
            col,
            Label::new(tr("Wiederherstellungscode")).style(LabelStyle::Bold),
        );
        note(a, col, tr("Ohne das Telefon öffnet nur er den Tresor. Bitte aufschreiben und getrennt aufbewahren. Beide Zeilen gehören ohne Leerzeichen zusammen."));
        for part in self.recovery.expose().chunks(13) {
            readable(a, col, part);
        }
        note(
            a,
            p,
            tr("Ohne Kamera diesen Schlüssel in der App eintragen:"),
        );
        // Apps ignore the spaces.
        let mut groups = Zeroizing::new(Vec::with_capacity(40));
        for part in seed.as_bytes().chunks(4) {
            if !groups.is_empty() {
                groups.push(b' ');
            }
            groups.extend_from_slice(part);
        }
        readable(a, p, &groups);
        self.code = Self::field(a, p, tr("Sechsstelliger Code"));
        self.finish(a, p, tr("2FA einschalten"), Page::Security);
    }
    fn new_password(&mut self, a: &mut App, p: WidgetId) {
        a.add_child(
            p,
            Label::new(tr("Master-Passwort ändern")).style(LabelStyle::Heading),
        );
        self.password = Self::field(a, p, tr("Bisheriges Master-Passwort"));
        self.new = Self::field(a, p, tr("Neues Master-Passwort (mindestens 12 Zeichen)"));
        self.again = Self::field(a, p, tr("Master-Passwort wiederholen"));
        dim(
            a,
            p,
            tr("Sicherungen von früher öffnet weiterhin nur das bisherige Passwort."),
        );
        self.finish(a, p, tr("Passwort ändern"), Page::Security);
    }
    fn confirm(&mut self, a: &mut App, p: WidgetId) {
        let Some((what, back)) = self.asked.clone() else {
            return;
        };
        let key = |id: &str| {
            let k = self.model.keys.iter().find(|k| k.id == id);
            plain(k.map_or("", |k| &k.name))
        };
        let app = |id: &str| {
            let x = self.model.apps.iter().find(|x| x.id == id);
            plain(x.map_or("", |x| &x.shown.name))
        };
        let (title, name, text, button) = match &what {
            Critical::Show(id) => (tr("Wert anzeigen"), key(id), "", tr("Anzeigen")),
            Critical::Delete(id) => (
                tr("Schlüssel löschen?"),
                key(id),
                tr("Der Schlüssel wird endgültig aus dem Tresor entfernt. Kopien, die Programme schon haben, bleiben erhalten."),
                tr("Endgültig löschen"),
            ),
            Critical::Always(id) => (
                tr("Dauerhaft ohne Abfrage erlauben?"),
                app(id),
                tr("Das Programm liest und schreibt seine eigenen Schlüssel dann auch bei gesperrtem Kryorbit. Schadprogramme im selben Benutzerkonto könnten sie ebenfalls erreichen."),
                tr("Dauerhaft erlauben"),
            ),
            Critical::Remove(id) => (
                tr("Freigabe entziehen?"),
                app(id),
                tr("Das Programm muss danach neu um Erlaubnis fragen. Seine Schlüssel bleiben im Tresor erhalten."),
                tr("Freigabe entziehen"),
            ),
            Critical::Automatic(id) => (
                tr("Startfreigabe ändern?"),
                key(id),
                tr("Mit Startfreigabe gibt es im Startmenü einen Eintrag, der das Programm ohne Abfrage mit diesem Schlüssel startet. Die Kopie dafür schützt nur das Benutzerkonto."),
                tr("Ändern"),
            ),
            Critical::DisableTwo => (
                tr("2FA abschalten?"),
                String::new(),
                tr("Danach genügt das Master-Passwort. Programme, die einen Code verlangen, fragen nur noch nach dem Passwort."),
                tr("2FA abschalten"),
            ),
            Critical::Add(..) | Critical::Grants(_) | Critical::Password(_) => return,
        };
        a.add_child(p, Label::new(title).style(LabelStyle::Heading));
        for (line, style) in [
            (name.as_str(), LabelStyle::Bold),
            (text, LabelStyle::Normal),
        ] {
            if !line.is_empty() {
                a.add_child(p, Label::paragraph(line).style(style));
            }
        }
        self.password = Self::field(a, p, tr("Master-Passwort"));
        self.finish(a, p, button, back);
    }

    fn lock(&mut self, why: &str) {
        self.key = None;
        self.model = Model::default();
        self.situation = None;
        self.asked = None;
        self.value = Zeroizing::default();
        self.seed.clear();
        self.recovery.clear();
        self.page = Page::Locked;
        why.clone_into(&mut self.message);
    }
    fn go(&mut self, page: Page) -> Result<Option<Job>> {
        self.message.clear();
        self.value = Zeroizing::default();
        self.seed.clear();
        self.recovery.clear();
        if page == Page::Enroll {
            self.seed = Secret::from_bytes(&crypto::random::<20>()?[..]);
            let code = crypto::base32(&crypto::random::<16>()?[..]);
            self.recovery = Secret::from_bytes(code.as_bytes());
        }
        let look = page == Page::Migrate;
        self.page = page;
        Ok(look.then_some(Job::Look(false)))
    }
    /// Turns a click into a job, or into a message for the user.
    fn act(&mut self, a: &mut App, cmd: Cmd) -> std::result::Result<Option<Job>, &'static str> {
        let job = match cmd {
            Cmd::Go(page) => {
                let job = self.go(page).map_err(error_text)?;
                self.draw(a);
                return Ok(job);
            }
            Cmd::Lock => {
                self.lock("");
                self.draw(a);
                return Ok(None);
            }
            Cmd::Ask(what) => {
                let from = self.page.clone();
                self.go(Page::Confirm).map_err(error_text)?;
                self.asked = Some((what, from));
                self.draw(a);
                return Ok(None);
            }
            Cmd::Import => Job::Import,
            Cmd::UnlockRing(i) => Job::UnlockRing(i),
            Cmd::Switch(c) => Job::Switch(c),
            Cmd::Share(key, app) => Job::Share { app, key },
            Cmd::Restore(app, n) => Job::Restore(app, n),
            Cmd::Launch(id) => Job::Launch(id),
            Cmd::OpenOld => Job::Look(true),
            Cmd::Submit => return self.submit(a).map(Some),
        };
        Ok(Some(job))
    }
    /// The first field that still needs something.
    fn missing(&self, a: &App) -> Option<WidgetId> {
        let keeps = matches!(self.page, Page::Edit(Some(_)));
        // The code may be one that was never set up.
        let unsure = self.page == Page::Locked && self.store.index().is_err();
        [self.password, self.new, self.again, self.code]
            .into_iter()
            .filter(|f| !(keeps && *f == self.new || unsure && *f == self.code))
            .flatten()
            .find(|id| {
                a.widget::<PasswordField>(*id)
                    .is_some_and(PasswordField::is_empty)
            })
    }
    fn submit(&mut self, a: &mut App) -> std::result::Result<Job, &'static str> {
        if let Some(id) = self.missing(a) {
            a.set_focus(Some(id));
            return Err(tr("Bitte alle Felder ausfüllen."));
        }
        let pw = secret(a, self.password);
        let new = secret(a, self.new);
        if self.again.is_some() && !check_new(&new, &secret(a, self.again)) {
            a.set_focus(self.new);
            return Err(tr("Mindestens 12 Zeichen und zweimal dieselbe Eingabe."));
        }
        let code = secret(a, self.code);
        Ok(match self.page.clone() {
            Page::Locked if self.first => Job::Setup(new),
            Page::Locked => Job::Unlock(pw, code),
            Page::Edit(id) => Job::Save {
                id,
                name: text(a, self.name),
                value: (!new.is_empty()).then_some(new),
                program: text(a, self.program),
            },
            Page::AddApp => Job::Confirmed(pw, Critical::Add(text(a, self.program), self.policy)),
            Page::Suggest => {
                let mut list = vec![];
                for (known, _, id) in &self.offers {
                    let at = a.widget::<ComboBox>(*id).and_then(ComboBox::selection);
                    let all = [Policy::Password, Policy::Code, Policy::Always];
                    let mut all = all
                        .into_iter()
                        .filter(|p| self.model.two || *p != Policy::Code);
                    if let Some(p) = at.and_then(|i| all.nth(i)) {
                        list.push((*known, p));
                    }
                }
                if list.is_empty() {
                    return Err(tr("Kein Programm ausgewählt."));
                }
                Job::Confirmed(pw, Critical::Grants(list))
            }
            Page::Enroll => {
                let copy = |s: &Secret| Secret::from_bytes(s.expose());
                Job::Enroll(copy(&self.seed), copy(&self.recovery), code)
            }
            Page::Password => Job::Confirmed(pw, Critical::Password(Arc::new(new))),
            Page::Confirm => {
                let (what, _) = self.asked.clone().ok_or(tr("Abgebrochen."))?;
                Job::Confirmed(pw, what)
            }
            _ => return Err(tr("Abgebrochen.")),
        })
    }
    /// The result of a job. Returns one that should follow.
    fn done(&mut self, a: &mut App, result: Result<Done>) -> Option<Job> {
        let mut next = None;
        match result {
            // What nobody waits for must not disturb an input.
            Ok(Done::Reloaded(model)) => {
                self.model = model;
                if self.shows() && !self.busy {
                    self.draw(a);
                }
            }
            Ok(Done::Situation(s)) if !self.busy => {
                self.situation = Some(s);
                if self.page == Page::Migrate {
                    self.draw(a);
                }
            }
            Ok(done) => {
                self.failures = 0;
                next = self.apply(done);
                self.draw(a);
            }
            // Another window or the terminal changed the password.
            Err(Error::Changed) if self.key.is_some() && self.stale() => {
                self.lock(tr(
                    "Der Tresor wurde an anderer Stelle geändert. Bitte neu entsperren.",
                ));
                self.draw(a);
            }
            Err(e) => {
                if matches!(e, Error::Auth | Error::Code) {
                    self.failures += 1;
                }
                // Not again every second.
                self.model.stamp = self.store.stamp();
                self.say(a, error_text(e));
                let field = if matches!(e, Error::Code | Error::Replay) && self.password.is_none() {
                    self.code
                } else {
                    self.password.or(self.code)
                };
                if field.is_some() {
                    a.set_focus(field);
                }
                if self.page == Page::Migrate {
                    next = Some(Job::Look(false));
                }
            }
        }
        next
    }
    fn stale(&self) -> bool {
        let Some(key) = &self.key else { return false };
        let load = || self.store.load(&self.store.guard()?, key);
        load().is_err()
    }
    fn apply(&mut self, done: Done) -> Option<Job> {
        self.message.clear();
        match done {
            Done::Reloaded(model) => self.model = model,
            Done::Opened(key, model) => {
                let start = self.key.replace(key).is_none();
                self.model = model;
                if !start {
                    self.page = Page::Security;
                    self.message = tr("Das Master-Passwort wurde geändert.").into();
                } else if std::mem::take(&mut self.first) || self.model.keys.is_empty() {
                    // Most likely what one came for.
                    self.page = Page::Migrate;
                    return Some(Job::Look(false));
                } else {
                    self.page = Page::Keys;
                }
            }
            Done::Model(model) => {
                let was = std::mem::replace(&mut self.model, model);
                self.page = match (&self.page, self.asked.take()) {
                    (Page::Confirm, Some((what, back))) => match what {
                        Critical::Delete(_) => Page::Keys,
                        Critical::Remove(_) => Page::Apps,
                        _ => back,
                    },
                    (Page::Edit(Some(id)), _) => Page::Key(id.clone()),
                    (Page::Edit(None), _) => Page::Keys,
                    (Page::AddApp | Page::Suggest, _) => {
                        let n = self.model.apps.len() - was.apps.len().min(self.model.apps.len());
                        self.message =
                            trn!("{n} Programm freigegeben.", "{n} Programme freigegeben.", n);
                        Page::Apps
                    }
                    (Page::Enroll, _) => {
                        self.message = tr("2FA ist jetzt aktiv.").into();
                        Page::Security
                    }
                    (page, _) => {
                        self.message = tr("Gespeichert.").into();
                        page.clone()
                    }
                };
            }
            Done::Value(value) => {
                self.value = value;
                if let Some((Critical::Show(id), _)) = self.asked.take() {
                    self.page = Page::Value(id);
                }
                self.until = Instant::now() + SHOWN;
            }
            Done::Situation(s) => self.situation = Some(s),
            Done::Imported(model, report) => {
                self.model = model;
                self.message = summary(&report);
                return Some(Job::Look(false));
            }
            Done::Switched(s, n) => {
                self.message = match (s.active, s.serving) {
                    (true, daemon::Serving::Kryorbit) => tr("Kryorbit ist jetzt der Schlüsseldienst.").into(),
                    (true, _) => tr("Kryorbit übernimmt mit der nächsten Anmeldung.").into(),
                    (false, _) => trn!(
                        "GNOME Keyring ist wieder der Schlüsseldienst. {n} Schlüssel zurückkopiert.",
                        "GNOME Keyring ist wieder der Schlüsseldienst. {n} Schlüssel zurückkopiert.",
                        n
                    ),
                };
                self.situation = Some(s);
            }
            Done::Launched => self.message = tr("Das Programm wurde gestartet.").into(),
        }
        None
    }
    /// Pages without input can be drawn again at any time.
    fn shows(&self) -> bool {
        matches!(
            self.page,
            Page::Keys | Page::Key(_) | Page::Apps | Page::App(_) | Page::Migrate
        )
    }
    /// The service changed something these pages show.
    fn outdated(&self) -> bool {
        self.key.is_some() && !self.busy && self.shows() && self.store.stamp() != self.model.stamp
    }
    fn set_busy(&mut self, a: &mut App, on: bool) {
        self.busy = on;
        let fields = [
            self.password,
            self.new,
            self.again,
            self.code,
            self.name,
            self.program,
        ];
        let radios = self.policies.as_ref().map(|(id, _)| *id);
        let ids = self.buttons.iter().map(|(id, _)| *id);
        let ids: Vec<_> = ids
            .chain(fields.into_iter().flatten())
            .chain(radios)
            .collect();
        for id in ids {
            a.update_props(id, |p| p.disabled = on);
        }
    }
    fn waiting(job: &Job) -> &'static str {
        match job {
            Job::Import => tr("Schlüssel werden übernommen und geprüft …"),
            Job::Look(_) | Job::Reload => "",
            Job::Switch(_) => tr("Der Schlüsseldienst wird umgestellt …"),
            Job::UnlockRing(_) => tr("Der bisherige Schlüsselbund fragt nach seinem Passwort …"),
            _ => tr("Einen Moment …"),
        }
    }
    /// The job a user action starts, if any.
    fn action(&mut self, a: &mut App, e: &Action) -> Option<Job> {
        if self.busy {
            return None;
        }
        if !matches!(self.page, Page::Value(_)) {
            self.until = Instant::now() + IDLE;
        }
        let at = Some(e.source);
        if let (ActionKind::Selected(Some(i)), Some((g, list))) = (&e.kind, &self.policies) {
            if e.source != *g {
                return None;
            }
            let policy = *list.get(*i)?;
            let Page::App(id) = self.page.clone() else {
                self.policy = policy;
                return None;
            };
            let now = self.model.apps.iter().find(|x| x.id == id)?.policy;
            return if policy == now {
                None
            } else if policy == Policy::Always {
                self.act(a, Cmd::Ask(Critical::Always(id))).ok().flatten()
            } else {
                Some(Job::Policy(id, policy))
            };
        }
        let form = [
            self.password,
            self.new,
            self.again,
            self.code,
            self.name,
            self.program,
        ];
        let enter =
            matches!(e.kind, ActionKind::Clicked | ActionKind::Submitted(_)) && form.contains(&at);
        if !enter && !matches!(e.kind, ActionKind::Clicked | ActionKind::Toggled(_)) {
            return None;
        }
        // Enter goes on to the next empty field first.
        if enter {
            if let Some(next) = self.missing(a).filter(|id| Some(*id) != at) {
                a.set_focus(Some(next));
                return None;
            }
        }
        let find =
            |(id, c): &&(WidgetId, Cmd)| Some(*id) == at || (enter && matches!(c, Cmd::Submit));
        let cmd = self.buttons.iter().find(find).map(|(_, c)| c.clone())?;
        match self.act(a, cmd) {
            Ok(job) => job,
            Err(text) => {
                self.say(a, text);
                None
            }
        }
    }
}

pub fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let settings = orbit_settings::Store::from_env();
    let store = Store::open(Store::default_dir())
        .map_err(|_| tr("Der Speicher von Kryorbit ist nicht zugänglich oder nicht geschützt."))?;
    let ui = Ui::new(store).map_err(error_text)?;
    // GNOME Keyring was started from here.
    let opened = Rc::new(Cell::new(false));
    let left = opened.clone();
    wayland::run(move |rt| {
        orbit_look::follow(rt, |t| t)?;
        let size = Size::new(760., 720.);
        let mut desc = WindowDesc::toplevel("Kryorbit", "org.pinkstaros.Kryorbit", size);
        desc.min_size = Some(Size::new(560., 420.));
        let ui = Rc::new(RefCell::new(ui));
        let w = rt.open_window(desc, |a| ui.borrow_mut().draw(a))?;
        // The key it ran with, and whether nobody waits for it.
        type Message = (Option<Arc<Key>>, bool, Result<Done>);
        type Start = Rc<dyn Fn(&mut wayland::Runtime, &mut Ui, Job)>;
        let start: Rc<RefCell<Option<Start>>> = Rc::default();
        let (state, again) = (ui.clone(), start.clone());
        let tx = rt.channel(move |rt, (key, quiet, result): Message| {
            let mut u = state.borrow_mut();
            if !quiet {
                u.busy = false;
                if let Some(a) = rt.ui(w) {
                    u.set_busy(a, false);
                }
            }
            // Locked meanwhile: what was read belongs to nobody any more.
            let same = match (&key, &u.key) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if !same {
                return;
            }
            let next = rt.ui(w).and_then(|a| u.done(a, result));
            let start = again.borrow().clone();
            if let (Some(job), Some(start)) = (next, start) {
                start(rt, &mut u, job);
            }
        })?;
        let seen = opened.clone();
        *start.borrow_mut() = Some(Rc::new(move |rt, u, job| {
            if matches!(job, Job::Look(true) | Job::UnlockRing(_) | Job::Switch(_)) {
                seen.set(true);
            }
            let quiet = matches!(job, Job::Look(_) | Job::Reload);
            if let (Some(a), false) = (rt.ui(w), quiet) {
                u.say(a, Ui::waiting(&job));
                u.set_busy(a, true);
            }
            let (store, key, tx) = (u.store.clone(), u.key.clone(), tx.clone());
            let wait = match u.failures {
                0 => Duration::ZERO,
                n => Duration::from_secs(1 << n.min(5)),
            };
            std::thread::spawn(move || {
                if matches!(job, Job::Unlock(..) | Job::Confirmed(..)) {
                    std::thread::sleep(wait);
                }
                let result = work::run(&store, key.as_ref(), job);
                tx.send((key, quiet, result));
            });
        }));
        let state = ui.clone();
        let locked = rt.channel(move |rt, ()| {
            let mut u = state.borrow_mut();
            if u.key.is_some() {
                u.lock(tr("Kryorbit wurde mit dem Bildschirm gesperrt."));
                if let Some(a) = rt.ui(w) {
                    u.draw(a);
                }
            }
        })?;
        screen::follow(move || locked.send(()));
        let state = ui.clone();
        let reload = start.clone();
        rt.add_timer(Duration::from_secs(1), move |rt| {
            let mut u = state.borrow_mut();
            if u.key.is_none() && opened.take() {
                std::thread::spawn(daemon::close_gnome);
            }
            if u.outdated() {
                let start = reload.borrow().clone();
                if let Some(start) = start {
                    start(rt, &mut u, Job::Reload);
                }
            }
            if u.key.is_some() && !u.busy && Instant::now() > u.until {
                if let Page::Value(id) = u.page.clone() {
                    let _ = u.go(Page::Key(id));
                    u.until = Instant::now() + IDLE;
                } else {
                    u.lock(tr(
                        "Kryorbit wurde nach fünf Minuten ohne Eingabe gesperrt.",
                    ));
                }
                if let Some(a) = rt.ui(w) {
                    u.draw(a);
                }
            }
            wayland::Repeat::After(Duration::from_secs(1))
        })?;
        let state = ui.clone();
        if let Ok(watch) = settings.watch() {
            rt.add_fd(watch, move |rt, watch| {
                if !watch.dispatch().is_empty() && orbit_settings::language::apply(&settings) {
                    let mut u = state.borrow_mut();
                    u.message.clear();
                    if let Some(a) = rt.ui(w) {
                        u.draw(a);
                    }
                }
            })?;
        }
        rt.on_close(w, |rt| rt.quit());
        rt.on_action(w, move |rt, e| {
            let mut u = ui.borrow_mut();
            let Some(a) = rt.ui(w) else { return };
            let job = u.action(a, &e);
            let start = start.borrow().clone();
            if let (Some(job), Some(start)) = (job, start) {
                start(rt, &mut u, job);
            }
        });
        Ok(())
    })?;
    if left.take() {
        daemon::close_gnome();
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::vault::tests::{entry, store};
    use orbit_kit::theme::Theme;
    struct Window {
        a: App,
        u: Ui,
        _dir: tempfile::TempDir,
    }
    impl Window {
        fn new() -> Self {
            let (dir, s) = store();
            let mut u = Ui::new(s).unwrap();
            let mut a = App::new(Theme::default(), Size::new(760., 720.), 1.).unwrap();
            u.draw(&mut a);
            Self { a, u, _dir: dir }
        }
        fn enter(&mut self, id: Option<WidgetId>, text: &str) {
            self.a
                .with_widget::<PasswordField, _>(id.unwrap(), |f, _| {
                    *f = PasswordField::read_only(Secret::from(text));
                })
                .unwrap();
        }
        fn act(&mut self, cmd: Cmd) {
            match self.u.act(&mut self.a, cmd) {
                Ok(Some(Job::Look(_))) | Ok(None) => {}
                Ok(Some(job)) => {
                    let r = work::run(&self.u.store, self.u.key.as_ref(), job);
                    self.u.done(&mut self.a, r);
                }
                Err(text) => self.u.say(&mut self.a, text),
            }
        }
    }
    const PW: &str = "sample test password";
    #[test]
    fn from_setup_to_a_locked_window() {
        let mut w = Window::new();
        w.act(Cmd::Submit);
        assert_eq!(w.u.message, "Bitte alle Felder ausfüllen.");
        w.enter(w.u.new, PW);
        w.enter(w.u.again, "something different");
        w.act(Cmd::Submit);
        assert!(w.u.first && w.u.message.starts_with("Mindestens"));
        w.enter(w.u.new, PW);
        w.enter(w.u.again, PW);
        w.act(Cmd::Submit);
        assert!(w.u.key.is_some() && w.u.page == Page::Migrate);
        w.act(Cmd::Go(Page::Edit(None)));
        let name = w.u.name.unwrap();
        w.a.with_widget::<TextField, _>(name, |f, cx| f.set_text(cx, "One & more"))
            .unwrap();
        w.enter(w.u.new, "value");
        w.act(Cmd::Submit);
        assert!(w.u.page == Page::Keys && w.u.model.keys.len() == 1);
        let id = w.u.model.keys[0].id.clone();
        // Showing it takes the password again, a wrong one shows nothing.
        w.act(Cmd::Ask(Critical::Show(id.clone())));
        w.enter(w.u.password, "wrong password here");
        w.act(Cmd::Submit);
        assert!(w.u.page == Page::Confirm && w.u.value.is_empty());
        w.enter(w.u.password, PW);
        w.act(Cmd::Submit);
        assert!(w.u.page == Page::Value(id.clone()) && w.u.value.as_str() == "value");
        w.act(Cmd::Go(Page::Key(id)));
        assert!(w.u.value.is_empty());
        w.act(Cmd::Lock);
        assert!(w.u.key.is_none() && w.u.model.keys.is_empty() && w.u.page == Page::Locked);
        w.enter(w.u.password, PW);
        w.act(Cmd::Submit);
        assert!(w.u.page == Page::Keys);
    }
    #[test]
    fn every_page_leads_somewhere() {
        let mut w = Window::new();
        w.enter(w.u.new, PW);
        w.enter(w.u.again, PW);
        w.act(Cmd::Submit);
        let key = w.u.key.clone().unwrap();
        {
            let s = w.u.store.clone();
            let g = s.guard().unwrap();
            let mut v = s.load(&g, &key).unwrap();
            v.entries.push(entry(
                "Chrome Safe Storage",
                &[("application", "chrome")],
                b"x",
            ));
            v.report = Some(Report {
                at: 1,
                lines: vec![],
                locked: vec!["Old".into()],
                backup: "import-1".into(),
            });
            s.save(&g, &v, &key).unwrap();
            let path = Identity::System("/usr/bin/true".into());
            crate::access::add(&s, &g, &mut v, &key, "A", path, Policy::Password).unwrap();
        }
        let r = work::run(&w.u.store, Some(&key), Job::Reload);
        w.u.done(&mut w.a, r);
        let (k, x) = (w.u.model.keys[0].id.clone(), w.u.model.apps[0].id.clone());
        let ask = |c| Cmd::Ask(c);
        let all = [
            Cmd::Go(Page::Keys),
            Cmd::Go(Page::Key(k.clone())),
            Cmd::Go(Page::Edit(None)),
            Cmd::Go(Page::Edit(Some(k.clone()))),
            Cmd::Go(Page::Apps),
            Cmd::Go(Page::App(x.clone())),
            Cmd::Go(Page::AddApp),
            Cmd::Go(Page::Suggest),
            Cmd::Go(Page::Migrate),
            Cmd::Go(Page::Security),
            Cmd::Go(Page::Enroll),
            Cmd::Go(Page::Password),
            ask(Critical::Show(k.clone())),
            ask(Critical::Delete(k.clone())),
            ask(Critical::Automatic(k)),
            ask(Critical::Always(x.clone())),
            ask(Critical::Remove(x)),
            ask(Critical::DisableTwo),
        ];
        for cmd in all {
            w.act(cmd);
            // The answer about the other keyring comes after the page.
            if w.u.page == Page::Migrate {
                let nothing_else = work::Situation {
                    rings: None,
                    closed: false,
                    serving: daemon::Serving::Nobody,
                    active: false,
                };
                w.u.done(&mut w.a, Ok(Done::Situation(nothing_else)));
            }
            // Every page leads somewhere.
            assert!(w.u.buttons.len() > 5, "{}", w.u.buttons.len());
        }
        w.u.lock("");
        w.u.draw(&mut w.a);
        assert_eq!(w.u.buttons.len(), 1);
    }
}
