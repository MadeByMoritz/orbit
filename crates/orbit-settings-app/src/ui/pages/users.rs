// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The account of the signed-in user: picture, full name and password.
//! Everything is written through AccountsService on the worker (the
//! current password is checked by PAM first), so a slow system service
//! never blocks the window.

use orbit_i18n::tr;
use std::path::PathBuf;
use std::sync::Arc;

use image::RgbaImage;
use orbit_auth::users::AVATARS;
use orbit_kit::geom::{Insets, Size};
use orbit_kit::layout::{CrossAlign, Flex, Surface, Wrap};
use orbit_kit::widgets::{
    Button, ButtonKind, ComboBox, Image, Label, LabelStyle, MessageDialog, MessageKind,
    ProgressBar, Switch, TextField,
};
use orbit_kit::{Action, ActionKind, App, Placement, WidgetId};

use super::fingers::Fingers;
use super::{set_disabled, set_hidden, set_text, to_image, to_pixmap, Ctx, Page};
use crate::backend::accounts::{self, Avatar, Change, User};
use crate::backend::{Done, Job};
use crate::model::crop::{self, AVATAR_SIZE};
use crate::model::password::{self, Strength};
use crate::model::picture;
use crate::ui::form::Builder;
use crate::ui::widgets::crop::CropView;
use crate::ui::widgets::thumbs::{Cell, ThumbGrid};

/// Logical edge of the picture at the top of the page.
const HEAD: f32 = 96.0;
/// Logical edge of a picture to choose from.
const CELL: Size = Size::new(64.0, 64.0);
/// Longest logical edge of a photo being cut.
const CROP_SIDE: f32 = 280.0;
/// Width of the text fields.
const FIELD: f32 = 240.0;
/// Logical edge of a picture in the list of accounts.
const LIST_AVATAR: f32 = 40.0;

pub fn avatar_icon(name: &str) -> String {
    format!("avatar-{name}")
}

/// The bundled avatars as SVG, in the order of [`AVATARS`]. The icon theme
/// does not carry them: the login screen reads them from its own folder.
const AVATAR_ART: [&str; 20] = [
    include_str!("../../../../../assets/icons/avatars/astronaut.svg"),
    include_str!("../../../../../assets/icons/avatars/bear.svg"),
    include_str!("../../../../../assets/icons/avatars/dog.svg"),
    include_str!("../../../../../assets/icons/avatars/fox.svg"),
    include_str!("../../../../../assets/icons/avatars/frog.svg"),
    include_str!("../../../../../assets/icons/avatars/koala.svg"),
    include_str!("../../../../../assets/icons/avatars/lion.svg"),
    include_str!("../../../../../assets/icons/avatars/owl.svg"),
    include_str!("../../../../../assets/icons/avatars/panda.svg"),
    include_str!("../../../../../assets/icons/avatars/penguin.svg"),
    include_str!("../../../../../assets/icons/avatars/rabbit.svg"),
    include_str!("../../../../../assets/icons/avatars/tiger.svg"),
    include_str!("../../../../../assets/icons/avatars/cat.svg"),
    include_str!("../../../../../assets/icons/avatars/flower.svg"),
    include_str!("../../../../../assets/icons/avatars/heart.svg"),
    include_str!("../../../../../assets/icons/avatars/lightning.svg"),
    include_str!("../../../../../assets/icons/avatars/planet.svg"),
    include_str!("../../../../../assets/icons/avatars/rocket.svg"),
    include_str!("../../../../../assets/icons/avatars/star.svg"),
    include_str!("../../../../../assets/icons/avatars/wave.svg"),
];

/// Makes the bundled avatars known to the icons of `app`.
pub fn register_avatars(app: &mut App) {
    for (name, svg) in AVATARS.iter().zip(AVATAR_ART) {
        app.resources().icons.register(&avatar_icon(name), svg);
    }
}

/// Why a full name cannot be stored: the password database separates its
/// fields with colons and the parts of the name field with commas.
pub fn name_problem(name: &str) -> Option<&'static str> {
    if name.contains([':', ',']) || name.chars().any(char::is_control) {
        Some(tr(
            "Der Name darf keine Doppelpunkte, Kommas oder Steuerzeichen enthalten.",
        ))
    } else {
        None
    }
}

/// The cell of the grid that shows `avatar`; pictures from files are cut
/// copies and match no cell.
fn cell_of(avatar: &Avatar) -> Option<usize> {
    match avatar {
        Avatar::Builtin(name) => AVATARS.iter().position(|a| a == name),
        Avatar::Picture(_) => None,
    }
}

