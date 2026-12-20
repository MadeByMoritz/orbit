// SPDX-License-Identifier: LicenseRef-MOL-1.0
mod grant;
mod launch;
mod provider;
mod qr;
mod screen;
mod system;
mod vault;
mod writable;
use launch::Program;
use orbit_auth::Secret;
use orbit_i18n::tr;
use orbit_kit::{
    geom::{Insets, Size},
    layout::{CrossAlign, Flex, Surface},
    wayland::{self, WindowDesc},
    widgets::{Button, ButtonKind, Label, LabelStyle, ScrollArea, Separator, TextField},
    ActionKind, App, WidgetId,
};
use orbit_lock::password::PasswordField;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};
use vault::{Entry, Error, Result, Store, Vault};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Locked,
    Home,
    Edit(Option<usize>),
    View(usize),
    Display,
    Delete(usize),
    Enroll,
    Disable,
    Change,
    Launch(usize),
    System,
    Migrate(usize),
    StartService,
    Serving,
    Toggle(usize),
    Access(usize),
    Import(usize, usize),
    Rename(usize, usize),
    Inspect(usize, usize),
    Replace(usize, usize),
    Remove(usize, usize),
}
use Page::*;
#[derive(Clone, Copy)]
enum Cmd {
    Go(Page),
    Submit,
    Skip,
    Refresh,
    Chrome,
    UntilLock,
}
struct Ui {
    store: std::sync::Arc<Store>,
    running: Option<writable::Running>,
    screen: Option<screen::Lease>,
    until_lock: bool,
    first: bool,
    page: Page,
    session: bool,
    two: bool,
    entries: Vec<(String, Option<Program>)>,
    rings: Vec<system::Ring>,
    auto: Vec<Option<String>>,
    services: Vec<bool>,
    portals: Vec<Option<String>>,
    shown: Secret,
    seed: Secret,
    recovery: Secret,
    buttons: Vec<(WidgetId, Cmd)>,
    fields: [Option<WidgetId>; 7],
    message: &'static str,
    deadline: SystemTime,
    delay: Instant,
    failures: u32,
    generation: u64,
    busy: bool,
}
fn note(app: &mut App, p: WidgetId, text: &str) {
    app.add_child(p, Label::paragraph(text));
}
fn row(app: &mut App, p: WidgetId) -> WidgetId {
    app.add_child(p, Flex::row().spacing(8.).cross(CrossAlign::Center))
}
fn read(app: &mut App, id: Option<WidgetId>) -> Secret {
    id.and_then(|id| app.with_widget::<PasswordField, _>(id, |f, cx| f.take(cx)))
        .unwrap_or_default()
}
fn text(app: &App, id: Option<WidgetId>) -> String {
    id.and_then(|id| app.widget::<TextField>(id))
        .map(|f| f.text().trim().to_owned())
        .unwrap_or_default()
}
impl Ui {
    fn new(store: Store, first: bool) -> Self {
        Self {
            store: std::sync::Arc::new(store),
            running: None,
            screen: None,
            until_lock: false,
            first,
            page: Locked,
            session: false,
            two: false,
            entries: vec![],
            rings: vec![],
            auto: vec![],
            services: vec![],
            portals: vec![],
            shown: Secret::new(),
            seed: Secret::new(),
            recovery: Secret::new(),
            buttons: vec![],
            fields: [None; 7],
            message: "",
            deadline: SystemTime::now() + Duration::from_secs(120),
            delay: Instant::now(),
            failures: 0,
            generation: 0,
            busy: false,
        }
    }
    fn button(&mut self, a: &mut App, p: WidgetId, title: &str, c: Cmd) {
        let mut b = Button::new(title);
        if matches!(c, Cmd::Submit) {
            b = b.kind(ButtonKind::Default)
        }
        self.buttons.push((a.add_child(p, b), c))
    }
    fn password(&mut self, a: &mut App, p: WidgetId, i: usize, label: &str) {
        self.fields[i] = Some(a.add_child(p, PasswordField::new().placeholder(label)));
    }
    fn draw(&mut self, a: &mut App) {
        self.buttons.clear();
        self.fields.fill(None);
        if let Some(id) = a.root() {
            a.remove(id)
        }
        let root = a.add(
            Flex::column()
                .padding(Insets::all(20.))
                .spacing(12.)
                .surface(Surface::Window),
        );
        a.set_root(root);
        let top = row(a, root);
        a.add_child(top, Label::new(tr("Kryorbit")).style(LabelStyle::Heading));
        if self.page == Serving {
            self.button(a, top, tr("Dienst stoppen und sperren"), Cmd::Go(Locked));
        } else if self.session {
            self.button(a, top, tr("Meine Schlüssel"), Cmd::Go(Home));
            self.button(a, top, tr("Systemschlüsselbunde"), Cmd::Refresh);
            self.button(a, top, tr("Sperren"), Cmd::Go(Locked));
        }
        a.add_child(root, Separator::horizontal());
        let scroll = a.add_child(root, ScrollArea::vertical());
        a.update_props(scroll, |p| p.flex = 1.);
        let p = a.add_child(scroll, Flex::column().spacing(10.).padding(Insets::all(6.)));
        let heading = match self.page {
            Locked if self.first => tr("Privaten Schlüsselbund einrichten"),
            Locked => tr("Schlüsselbund entsperren"),
            Home => {
                if self.two {
                    tr("Zweiter Faktor aktiv")
                } else {
                    tr("Schutz mit Master-Passwort")
                }
            }
            Enroll => tr("Zweiten Faktor einrichten"),
            Disable => tr("Zweiten Faktor entfernen?"),
            Change => tr("Master-Passwort ändern"),
            Edit(None) => tr("Neuer Schlüssel"),
            Edit(Some(_)) => tr("Schlüssel bearbeiten"),
            View(_) | Display => tr("Schlüssel anzeigen"),
            Delete(_) => tr("Schlüssel endgültig löschen?"),
            Launch(_) => tr("Einmalige Freigabe"),
            Import(..) => tr("Eintrag nach Kryorbit kopieren"),
            Remove(..) => tr("Original im Systemschlüsselbund löschen?"),
            Inspect(..) => tr("Schlüssel anzeigen"),
            Replace(..) => tr("Originalschlüssel ändern"),
            Rename(..) => tr("Systemeintrag umbenennen"),
            Access(_) => tr("App-Freigabe"),
            Migrate(_) => tr("Schlüsselbund übernehmen"),
            StartService => tr("Schreibzugriff für Apps"),
            Serving => tr("Kryorbit ist als Sitzungsdienst aktiv"),
            System | Toggle(_) => tr("Schlüsselbunde der Sitzung"),
        };
        a.add_child(p, Label::new(heading).style(LabelStyle::Bold));
        let mut submit = tr("Speichern");
        match self.page {
            Locked if self.first => {
                note(a,p,tr("Die Schlüssel werden lokal verschlüsselt. Ohne das Master-Passwort ist keine Wiederherstellung möglich."));
                self.button(a, p, tr("Mit 2FA einrichten (empfohlen)"), Cmd::Go(Enroll));
                submit = tr("Nur mit Passwort einrichten");
            }
            Locked => {
                note(a,p,tr("Bei aktiver 2FA den aktuellen Code eingeben. Der einmalige Wiederherstellungscode deaktiviert 2FA."));
                submit = tr("Entsperren");
            }
            Enroll => {
                note(a,p,tr("Mit einer Authenticator-App scannen. Den einmaligen Wiederherstellungscode getrennt und sicher aufbewahren."));
                let uri = Zeroizing::new(format!(
                    "otpauth://totp/PinkStarOS:Kryorbit?secret={}&issuer=PinkStarOS",
                    vault::base32(self.seed.expose()).as_str()
                ));
                let line = row(a, p);
                a.add_child(line, qr::QrView::new(&uri));
                let col = a.add_child(line, Flex::column().spacing(8.));
                note(a, col, tr("Wiederherstellungscode"));
                a.update_props(col, |p| p.flex = 1.);
                for chunk in self.recovery.expose().chunks(13) {
                    let id = a.add_child(col, PasswordField::read_only(Secret::from_bytes(chunk)));
                    a.with_widget::<PasswordField, _>(id, |f, c| f.set_echo(c, true));
                }
                note(a, col, tr("Beide Zeilen ohne Leerzeichen eingeben."));
            }
            StartService => {
                note(a,p,tr("Direkte Pfade vertrauenswürdiger Programme eingeben, getrennt durch Doppelpunkte. Keine Interpreter oder Shells freigeben. Alle Instanzen dürfen eigene Einträge lesen, schreiben und löschen."));
                note(a,p,tr("Zuerst alte Schlüssel übernehmen und über Bearbeiten zuordnen. Automatische Freigaben vorher widerrufen. Der bisherige Dienst muss beendet sein. Kryorbit verdrängt ihn nicht."));
                self.fields[5] =
                    Some(a.add_child(p, TextField::new("").placeholder(tr("/usr/bin/…"))));
                self.button(a, p, tr("Google Chrome auswählen"), Cmd::Chrome);
                note(a,p,tr("Sandbox-Apps mit portal=org.beispiel.App freigeben. Ohne zugeordneten Portalschlüssel wird ein neuer erzeugt. Bestehende Portalschlüssel unbedingt zuerst zuordnen."));
                submit = tr("Dienst für zwei Minuten starten");
            }
            Serving => {
                note(a,p,tr("Das Master-Passwort bleibt während der Freigabe im Arbeitsspeicher. Sperren oder Schließen beendet den Dienst. Änderungen werden sofort verschlüsselt gespeichert."));
                if self.until_lock {
                    note(a,p,tr("Freigabe bis zur nächsten Bildschirmsperre oder zum Verbindungsabbruch."));
                } else {
                    self.button(
                        a,
                        p,
                        tr("Freigabe um zwei Minuten verlängern"),
                        Cmd::Go(Serving),
                    );
                }
            }
            Migrate(i) => {
                let ring = &self.rings[i];
                note(a, p, &ring.name.replace('&', "&&"));
                note(
                    a,
                    p,
                    &format!("{} {}", ring.items.len(), tr("Einträge ausgewählt")),
                );
                note(a,p,tr("Alle Einträge werden als unabhängige Kopien ohne App-Freigaben gespeichert. Gleiche Einträge werden übersprungen. Die Originale bleiben erhalten. Bei einem Fehler wird nichts importiert."));
                submit = tr("Alle kopieren");
            }
            Home => {
                self.button(a, p, tr("Schreibzugriff für Apps"), Cmd::Go(StartService));
                let r = row(a, p);
                self.button(a, r, tr("Schlüssel hinzufügen"), Cmd::Go(Edit(None)));
                self.button(a, r, tr("Passwort ändern"), Cmd::Go(Change));
                self.button(
                    a,
                    r,
                    if self.two {
                        tr("2FA entfernen")
                    } else {
                        tr("2FA aktivieren")
                    },
                    Cmd::Go(if self.two { Disable } else { Enroll }),
                );
                if self.entries.is_empty() {
                    note(a,p,tr("Noch keine Schlüssel. Für jedes Programm kann ein eigener Schlüssel hinterlegt werden."));
                }
                for i in 0..self.entries.len() {
                    a.add_child(p, Separator::horizontal());
                    let (name, program) = &self.entries[i];
                    note(a, p, &name.replace('&', "&&"));
                    let bound = program.is_some();
                    if let Some(pr) = program {
                        note(a, p, &pr.path.replace('&', "&&"))
                    }
                    let r = row(a, p);
                    self.button(a, r, tr("Anzeigen …"), Cmd::Go(View(i)));
                    self.button(a, r, tr("Bearbeiten"), Cmd::Go(Edit(Some(i))));
                    if bound {
                        self.button(a, r, tr("Starten …"), Cmd::Go(Launch(i)))
                    }
                    self.button(a, r, tr("Löschen …"), Cmd::Go(Delete(i)));
                    if bound {
                        self.button(
                            a,
                            p,
                            if self.auto[i].is_some() {
                                tr("Ohne Abfrage aktiv · Widerrufen …")
                            } else {
                                tr("Ohne Abfrage starten …")
                            },
                            Cmd::Go(Access(i)),
                        );
                    }
                }
                note(
                    a,
                    p,
                    tr("Kryorbit sperrt sich nach zwei Minuten automatisch."),
                );
            }
            Edit(index) => {
                let old = index.map(|i| &self.entries[i]);
                self.fields[4] = Some(a.add_child(
                    p,
                    TextField::new(old.map_or("", |x| &x.0)).placeholder(tr("Bezeichnung")),
                ));
                self.password(
                    a,
                    p,
                    3,
                    if index.is_some() {
                        tr("Neuer Schlüssel (leer lassen zum Behalten)")
                    } else {
                        tr("Geheimer Schlüssel")
                    },
                );
                if index.is_some_and(|i| self.services[i]) {
                    note(a,p,tr("Secret Service · Direkter Pfad zur App, zum Beispiel /opt/google/chrome/chrome. Leer lassen, um die App zu entfernen."));
                } else {
                    note(a,p,tr("Optional den absoluten Programmpfad angeben. Zum Aufheben der Zuordnung das Feld leeren. Nur vertrauenswürdige Programme mit Kryorbit-Unterstützung auswählen."));
                }
                if index.is_some_and(|i| self.auto[i].is_some()) {
                    note(a,p,tr("Speichern widerruft den automatischen Start. Anschließend bei Bedarf neu freigeben."));
                }
                let portal = index
                    .and_then(|i| self.portals[i].as_ref())
                    .map(|id| format!("portal={id}"));
                if index.is_some_and(|i| self.services[i]) {
                    note(a,p,tr("Für eine Sandbox-App statt des Pfads portal=org.beispiel.App eingeben. Nur den passenden Portalschlüssel zuordnen."));
                }
                self.fields[5] = Some(
                    a.add_child(
                        p,
                        TextField::new(portal.as_deref().unwrap_or_else(|| {
                            index
                                .map(|i| &self.entries[i])
                                .and_then(|x| x.1.as_ref())
                                .map_or("", |x| &x.path)
                        }))
                        .placeholder(tr("/usr/bin/…")),
                    ),
                );
            }
            Display => {
                note(a,p,tr("Zum Anzeigen auf das Auge klicken. Nach 20 Sekunden wird Kryorbit gesperrt."));
                let mut remaining = self.shown.expose_str().unwrap_or_default();
                while !remaining.is_empty() {
                    let end = remaining
                        .char_indices()
                        .nth(24)
                        .map_or(remaining.len(), |(n, _)| n);
                    a.add_child(p, PasswordField::read_only(Secret::from(&remaining[..end])));
                    remaining = &remaining[end..];
                }
                self.shown.clear();
            }
            View(i) => {
                note(a, p, &self.entries[i].0.replace('&', "&&"));
                submit = tr("Schlüssel anzeigen");
            }
            Delete(i) | Launch(i) => {
                note(a, p, &self.entries[i].0.replace('&', "&&"));
                if let Some(pr) = &self.entries[i].1 {
                    note(a, p, &pr.path.replace('&', "&&"))
                }
                if matches!(self.page, Launch(_)) {
                    if self.services[i] {
                        note(a,p,tr("Für den Start mit Schlüssel wird ein privater Sitzungsbus verwendet. Die App vorher vollständig beenden."));
                    }
                    note(a,p,tr("Das Programm erhält den Schlüssel im Klartext und kann ihn speichern. Bereits übergebene Schlüssel lassen sich nicht zurückrufen."));
                    submit = tr("Mit Schlüssel starten");
                    if !self.services[i] {
                        self.button(a, p, tr("Ohne Schlüssel starten"), Cmd::Skip);
                    }
                } else {
                    submit = tr("Endgültig löschen")
                }
            }
            Access(i) => {
                note(a, p, &self.entries[i].0.replace('&', "&&"));
                if let Some(pr) = &self.entries[i].1 {
                    note(a, p, &pr.path.replace('&', "&&"))
                }
                if self.auto[i].is_some() {
                    note(a,p,tr("Entfernt die Freigabe und den zusätzlichen Menüeintrag. Bereits übergebene Schlüssel bleiben der laufenden App bekannt."));
                    submit = tr("Freigabe widerrufen");
                } else {
                    note(a,p,tr("Im Startmenü entsteht ein zusätzlicher Eintrag mit dem Zusatz (Kryorbit). Die App vorher vollständig beenden."));
                    note(a,p,tr("Nur dieser Schlüssel wird separat für das Benutzerkonto verschlüsselt. Auch bei gesperrtem Tresor können Prozesse desselben Kontos diese Kopie entschlüsseln. Master-Passwort und 2FA schützen diese Kopie nicht."));
                    if self.services[i] {
                        note(a,p,tr("Die Freigabe gilt auch für den normalen Start aus Orbit, sofern der Menüeintrag das Programm direkt ohne Argumente öffnet. Chrome und Chromium werden unterstützt."));
                        note(a,p,tr("Der private Sitzungsbus stellt nur diesen Eintrag zum Lesen bereit. Andere Desktop-Dienste können fehlen. Nur mit passendem Schlüssel starten."));
                    }
                    submit = tr("Für diese App erlauben");
                }
            }
            Inspect(i, j) | Replace(i, j) => {
                let item = &self.rings[i].items[j];
                note(a, p, &item.label.replace('&', "&&"));
                if matches!(self.page, Replace(..)) {
                    note(a,p,tr("Nur Textwerte ersetzen. Ein geänderter Verschlüsselungsschlüssel kann gespeicherte Daten unlesbar machen. Kopien in Kryorbit bleiben unverändert."));
                    self.password(a, p, 3, tr("Neuer Wert"));
                    self.password(a, p, 1, tr("Neuen Wert wiederholen"));
                    submit = tr("Original ersetzen");
                } else {
                    submit = tr("Schlüssel anzeigen");
                }
            }
            Import(i, j) | Rename(i, j) | Remove(i, j) => {
                let item = &self.rings[i].items[j];
                note(a, p, &item.label.replace('&', "&&"));
                if let Some(app) = &item.app {
                    note(a, p, &app.replace('&', "&&"))
                }
                if matches!(self.page, Remove(..)) {
                    note(a,p,tr("Das Löschen kann gespeicherte Anmeldungen unbrauchbar machen. Eine Kopie in Kryorbit wird dadurch nicht gelöscht."));
                    submit = tr("Original endgültig löschen");
                } else {
                    self.fields[4] = Some(a.add_child(
                        p,
                        TextField::new(&item.label).placeholder(tr("Bezeichnung")),
                    ));
                    if matches!(self.page, Import(..)) {
                        note(a,p,tr("Das Original bleibt erhalten. Der angegebene App-Name ist ein Hinweis des alten Dienstes und kein Identitätsnachweis. Den direkten Programmpfad selbst prüfen."));
                        note(a,p,tr("Optionaler Programmpfad, etwa /opt/google/chrome/chrome. Automatische Freigabe anschließend unter Meine Schlüssel aktivieren."));
                        self.fields[5] =
                            Some(a.add_child(p, TextField::new("").placeholder(tr("/usr/bin/…"))));
                        if std::path::Path::new("/opt/google/chrome/chrome").is_file() {
                            self.button(a, p, tr("Google Chrome auswählen"), Cmd::Chrome);
                        }
                        submit = tr("Kopie anlegen");
                    }
                }
            }
            System | Toggle(_) => {
                note(a,p,tr("Entsperren kann anderen Apps Zugriff geben. Das Sperren von Kryorbit sperrt diese Schlüsselbunde nicht. Der Systemdienst kann gesondert nach einem Passwort fragen."));
                if let Toggle(i) = self.page {
                    let ring = &self.rings[i];
                    note(a, p, &ring.name.replace('&', "&&"));
                    submit = if ring.locked {
                        tr("Entsperren")
                    } else {
                        tr("Sperren")
                    };
                } else if self.busy {
                    note(a, p, tr("Systemdienst wird abgefragt …"))
                } else {
                    for i in 0..self.rings.len() {
                        let r = row(a, p);
                        let ring = &self.rings[i];
                        note(a, r, &ring.name.replace('&', "&&"));
                        self.button(
                            a,
                            r,
                            if ring.locked {
                                tr("Entsperren")
                            } else {
                                tr("Sperren")
                            },
                            Cmd::Go(Toggle(i)),
                        );
                        if !self.rings[i].locked
                            && self.rings[i].missing == 0
                            && !self.rings[i].items.is_empty()
                            && !self.rings[i].items.iter().any(|e| e.locked)
                        {
                            self.button(a, p, tr("Schlüsselbund übernehmen"), Cmd::Go(Migrate(i)));
                        }
                        if self.rings[i].missing > 0 {
                            note(a,p,tr("Einige Einträge sind gesperrt oder nicht mehr verfügbar. Nach dem Entsperren erneut laden."));
                        }
                        for j in 0..self.rings[i].items.len() {
                            let item = &self.rings[i].items[j];
                            a.add_child(p, Separator::horizontal());
                            note(a, p, &item.label.replace('&', "&&"));
                            if let Some(app) = &item.app {
                                note(a, p, &app.replace('&', "&&"))
                            }
                            if item.locked || self.rings[i].locked {
                                note(a, p, tr("Gesperrt"));
                                continue;
                            }
                            let line = row(a, p);
                            self.button(a, line, tr("Anzeigen …"), Cmd::Go(Inspect(i, j)));
                            self.button(a, line, tr("Ändern …"), Cmd::Go(Replace(i, j)));
                            self.button(a, line, tr("Kopieren …"), Cmd::Go(Import(i, j)));
                            self.button(a, line, tr("Umbenennen …"), Cmd::Go(Rename(i, j)));
                            self.button(a, line, tr("Löschen …"), Cmd::Go(Remove(i, j)));
                        }
                        a.add_child(p, Separator::horizontal());
                    }
                }
            }
            Disable => {
                submit = tr("2FA entfernen");
            }
            Change => {}
        }
        if !matches!(self.page, Home | System | Display | Serving) {
            if !self.first {
                self.password(a, p, 0, tr("Master-Passwort"));
            }
            if self.first || self.page == Change {
                self.password(a, p, 1, tr("Neues Master-Passwort (mindestens 15 Zeichen)"));
                self.password(a, p, 2, tr("Master-Passwort wiederholen"));
            }
            if self.two && self.needs_code() {
                self.password(
                    a,
                    p,
                    6,
                    tr("Aktueller 2FA-Code · bei Wiederverwendung nächsten Code abwarten"),
                );
            }
            if self.page == Enroll {
                self.password(a, p, 3, tr("Sechsstelliger Code"))
            }
            if self.page == Locked && !self.first {
                self.password(
                    a,
                    p,
                    3,
                    tr("2FA- oder Wiederherstellungscode (falls eingerichtet)"),
                )
            }
            let r = row(a, p);
            self.button(a, r, submit, Cmd::Submit);
            if self.page == StartService && screen::active(&self.screen) {
                self.button(
                    a,
                    p,
                    tr("Stattdessen bis zur Bildschirmsperre starten"),
                    Cmd::UntilLock,
                );
            }
            if self.page != Locked {
                self.button(
                    a,
                    r,
                    tr("Abbrechen"),
                    Cmd::Go(if self.session { Home } else { Locked }),
                );
            }
        }
        if !self.message.is_empty() {
            note(a, root, self.message)
        }
        if let Some(id) = self.fields[4].or(self.fields[0]).or(self.fields[1]) {
            a.set_focus(Some(id))
        }
    }
    fn go(&mut self, page: Page) -> Result<()> {
        self.generation += 1;
        self.busy = false;
        self.shown.clear();
        self.seed.clear();
        self.recovery.clear();
        if page == Locked {
            self.running = None;
            self.until_lock = false;
            self.entries.clear();
            self.auto.clear();
            self.services.clear();
            self.portals.clear();
            self.session = false;
            self.two = false;
            self.rings.clear();
        }
        if page == Enroll {
            self.seed = Secret::from_bytes(&vault::random::<20>()?[..]);
            self.recovery =
                Secret::from_bytes(vault::base32(&vault::random::<16>()?[..]).as_bytes());
        }
        self.page = page;
        Ok(())
    }
    fn expired(&self) -> bool {
        if self.until_lock && self.page == Serving {
            return !screen::active(&self.screen);
        }
        self.deadline
            .duration_since(SystemTime::now())
            .map_or(true, |d| d > Duration::from_secs(120))
    }
    fn needs_code(&self) -> bool {
        matches!(
            self.page,
            Launch(_)
                | StartService
                | Migrate(_)
                | Access(_)
                | Import(..)
                | Remove(..)
                | Rename(..)
                | Inspect(..)
                | Replace(..)
                | Edit(_)
                | Delete(_)
                | Disable
                | Change
                | Toggle(_)
                | View(_)
        )
    }
    fn act(&mut self, a: &mut App, c: Cmd) -> Result<bool> {
        self.message = "";
        if self.expired() {
            self.deadline = SystemTime::now() + Duration::from_secs(120);
            self.go(Locked)?;
            return Ok(false);
        }
        self.deadline = SystemTime::now() + Duration::from_secs(120);
        match c {
            Cmd::Go(page) => {
                self.go(page)?;
                return Ok(false);
            }
            Cmd::Refresh if self.session => {
                self.go(System)?;
                return Ok(true);
            }
            Cmd::Skip if self.session => {
                if let Launch(i) = self.page {
                    self.entries[i]
                        .1
                        .as_ref()
                        .ok_or(Error::Invalid)?
                        .launch(None)?;
                    self.go(Home)?;
                    return Ok(false);
                }
                return Err(Error::Invalid);
            }
            Cmd::UntilLock if self.page == StartService && screen::active(&self.screen) => {}
            Cmd::Submit => {}
            _ => return Err(Error::Invalid),
        }
        if Instant::now() < self.delay {
            self.message = tr("Bitte kurz warten und erneut versuchen.");
            return Ok(false);
        }
        let pw = read(a, self.fields[0]);
        let new = read(a, self.fields[1]);
        let check = read(a, self.fields[2]);
        let answer = read(a, self.fields[3]);
        let change = self.first || self.page == Change;
        if change
            && (!new.ct_eq(check.expose())
                || new.expose_str().unwrap_or_default().trim().chars().count() < 15)
        {
            self.message = tr("Mindestens 15 Zeichen eingeben und beide Eingaben prüfen.");
            return Ok(false);
        }
        let mut v = if self.first {
            Vault::default()
        } else {
            self.store.load(&pw)?
        };
        if self.session
            && (self.two == v.seed.is_empty()
                || self.entries.len() != v.entries.len()
                || self
                    .entries
                    .iter()
                    .zip(&v.entries)
                    .any(|((name, program), e)| name != &e.name || program != &e.program))
        {
            self.go(Locked)?;
            return Err(Error::Changed);
        }
        if self.session && !self.auto.iter().eq(v.entries.iter().map(|e| &e.automatic)) {
            self.go(Locked)?;
            return Err(Error::Changed);
        }
        if self.two && self.needs_code() {
            let code = read(a, self.fields[6]);
            if code.len() != 6 || !code.expose().iter().all(u8::is_ascii_digit) {
                return Err(Error::Auth);
            }
            v.verify(&code, vault::step()?)?;
            self.store.save(&v, &pw, false)?;
        }
        let mut created = None;
        let mut write = true;
        match self.page {
            Locked => {
                write = self.first || !v.seed.is_empty();
                v.verify(&answer, vault::step()?)?;
            }
            Enroll if self.first || self.session => {
                if !v.seed.is_empty() || self.seed.is_empty() {
                    return Err(Error::Changed);
                }
                v.seed = Secret::from_bytes(self.seed.expose());
                v.verify(&answer, vault::step()?)?;
                v.recovery = vault::hash(self.recovery.expose());
            }
            _ if !self.session => return Err(Error::Auth),
            View(i) => {
                self.go(Display)?;
                self.shown = v.entries.remove(i).value;
                self.deadline = SystemTime::now() + Duration::from_secs(20);
                return Ok(false);
            }
            Migrate(i) => match system::migrate(&self.rings[i], &mut v) {
                Ok(0) => {
                    self.message = tr("Alle Einträge sind bereits vorhanden.");
                    return Ok(false);
                }
                Ok(_) => {
                    self.rings.clear();
                    self.message =
                        tr("Schlüsselbund kopiert. App-Zuordnungen unter Bearbeiten prüfen.");
                }
                Err(_) => {
                    self.message=tr("Übernahme abgebrochen. Sperrstatus, Änderungen, Größe und verfügbaren Platz prüfen.");
                    return Ok(false);
                }
            },
            StartService => {
                let paths = text(a, self.fields[5]);
                match writable::Running::start(self.store.clone(),pw,v,&paths,self.screen.clone()){
                    Ok(service)=>{self.running=Some(service);self.until_lock=matches!(c,Cmd::UntilLock);self.go(Serving)?;}
                    Err(_)=>self.message=tr("Start fehlgeschlagen. Programmpfade, automatische Freigaben und laufende Schlüsseldienste prüfen."),
                }
                return Ok(false);
            }
            Access(i) => {
                let entry = &mut v.entries[i];
                if let Some(id) = entry.automatic.take() {
                    grant::revoke(&self.store.dir, &id)?;
                } else {
                    created = Some(grant::enable(&self.store.dir, entry)?);
                }
            }
            Inspect(i, j) => {
                let entry = system::selected(&self.rings[i].items[j], system::Action::Copy)?
                    .ok_or(Error::Changed)?;
                if entry.value.expose_str().is_none() {
                    return Err(Error::Invalid);
                }
                self.go(Display)?;
                self.shown = entry.value;
                self.deadline = SystemTime::now() + Duration::from_secs(20);
                return Ok(false);
            }
            Replace(i, j) => {
                if answer.is_empty() || !answer.ct_eq(new.expose()) {
                    return Err(Error::Invalid);
                }
                system::selected(&self.rings[i].items[j], system::Action::Replace(&answer))?;
                return Ok(true);
            }
            Import(i, j) | Rename(i, j) | Remove(i, j) => {
                let item = &self.rings[i].items[j];
                if matches!(self.page, Remove(..)) {
                    system::selected(item, system::Action::Delete)?;
                    return Ok(true);
                }
                let name = text(a, self.fields[4]);
                if name.is_empty()
                    || name.chars().count() > 256
                    || name.chars().any(char::is_control)
                {
                    return Err(Error::Invalid);
                }
                if matches!(self.page, Rename(..)) {
                    system::selected(item, system::Action::Rename(&name))?;
                    return Ok(true);
                }
                if v.entries.iter().any(|e| e.name == name) {
                    return Err(Error::Invalid);
                }
                let path = text(a, self.fields[5]);
                let program = if path.is_empty() {
                    None
                } else {
                    let (pr, _) = Program::inspect(&path)?;
                    if pr.path != path || !path.is_ascii() {
                        return Err(Error::Invalid);
                    }
                    Some(pr)
                };
                let mut entry =
                    system::selected(item, system::Action::Copy)?.ok_or(Error::Changed)?;
                entry.name = name;
                provider::validate(&path, entry.service.as_ref())?;
                entry.program = program;
                v.entries.push(entry);
                self.rings.clear();
            }
            Change => {}
            Disable => v.disable(),
            Edit(index) => {
                let name = text(a, self.fields[4]);
                let path = text(a, self.fields[5]);
                if name.is_empty()
                    || name.chars().count() > 256
                    || name.chars().any(char::is_control)
                    || v.entries
                        .iter()
                        .enumerate()
                        .any(|(i, e)| Some(i) != index && e.name == name)
                {
                    return Err(Error::Invalid);
                }
                let portal = path.strip_prefix("portal=");
                if let Some(id) = portal {
                    if !writable::valid_id(id)
                        || index.is_none_or(|i| !self.services[i])
                        || self
                            .portals
                            .iter()
                            .enumerate()
                            .any(|(i, old)| Some(i) != index && old.as_deref() == Some(id))
                    {
                        return Err(Error::Invalid);
                    }
                }
                let program = if path.is_empty() || portal.is_some() {
                    None
                } else {
                    let (pr, _) = Program::inspect(&path)?;
                    if pr.path != path || !path.is_ascii() {
                        return Err(Error::Invalid);
                    }
                    Some(pr)
                };
                provider::validate(
                    &path,
                    index
                        .and_then(|i| v.entries.get(i))
                        .and_then(|e| e.service.as_ref()),
                )?;
                if let Some(i) = index {
                    let e = v.entries.get_mut(i).ok_or(Error::Changed)?;
                    if let Some(id) = e.automatic.take() {
                        grant::revoke(&self.store.dir, &id)?;
                    }
                    e.name = name;
                    e.program = program;
                    if let Some(m) = e.service.as_mut() {
                        m.portal = portal.map(str::to_owned);
                    }
                    if !answer.is_empty() {
                        e.value = answer
                    }
                } else {
                    if answer.is_empty() {
                        return Err(Error::Invalid);
                    }
                    v.entries.push(Entry {
                        name,
                        program,
                        value: answer,
                        service: None,
                        automatic: None,
                    });
                }
            }
            Delete(i) => {
                if i >= v.entries.len() {
                    return Err(Error::Changed);
                }
                if let Some(id) = &v.entries[i].automatic {
                    grant::revoke(&self.store.dir, id)?;
                }
                v.entries.remove(i);
            }
            Launch(i) => {
                let e = v.entries.get(i).ok_or(Error::Changed)?;
                if e.program != self.entries[i].1 || e.name != self.entries[i].0 {
                    return Err(Error::Changed);
                }
                if e.service.is_some() {
                    provider::launch(v.entries.remove(i), false)?;
                    self.go(Home)?;
                    return Ok(false);
                }
                e.program
                    .as_ref()
                    .ok_or(Error::Invalid)?
                    .launch(Some(&e.value))?;
                write = false;
            }
            Toggle(_) => return Ok(true),
            _ => return Err(Error::Invalid),
        }
        if write {
            if let Err(e) = self
                .store
                .save(&v, if change { &new } else { &pw }, self.first)
            {
                if let Some(id) = created {
                    let _ = grant::revoke(&self.store.dir, &id);
                }
                return Err(e);
            }
        }
        self.failures = 0;
        self.first = false;
        self.session = true;
        self.two = !v.seed.is_empty();
        self.auto = v.entries.iter().map(|e| e.automatic.clone()).collect();
        self.portals = v
            .entries
            .iter()
            .map(|e| e.service.as_ref().and_then(|m| m.portal.clone()))
            .collect();
        self.services = v.entries.iter().map(|e| e.service.is_some()).collect();
        self.entries = v.entries.into_iter().map(|e| (e.name, e.program)).collect();
        self.go(Home)?;
        Ok(false)
    }
    fn error(&mut self, e: Error) {
        self.message=match e{
Error::Auth=>{self.failures+=1;self.delay=Instant::now()+Duration::from_secs(1<<self.failures.min(5));tr("Passwort oder Code ungültig. Vor dem nächsten Versuch kurz warten.")}
Error::Replay=>tr("Code bereits benutzt. Den nächsten Code abwarten."),
Error::Storage=>tr("Speichern oder Öffnen fehlgeschlagen. Zugriffsrechte prüfen."),
Error::Invalid=>tr("Eingaben prüfen. Eindeutigen Namen, Schlüssel und ggf. direkten Pfad zur Systemanwendung angeben."),
Error::Changed=>tr("Daten oder Programm geändert. Zuordnung prüfen und erneut speichern.")
}
    }
}
fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    // SAFETY: this changes dumpability of this process only, without pointers.
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    orbit_i18n::add_catalog(include_str!("../i18n/en.toml"));
    orbit_i18n::add_catalog(orbit_lock::CATALOG_EN);
    let settings = orbit_settings::Store::from_env();
    orbit_settings::language::apply(&settings);
    let mut args = std::env::args().skip(1);
    if let Some(cmd) = args.next() {
        if cmd != "--start" && cmd != "--approved" {
            return Err(tr("Unbekannter Startbefehl.").into());
        }
        let id = args.next().ok_or(tr("Freigabe fehlt."))?;
        let expected = if cmd == "--approved" {
            Some(args.next().ok_or(tr("Freigabe fehlt."))?)
        } else {
            None
        };
        if args.next().is_some() {
            return Err(tr("Unbekannter Startbefehl.").into());
        }
        return grant::start(
            &orbit_xdg::BaseDirs::from_process()
                .data_home
                .join("kryorbit"),
            &id,
            expected.as_deref(),
        )
        .map_err(|_| tr("Start verweigert. Freigabe und Programm in Kryorbit prüfen.").into());
    }
    let store = Store::open(
        orbit_xdg::BaseDirs::from_process()
            .data_home
            .join("kryorbit"),
    )
    .map_err(|_| tr("Kryorbit läuft bereits oder der Speicher ist nicht geschützt."))?;
    let first = !store
        .exists()
        .map_err(|_| tr("Speicher nicht verfügbar."))?;
    let mut ui = Ui::new(store, first);
    wayland::run(move |rt| {
        orbit_look::follow(rt, |t| t)?;
        let mut desc =
            WindowDesc::toplevel("Kryorbit", "org.pinkstaros.Kryorbit", Size::new(740., 680.));
        desc.min_size = Some(Size::new(620., 400.));
        let w = rt.open_window(desc, |a| ui.draw(a))?;
        let ui = Rc::new(RefCell::new(ui));
        let state = ui.clone();
        let events = rt.channel(move |rt, lease: Option<screen::Lease>| {
            let mut u = state.borrow_mut();
            if lease.is_none() || u.until_lock {
                let _ = u.go(Locked);
                u.message = "";
                if let Some(a) = rt.ui(w) {
                    u.draw(a)
                }
            }
            u.screen = lease;
        })?;
        screen::follow(move |lease| events.send(lease));
        let state = ui.clone();
        let tx = rt.channel(
            move |rt, (generation, result): (u64, zbus::Result<Vec<system::Ring>>)| {
                let mut u = state.borrow_mut();
                if u.generation != generation || !u.session {
                    return;
                }
                u.busy = false;
                match result {
                    Ok(r) => {
                        u.rings = r;
                        if u.rings.is_empty() {
                            u.message = tr("Keine Systemschlüsselbunde gefunden.")
                        }
                    }
                    Err(_) => u.message = tr("Abgebrochen oder Systemdienst nicht verfügbar."),
                };
                if let Some(a) = rt.ui(w) {
                    u.draw(a)
                }
            },
        )?;
        let state = ui.clone();
        rt.add_timer(Duration::from_secs(1), move |rt| {
            let mut u = state.borrow_mut();
            if u.expired() {
                let _ = u.go(Locked);
                u.deadline = SystemTime::now() + Duration::from_secs(120);
                u.message = "";
                if let Some(a) = rt.ui(w) {
                    u.draw(a)
                }
            }
            wayland::Repeat::After(Duration::from_secs(1))
        })?;
        let state = ui.clone();
        if let Ok(watch) = settings.watch() {
            rt.add_fd(watch, move |rt, watch| {
                if !watch.dispatch().is_empty() && orbit_settings::language::apply(&settings) {
                    let mut u = state.borrow_mut();
                    let _ = u.go(Locked);
                    u.message = "";
                    if let Some(a) = rt.ui(w) {
                        u.draw(a)
                    }
                }
            })?;
        }
        rt.on_close(w, move |rt| rt.quit());
        rt.on_action(w, move |rt, event| {
            let mut u = ui.borrow_mut();
            if !matches!(event.kind, ActionKind::Clicked) {
                return;
            }
            let enter = u.fields[..4].contains(&Some(event.source))
                && matches!(u.page, Locked | Enroll | Change | View(_));
            let Some(&(_, cmd)) = u
                .buttons
                .iter()
                .find(|(id, cmd)| *id == event.source || (enter && matches!(cmd, Cmd::Submit)))
            else {
                return;
            };
            let Some(a) = rt.ui(w) else { return };
            if matches!(cmd, Cmd::Chrome) {
                if let Some(id) = u.fields[5] {
                    a.with_widget::<TextField, _>(id, |f, c| {
                        f.set_text(c, "/opt/google/chrome/chrome")
                    });
                }
                return;
            }
            match u.act(a, cmd) {
                Ok(true) => {
                    let action = if let Toggle(i) = u.page {
                        Some((u.rings[i].path.clone(), u.rings[i].locked))
                    } else {
                        None
                    };
                    let _ = u.go(System);
                    u.rings.clear();
                    u.busy = true;
                    let generation = u.generation;
                    let sender = tx.clone();
                    std::thread::spawn(move || {
                        sender.send((generation, system::run(action)));
                    });
                }
                Ok(false) => {}
                Err(e) => u.error(e),
            }
            u.draw(a)
        });
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use orbit_kit::theme::Theme;

    fn enter(u: &Ui, app: &mut App, i: usize, pw: &str) {
        app.with_widget::<PasswordField, _>(u.fields[i].unwrap(), |field, _| {
            *field = PasswordField::read_only(Secret::from(pw))
        })
        .unwrap();
    }
    #[test]
    fn setup_lock_recovery_and_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut u = Ui::new(Store::open(dir.path().join("test")).unwrap(), true);
        let mut a = App::new(Theme::default(), Size::new(740., 680.), 1.).unwrap();
        let master = "sample test password";
        u.go(Enroll).unwrap();
        u.draw(&mut a);
        let backup = Secret::from_bytes(u.recovery.expose());
        let code = vault::code(&u.seed, vault::step().unwrap());
        enter(&u, &mut a, 1, master);
        enter(&u, &mut a, 2, master);
        enter(&u, &mut a, 3, code.expose_str().unwrap());
        u.act(&mut a, Cmd::Submit).unwrap();
        assert!(u.session && u.two && u.seed.is_empty() && u.recovery.is_empty());
        u.go(Locked).unwrap();
        u.draw(&mut a);
        enter(&u, &mut a, 0, master);
        assert_eq!(u.act(&mut a, Cmd::Submit), Err(Error::Auth));
        assert!(!u.session);
        enter(&u, &mut a, 0, master);
        enter(&u, &mut a, 3, backup.expose_str().unwrap());
        u.act(&mut a, Cmd::Submit).unwrap();
        assert!(u.session && !u.two);
        u.go(Change).unwrap();
        u.draw(&mut a);
        enter(&u, &mut a, 0, master);
        enter(&u, &mut a, 1, "replacement password");
        enter(&u, &mut a, 2, "replacement password");
        u.act(&mut a, Cmd::Submit).unwrap();
        assert!(u.store.load(&Secret::from(master)).is_err());
        assert!(u.store.load(&Secret::from("replacement password")).is_ok());
        u.deadline = SystemTime::UNIX_EPOCH;
        u.act(&mut a, Cmd::Go(Home)).unwrap();
        assert!(!u.session && u.page == Locked);
    }
}