fn avatar_image(avatar: &Avatar, side: f32) -> Image {
    let fallback = || Image::icon(&avatar_icon(AVATARS[0]), side);
    match avatar {
        Avatar::Builtin(name) => Image::icon(&avatar_icon(name), side),
        Avatar::Picture(img) => {
            to_pixmap(img).map_or_else(fallback, |p| Image::pixmap(p, Size::new(side, side)))
        }
    }
}

/// The line under a name in the list of accounts.
fn account_detail(user: &User, current: &str) -> String {
    if user.login == current {
        tr!("{name} · angemeldet", name = user.login)
    } else {
        user.login.clone()
    }
}

/// The photo being cut and the widgets around it.
struct Cutting {
    path: PathBuf,
    source: Option<RgbaImage>,
}

#[derive(Debug, Clone, Copy)]
struct CropArea {
    column: WidgetId,
    slot: WidgetId,
    apply: WidgetId,
    cancel: WidgetId,
}

#[derive(Debug, Clone, Copy)]
struct Passwords {
    current: WidgetId,
    new: WidgetId,
    repeat: WidgetId,
    change: WidgetId,
    /// How strong the new password is.
    meter: WidgetId,
    strength: WidgetId,
    /// What is wrong, right where it is typed.
    note: WidgetId,
}

#[derive(Default)]
pub struct Users {
    /// Pictures of the user's folder, after the built-in ones in the grid.
    files: Vec<PathBuf>,
    head: Option<WidgetId>,
    title: Option<WidgetId>,
    /// The column listing every account.
    accounts: Option<WidgetId>,
    grid: Option<WidgetId>,
    file: Option<WidgetId>,
    open_file: Option<WidgetId>,
    picture_note: Option<WidgetId>,
    name_note: Option<WidgetId>,
    crop: Option<CropArea>,
    view: Option<WidgetId>,
    cutting: Option<Cutting>,
    /// The picture on its way to AccountsService.
    saving: Option<Avatar>,
    name: Option<WidgetId>,
    save_name: Option<WidgetId>,
    /// The name on its way to AccountsService.
    naming: Option<String>,
    passwords: Option<Passwords>,
    changing: bool,
    fingers: Fingers,
    /// Controls of the other accounts: login, UID, kind, removing.
    others: Vec<Other>,
    autologin: Option<WidgetId>,
    /// Login names behind the choice of who is signed in by itself.
    logins: Vec<String>,
    create: Option<Create>,
    /// The question before an account is removed.
    asking: Option<(WidgetId, u32)>,
}

#[derive(Debug, Clone)]
struct Other {
    login: String,
    uid: u32,
    kind: WidgetId,
    remove: WidgetId,
}

/// The form for a new account.
#[derive(Debug, Clone, Copy)]
struct Create {
    login: WidgetId,
    name: WidgetId,
    password: WidgetId,
    repeat: WidgetId,
    admin: WidgetId,
    add: WidgetId,
    note: WidgetId,
}

impl Users {
    fn show_head(&self, app: &mut App, cx: &Ctx<'_>) {
        let user = &cx.backend.snap.user;
        if let Some(slot) = self.head {
            for child in app.children(slot).to_vec() {
                app.remove(child);
            }
            app.add_child(slot, avatar_image(&user.avatar, HEAD));
        }
        if let Some(id) = self.title {
            set_text(app, id, user.display_name());
        }
    }

    /// Fills the list of accounts; the signed-in user comes first.
    fn show_accounts(&mut self, app: &mut App, cx: &Ctx<'_>) {
        let Some(column) = self.accounts else {
            return;
        };
        for child in app.children(column).to_vec() {
            app.remove(child);
        }
        let me = &cx.backend.snap.user;
        let mut users: Vec<User> = cx
            .backend
            .snap
            .users
            .iter()
            .filter(|u| u.login != me.login)
            .cloned()
            .collect();
        users.insert(0, me.clone());
        self.others.clear();
        for user in &users {
            let line = app.add_child(column, Wrap::new().spacing(12.0));
            app.add_child(line, avatar_image(&user.avatar, LIST_AVATAR));
            let names = app.add_child(line, Flex::column().spacing(2.0));
            app.update_props(names, |p| {
                p.min.w = 140.0;
                p.flex = 1.0;
            });
            app.add_child(names, Label::new(user.display_name()));
            app.add_child(
                names,
                Label::new(&account_detail(user, &me.login)).style(LabelStyle::Dim),
            );
            let kinds = [tr("Standard"), tr("Administrator")];
            let kind = ComboBox::new(&kinds).selected(usize::from(user.admin));
            let kind = app.add_child(line, kind.width(150.0));
            let remove = app.add_child(line, Button::new(tr("Entfernen")));
            if user.login == me.login {
                // Nobody takes the rights or the account from under
                // themselves.
                set_disabled(app, kind, true);
                set_disabled(app, remove, true);
            } else {
                self.others.push(Other {
                    login: user.login.clone(),
                    uid: user.uid,
                    kind,
                    remove,
                });
            }
        }
        self.logins = users.iter().map(|u| u.login.clone()).collect();
        let mut names = vec![tr("Niemand").to_owned()];
        names.extend(users.iter().map(|u| u.display_name().to_owned()));
        let chosen = cx.backend.autologin();
        let at = self.logins.iter().position(|l| Some(l) == chosen.as_ref());
        if let Some(id) = self.autologin {
            app.with_widget::<ComboBox, _>(id, |w, c| {
                w.set_items(c, &names, Some(at.map_or(0, |i| i + 1)));
            });
        }
    }

    fn ask_remove(&mut self, app: &mut App, other: &Other) {
        let text = tr!(
            "Soll das Konto „{name}“ entfernt werden? Mit den Dateien ist auch der ganze persönliche Ordner weg.",
            name = other.login
        );
        let question = MessageDialog::new(MessageKind::Warning, tr("Konto entfernen"), &text)
            .buttons(&[
                tr("Konto und Dateien"),
                tr("Nur das Konto"),
                tr("Abbrechen"),
            ])
            .default_button(2)
            .cancel_button(2);
        let popup = app.open_popup(question, Placement::Center);
        app.set_focus(Some(popup));
        self.asking = Some((popup, other.uid));
    }

    /// Handles the answer to the question; returns whether it was one.
    fn answer(&mut self, app: &mut App, cx: &mut Ctx<'_>, a: &Action) -> bool {
        let Some((popup, uid)) = self.asking.filter(|(popup, _)| *popup == a.source) else {
            return false;
        };
        let chosen = match a.kind {
            ActionKind::Activated(i) => Some(i),
            ActionKind::Cancelled | ActionKind::PopupClosed => Some(2),
            _ => None,
        };
        if let Some(i) = chosen {
            self.asking = None;
            if a.kind != ActionKind::PopupClosed {
                app.close_popup(popup);
            }
            if i < 2 {
                cx.out
                    .jobs
                    .push(Job::Account(Change::Delete { uid, files: i == 0 }));
            }
        }
        true
    }

    fn add_account(&mut self, app: &mut App, cx: &mut Ctx<'_>) {
        let Some(c) = self.create else { return };
        let text = |id| {
            app.widget::<TextField>(id)
                .map(|w| w.text().to_owned())
                .unwrap_or_default()
        };
        let (login, name) = (text(c.login).trim().to_owned(), text(c.name));
        let (password, repeat) = (text(c.password), text(c.repeat));
        let admin = app.widget::<Switch>(c.admin).is_some_and(Switch::is_on);
        let problem = accounts::login_problem(&login, &cx.backend.snap.users)
            .or_else(|| name_problem(&name))
            .or_else(|| {
                password
                    .is_empty()
                    .then(|| tr("Das Konto braucht ein Passwort."))
            })
            .or_else(|| {
                (password != repeat).then(|| tr("Die beiden Passwörter sind nicht gleich."))
            });
        Self::inline(app, Some(c.note), problem.unwrap_or_default());
        if problem.is_some() {
            return;
        }
        set_disabled(app, c.add, true);
        cx.out.jobs.push(Job::Account(Change::Create {
            login,
            real_name: name.trim().to_owned(),
            password,
            admin,
        }));
    }

    /// Controls for who is signed in by itself and for new accounts.
    fn build_manage(&mut self, b: &mut Builder<'_>, page: WidgetId, s: WidgetId) {
        let row = b.row(s, "user.autologin");
        self.autologin = Some(b.add(row, ComboBox::new(&[tr("Niemand")]).width(FIELD)));
        b.hint(
            row,
            tr("Nach dem Einschalten geht es ohne Passwort los. Wer das Gerät in die Hand bekommt, kommt dann an alle Dateien dieses Kontos."),
        );
        let s = b.section(page, tr("Konto hinzufügen"));
        let row = b.row(s, "user.create");
        let field = |b: &mut Builder<'_>, hint: &str, secret: bool| {
            let field = TextField::new("").placeholder(hint).password(secret);
            b.add(row, field.width(FIELD))
        };
        let login = field(b, tr("Anmeldename, zum Beispiel kim"), false);
        let name = field(b, tr("Vor- und Nachname"), false);
        let password = field(b, tr("Passwort"), true);
        let repeat = field(b, tr("Passwort wiederholen"), true);
        let admin = b.add(
            row,
            Switch::new(tr("Darf das System verändern (Administrator)")),
        );
        let note = b.text(row, "");
        set_hidden(b.app, note, true);
        let add = b.add(
            row,
            Button::new(tr("Konto anlegen")).kind(ButtonKind::Default),
        );
        self.create = Some(Create {
            login,
            name,
            password,
            repeat,
            admin,
            add,
            note,
        });
    }

    fn inline(app: &mut App, id: Option<WidgetId>, text: &str) {
        if let Some(id) = id {
            set_text(app, id, text);
            set_hidden(app, id, text.is_empty());
        }
    }

    /// Opens a typed or dropped picture file for cutting.
    fn open_picture(&mut self, app: &mut App, cx: &mut Ctx<'_>, input: &str) {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let path = match picture::path(input, home.as_deref()) {
            Ok(p) if p.is_file() => p,
            Ok(_) => {
                Self::inline(app, self.picture_note, tr("Diese Datei gibt es nicht."));
                return;
            }
            Err(problem) => {
                let text = match problem {
                    picture::Problem::Empty => tr("Pfad zu einem Bild eingeben."),
                    picture::Problem::Relative => tr("Der Pfad muss mit / oder ~/ beginnen."),
                    picture::Problem::Format => {
                        tr("Nur PNG- und JPEG-Bilder lassen sich verwenden.")
                    }
                };
                Self::inline(app, self.picture_note, text);
                return;
            }
        };
        Self::inline(app, self.picture_note, "");
        self.close_crop(app);
        cx.out.jobs.push(Job::CropSource(path.clone()));
        self.cutting = Some(Cutting { path, source: None });
    }

    fn show_strength(&self, app: &mut App, cx: &Ctx<'_>) {
        let Some(p) = self.passwords else {
            return;
        };
        let new = app
            .widget::<TextField>(p.new)
            .map(|w| w.text().to_owned())
            .unwrap_or_default();
        let rating: Option<Strength> =
            (!new.is_empty()).then(|| password::strength(&new, &cx.backend.snap.user.login));
        set_hidden(app, p.meter, rating.is_none());
        set_hidden(app, p.strength, rating.is_none());
        if let Some(r) = rating {
            app.with_widget::<ProgressBar, _>(p.meter, |w, wcx| {
                w.set_value(wcx, Some(r.fraction()));
            });
            set_text(app, p.strength, r.hint());
        }
    }

    /// Back to the cell of the stored picture.
    fn reselect(&self, app: &mut App, cx: &Ctx<'_>) {
        let cell = cell_of(&cx.backend.snap.user.avatar);
        if let Some(id) = self.grid {
            app.with_widget::<ThumbGrid, _>(id, |w, wcx| {
                if w.current() != cell {
                    w.select(wcx, cell);
                }
            });
        }
    }

    fn close_crop(&mut self, app: &mut App) {
        if let Some(view) = self.view.take() {
            app.remove(view);
        }
        if let Some(c) = self.crop {
            set_hidden(app, c.column, true);
        }
        self.cutting = None;
    }

    fn save_picture(&mut self, cx: &mut Ctx<'_>, avatar: Avatar, image: &RgbaImage) {
        match crop::encode_png(image) {
            Ok(png) => {
                cx.out.jobs.push(Job::Picture {
                    login: cx.backend.snap.user.login.clone(),
                    png,
                });
                self.saving = Some(avatar);
            }
            Err(e) => cx.note(tr!("Benutzerbild nicht gespeichert: {fehler}", fehler = e)),
        }
    }

    fn choose(&mut self, app: &mut App, cx: &mut Ctx<'_>, index: usize) {
        self.close_crop(app);
        if let Some(&name) = AVATARS.get(index) {
            let image = app
                .resources()
                .icons
                .get(&avatar_icon(name), AVATAR_SIZE)
                .and_then(to_image);
            match image {
                Some(img) => self.save_picture(cx, Avatar::Builtin(name), &img),
                None => cx.note(tr("Das Bild ist nicht verfügbar.")),
            }
        } else if let Some(path) = self.files.get(index - AVATARS.len()) {
            cx.out.jobs.push(Job::CropSource(path.clone()));
            self.cutting = Some(Cutting {
                path: path.clone(),
                source: None,
            });
        }
    }

    fn open_crop(&mut self, app: &mut App, image: RgbaImage) {
        let (Some(c), Some(pixmap)) = (self.crop, to_pixmap(&image)) else {
            return;
        };
        self.view = Some(app.add_child(c.slot, CropView::new(pixmap, CROP_SIDE)));
        set_hidden(app, c.column, false);
        if let Some(cut) = &mut self.cutting {
            cut.source = Some(image);
        }
        app.set_focus(self.view);
    }

    fn apply_crop(&mut self, app: &mut App, cx: &mut Ctx<'_>) {
        let area = self
            .view
            .and_then(|v| app.widget::<CropView>(v))
            .map(CropView::crop);
        let source = self.cutting.take().and_then(|c| c.source);
        if let (Some(area), Some(source)) = (area, source) {
            let image = crop::render(&source, area, AVATAR_SIZE);
            self.save_picture(cx, Avatar::Picture(Arc::new(image.clone())), &image);
        }
        self.close_crop(app);
    }

    fn name_text(&self, app: &App) -> String {
        self.name
            .and_then(|id| app.widget::<TextField>(id))
            .map(|w| w.text().trim().to_owned())
            .unwrap_or_default()
    }

    fn update_save_name(&self, app: &mut App, cx: &Ctx<'_>) {
        let changed = self.name_text(app) != cx.backend.snap.user.real_name.trim();
        if let Some(id) = self.save_name {
            set_disabled(app, id, !changed || self.naming.is_some());
        }
    }

    fn save_name(&mut self, app: &mut App, cx: &mut Ctx<'_>) {
        let name = self.name_text(app);
        if self.naming.is_some() || name == cx.backend.snap.user.real_name.trim() {
            return;
        }
        if let Some(problem) = name_problem(&name) {
            Self::inline(app, self.name_note, problem);
            return;
        }
        Self::inline(app, self.name_note, "");
        cx.out.jobs.push(Job::RealName {
            login: cx.backend.snap.user.login.clone(),
            name: name.clone(),
        });
        self.naming = Some(name);
        self.update_save_name(app, cx);
    }

    fn password_texts(&self, app: &App) -> Option<(String, String, String)> {
        let p = self.passwords?;
        let text = |id| {
            app.widget::<TextField>(id)
                .map(|w| w.text().to_owned())
                .unwrap_or_default()
        };
        Some((text(p.current), text(p.new), text(p.repeat)))
    }

    fn lock_passwords(&self, app: &mut App) {
        if let Some(p) = self.passwords {
            for id in [p.current, p.new, p.repeat, p.change] {
                set_disabled(app, id, self.changing);
            }
        }
    }

    fn change_password(&mut self, app: &mut App, cx: &mut Ctx<'_>) {
        let Some((current, new, repeat)) = self.password_texts(app) else {
            return;
        };
        if self.changing {
            return;
        }
        let note = self.passwords.map(|p| p.note);
        if let Some(problem) = password::problem(&current, &new, &repeat) {
            Self::inline(app, note, problem);
            return;
        }
        Self::inline(app, note, tr("Das Passwort wird geändert …"));
        cx.out.jobs.push(Job::Password {
            login: cx.backend.snap.user.login.clone(),
            current,
            new,
        });
        self.changing = true;
        self.lock_passwords(app);
    }
}

impl Page for Users {
    fn build(&mut self, b: &mut Builder<'_>, page: WidgetId, cx: &mut Ctx<'_>) {
        *self = Users {
            files: cx.backend.pictures(),
            ..Users::default()
        };
        let user = cx.backend.snap.user.clone();
        register_avatars(b.app);

        let s = b.section(page, tr("Konto"));
        let head = b.add(s, Flex::row().spacing(16.0).cross(CrossAlign::Center));
        let frame = b.add(
            head,
            Flex::row()
                .padding(Insets::all(2.0))
                .surface(Surface::Sunken),
        );
        self.head = Some(frame);
        let names = b.add(head, Flex::column().spacing(4.0));
        self.title = Some(b.add(names, Label::new("").style(LabelStyle::Heading)));
        b.add(
            names,
            Label::new(&tr!("Anmeldename: {name}", name = user.login)).style(LabelStyle::Dim),
        );
        self.show_head(b.app, cx);

        let row = b.row(s, "user.avatar");
        let mut cells: Vec<Cell> = AVATARS
            .iter()
            .map(|name| Cell {
                label: String::new(),
                icon: Some(avatar_icon(name)),
                // Twice the cell, so the pictures stay sharp on 2x screens.
                picture: b
                    .app
                    .resources()
                    .icons
                    .get(&avatar_icon(name), (CELL.w * 2.0) as u32)
                    .cloned()
                    .map(Arc::new),
            })
            .collect();
        cells.extend(self.files.iter().map(|p| Cell {
            label: String::new(),
            icon: Some("image-x-generic".into()),
            picture: cx.pictures.get(p),
        }));
        self.grid = Some(
            b.add(
                row,
                ThumbGrid::new(cells, CELL, false)
                    .selected(cell_of(&user.avatar))
                    .accept_drops(),
            ),
        );
        let missing = cx.pictures.missing(&self.files);
        if !missing.is_empty() {
            cx.out.jobs.push(Job::Squares(missing));
        }
        b.hint(
            row,
            tr("Fotos aus dem Ordner „Bilder“ stehen hinter den mitgelieferten Bildern; ein Klick öffnet den Zuschnitt."),
        );
        let line = b.line(row);
        self.file = Some(
            b.add(
                line,
                TextField::new("")
                    .placeholder(tr("Pfad eingeben oder Bild auf das Raster ziehen"))
                    .width(FIELD + 80.0),
            ),
        );
        self.open_file = Some(b.add(line, Button::new(tr("Öffnen"))));
        let note = b.hint(row, "");
        set_hidden(b.app, note, true);
        self.picture_note = Some(note);
        let column = b.add(row, Flex::column().spacing(8.0).cross(CrossAlign::Start));
        let slot = b.add(column, Flex::row());
        b.hint(
            column,
            tr("Der Rahmen zeigt den Ausschnitt: Ziehen verschiebt ihn, das Mausrad oder + und - ändern seine Größe."),
        );
        let line = b.line(column);
        let apply = b.add(
            line,
            Button::new(tr("Übernehmen")).kind(ButtonKind::Default),
        );
        let cancel = b.add(line, Button::new(tr("Abbrechen")));
        b.app.update_props(column, |p| p.hidden = true);
        self.crop = Some(CropArea {
            column,
            slot,
            apply,
            cancel,
        });

        let row = b.row(s, "user.name");
        let line = b.line(row);
        self.name = Some(
            b.add(
                line,
                TextField::new(&user.real_name)
                    .placeholder(tr("Vor- und Nachname"))
                    .width(FIELD),
            ),
        );
        self.save_name = Some(b.add(line, Button::new(tr("Speichern"))));
        b.hint(row, tr("Erscheint bei der Anmeldung und im Startmenü."));
        let note = b.hint(row, "");
        set_hidden(b.app, note, true);
        self.name_note = Some(note);
        self.update_save_name(b.app, cx);

        let s = b.section(page, tr("Passwort"));
        let row = b.row(s, "user.password");
        let fields = b.add(row, Flex::column().spacing(8.0).cross(CrossAlign::Start));
        let field = |b: &mut Builder<'_>, placeholder: &str| {
            b.add(
                fields,
                TextField::new("")
                    .placeholder(placeholder)
                    .password(true)
                    .width(FIELD),
            )
        };
        let current = field(b, tr("Aktuelles Passwort"));
        let new = field(b, tr("Neues Passwort"));
        let meter = b.add(fields, ProgressBar::new(Some(0.0)));
        b.app.update_props(meter, |p| {
            p.min.w = FIELD;
            p.max.w = FIELD;
            p.hidden = true;
        });
        let strength = b.hint(fields, "");
        set_hidden(b.app, strength, true);
        let repeat = field(b, tr("Neues Passwort wiederholen"));
        let note = b.text(fields, "");
        set_hidden(b.app, note, true);
        let change = b.add(
            fields,
            Button::new(tr("Passwort ändern")).kind(ButtonKind::Default),
        );
        b.hint(row, tr("Gilt für die Anmeldung und die Bildschirmsperre."));
        self.passwords = Some(Passwords {
            current,
            new,
            repeat,
            change,
            meter,
            strength,
            note,
        });

        self.fingers.build(b, page, cx);

        let s = b.section(page, tr("Alle Konten"));
        let column = b.add(s, Flex::column().spacing(12.0));
        b.mark("user.accounts", column);
        self.accounts = Some(column);
        self.build_manage(b, page, s);
        self.show_accounts(b.app, cx);
        if cx.backend.snap.users.is_empty() {
            cx.out.jobs.push(Job::LoadUsers);
        }
    }

    fn action(&mut self, app: &mut App, cx: &mut Ctx<'_>, a: &Action) -> bool {
        if self.answer(app, cx, a) || self.fingers.action(app, cx, a) {
            return true;
        }
        let src = Some(a.source);
        let crop = self.crop;
        let pw = self.passwords;
        let new = self.create;
        match &a.kind {
            ActionKind::Selected(Some(i)) if src == self.autologin => {
                let user = i.checked_sub(1).and_then(|i| self.logins.get(i).cloned());
                if user != cx.backend.autologin() {
                    cx.out.jobs.push(Job::Account(Change::Autologin(user)));
                }
            }
            ActionKind::Selected(Some(i)) if self.others.iter().any(|o| Some(o.kind) == src) => {
                if let Some(o) = self.others.iter().find(|o| Some(o.kind) == src) {
                    cx.out.jobs.push(Job::Account(Change::Admin {
                        login: o.login.clone(),
                        admin: *i == 1,
                    }));
                }
            }
            ActionKind::Clicked if self.others.iter().any(|o| Some(o.remove) == src) => {
                if let Some(o) = self.others.iter().find(|o| Some(o.remove) == src).cloned() {
                    self.ask_remove(app, &o);
                }
            }
            ActionKind::Clicked if src == new.map(|c| c.add) => self.add_account(app, cx),
            ActionKind::Submitted(_) if src == new.map(|c| c.repeat) => self.add_account(app, cx),
            ActionKind::Selected(Some(i)) if src == self.grid => self.choose(app, cx, *i),
            ActionKind::Clicked if src == crop.map(|c| c.apply) => self.apply_crop(app, cx),
            ActionKind::Clicked if src == crop.map(|c| c.cancel) => {
                self.close_crop(app);
                self.reselect(app, cx);
            }
            ActionKind::Dropped(payload, _) if src == self.grid => {
                let input = payload.data.clone();
                self.open_picture(app, cx, &input);
            }
            ActionKind::Submitted(text) if src == self.file => {
                let text = text.clone();
                self.open_picture(app, cx, &text);
            }
            ActionKind::TextChanged(_) if src == self.file => {
                Self::inline(app, self.picture_note, "");
            }
            ActionKind::Clicked if src == self.open_file => {
                let text = self
                    .file
                    .and_then(|id| app.widget::<TextField>(id))
                    .map(|f| f.text().to_owned())
                    .unwrap_or_default();
                self.open_picture(app, cx, &text);
            }
            ActionKind::TextChanged(_) if src == pw.map(|p| p.new) => {
                self.show_strength(app, cx);
                Self::inline(app, pw.map(|p| p.note), "");
            }
            ActionKind::TextChanged(_)
                if src == pw.map(|p| p.current) || src == pw.map(|p| p.repeat) =>
            {
                Self::inline(app, pw.map(|p| p.note), "");
            }
            ActionKind::TextChanged(_) if src == self.name => {
                Self::inline(app, self.name_note, "");
                self.update_save_name(app, cx);
            }
            ActionKind::Submitted(_) if src == self.name => self.save_name(app, cx),
            ActionKind::Clicked if src == self.save_name => self.save_name(app, cx),
            ActionKind::Submitted(_) if src == pw.map(|p| p.current) => {
                app.set_focus(pw.map(|p| p.new));
            }
            ActionKind::Submitted(_) if src == pw.map(|p| p.new) => {
                app.set_focus(pw.map(|p| p.repeat));
            }
            ActionKind::Submitted(_) if src == pw.map(|p| p.repeat) => {
                self.change_password(app, cx);
            }
            ActionKind::Clicked if src == pw.map(|p| p.change) => self.change_password(app, cx),
            _ => return false,
        }
        true
    }

    fn leave(&mut self, cx: &mut Ctx<'_>) {
        self.fingers.leave(cx);
    }

    fn refresh(&mut self, app: &mut App, cx: &mut Ctx<'_>) {
        // The account arrives completed from AccountsService after the
        // first frame; only the parts that show it change.
        self.show_head(app, cx);
        self.show_accounts(app, cx);
        if self.naming.is_none() {
            let name = cx.backend.snap.user.real_name.clone();
            if let Some(id) = self.name {
                app.with_widget::<TextField, _>(id, |w, wcx| {
                    if w.text() != name {
                        w.set_text(wcx, &name);
                    }
                });
            }
            self.update_save_name(app, cx);
        }
        if self.saving.is_none() && self.cutting.is_none() {
            self.reselect(app, cx);
        }
    }

    fn done(&mut self, app: &mut App, cx: &mut Ctx<'_>, done: &Done) {
        match done {
            Done::Finger(answer) => self.fingers.done(app, cx, answer),
            Done::Square(path, _) => {
                let picture = cx.pictures.get(path);
                if let (Some(i), Some(id)) = (self.files.iter().position(|p| p == path), self.grid)
                {
                    app.with_widget::<ThumbGrid, _>(id, |w, wcx| {
                        w.set_picture(wcx, AVATARS.len() + i, picture);
                    });
                }
            }
            Done::CropSource(path, result) => {
                if self.cutting.as_ref().is_none_or(|c| &c.path != path) {
                    return;
                }
                match result {
                    Ok(img) => self.open_crop(app, img.clone()),
                    Err(e) => {
                        self.cutting = None;
                        Self::inline(
                            app,
                            self.picture_note,
                            &tr!("Das Bild lässt sich nicht öffnen: {fehler}", fehler = e),
                        );
                        self.reselect(app, cx);
                    }
                }
            }
            Done::Picture(result) => {
                let saving = self.saving.take();
                match (result, saving) {
                    (Ok(()), Some(avatar)) => {
                        cx.backend.snap.user.avatar = avatar;
                        self.show_head(app, cx);
                        cx.note(tr("Das Benutzerbild ist gespeichert."));
                    }
                    (Ok(()), None) => {}
                    (Err(e), _) => {
                        cx.note(tr!("Benutzerbild nicht gespeichert: {fehler}", fehler = e));
                        self.reselect(app, cx);
                    }
                }
            }
            Done::Account(result) => {
                if let Some(c) = self.create {
                    set_disabled(app, c.add, false);
                    match result {
                        Ok(()) => {
                            for id in [c.login, c.name, c.password, c.repeat] {
                                app.with_widget::<TextField, _>(id, |w, wcx| w.set_text(wcx, ""));
                            }
                            cx.note(tr("Die Konten sind geändert."));
                        }
                        Err(e) => cx.note(e.clone()),
                    }
                }
                // Shows what holds now, also after a refusal.
                self.show_accounts(app, cx);
            }
            Done::RealName(result) => {
                let naming = self.naming.take();
                match (result, naming) {
                    (Ok(()), Some(name)) => {
                        cx.backend.snap.user.real_name = name;
                        self.show_head(app, cx);
                        cx.note(tr("Der Name ist gespeichert."));
                    }
                    (Ok(()), None) => {}
                    (Err(e), _) => Self::inline(
                        app,
                        self.name_note,
                        &tr!("Name nicht gespeichert: {fehler}", fehler = e),
                    ),
                }
                self.update_save_name(app, cx);
            }
            Done::Password(outcome) => {
                self.changing = false;
                self.lock_passwords(app);
                let note = self.passwords.map(|p| p.note);
                if outcome.is_success() {
                    if let Some(p) = self.passwords {
                        for id in [p.current, p.new, p.repeat] {
                            app.with_widget::<TextField, _>(id, |w, wcx| w.set_text(wcx, ""));
                        }
                    }
                    self.show_strength(app, cx);
                    Self::inline(app, note, "");
                    cx.note(outcome.message());
                } else {
                    Self::inline(app, note, &outcome.message());
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_with_field_separators_are_refused() {
        assert!(name_problem("Kim Beispiel").is_none());
        assert!(name_problem("Jörg Müller-Lüdenscheidt").is_none());
        assert!(name_problem("Kim, Raum 4").is_some());
        assert!(name_problem("a:b").is_some());
        assert!(name_problem("Kim\nBeispiel").is_some());
    }

    #[test]
    fn the_signed_in_account_is_marked() {
        let u = User {
            login: "kim".into(),
            real_name: "Kim".into(),
            avatar: Avatar::Builtin(AVATARS[0]),
            uid: 1000,
            admin: true,
        };
        assert_eq!(account_detail(&u, "kim"), "kim · angemeldet");
        assert_eq!(account_detail(&u, "robin"), "kim");
    }

    #[test]
    fn built_in_pictures_have_a_cell() {
        assert_eq!(cell_of(&Avatar::Builtin(AVATARS[3])), Some(3));
        let photo = Avatar::Picture(Arc::new(RgbaImage::new(1, 1)));
        assert_eq!(cell_of(&photo), None);
        assert_eq!(avatar_icon("cat"), "avatar-cat");
    }
}
