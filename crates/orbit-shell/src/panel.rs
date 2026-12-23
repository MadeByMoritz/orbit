// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The controller of `orbit-panel`: panel bar, status popups, window
//! menus, start menu, logout dialog and run dialog in one process.
//!
//! It owns the models, turns compositor and system events into widget
//! updates and widget actions into requests to its [`Backend`]. The
//! surfaces come from a [`Surfaces`] host.

use orbit_i18n::tr;
use orbit_ipc::Shared;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use orbit_kit::geom::{Insets, Point, Rect, Size};
use orbit_kit::layout::{CrossAlign, Flex, Spacer};
use orbit_kit::widgets::{
    Button, ButtonKind, ComboBox, Dialog, Image, Label, LabelStyle, Menu, MenuItem, Slider, Switch,
    TextField,
};
use orbit_kit::{Action, ActionKind, App, Placement, WidgetId};
use orbit_system::audio::AudioState;
use orbit_system::backlight::BacklightState;
use orbit_system::bluetooth::{
    AgentReply, AgentRequest, AgentRequestKind, BluetoothEvent, BluetoothState, Device as BtDevice,
};
use orbit_system::network::{Manager, NetworkEvent, NetworkState, Security};
use orbit_system::power::{PowerEvent, PowerProfile, PowerState};
use orbit_system::tray::{TrayItem, TrayState};
use orbit_system::ActionId;
use orbit_xdg::{BaseDirs, DesktopEntry, UserDir, UserDirs};

use crate::backend::{Backend, NotifyCommand, SystemCommand};
use crate::bridge::Summary;
use crate::cast::{CastCommand, CastEvent, Display, Reason};
use crate::find::{Found, Wanted};
use crate::icons::{IconResolver, FALLBACK_APP};
use crate::model::calendar::MonthGrid;
use crate::model::clock::{self, LocalTime};
use crate::model::start::{
    category_name, Column, Item, LeftRow, Nav, Outcome, Place, Power, StartModel,
};
use crate::model::status::{self, Indicator};
use crate::model::tasks::{MenuRow, TaskModel, DESKTOPS};
use crate::model::warn::{device_name, Space, Step, Warner};
use crate::surface::{Anchor, Keyboard, SurfaceId, SurfaceSpec, Surfaces};
use crate::ui::bar::{
    BarButton, Clock, DesktopSwitcher, PanelParts, PanelRoot, ShowDesktop, TaskList, TaskView,
    SEARCH_WIDTH,
};
use crate::ui::common::{IconRef, BAR_HEIGHT, PANEL_HEIGHT};
use crate::ui::orb::StartOrb;
use crate::ui::rows::{CalendarView, ListRow, PopupFrame, RowStyle, POPUP_MARGIN};
use crate::ui::scroll::ScrollColumn;
use crate::ui::start::{Footer, StartMenu, UserHeader, MENU_HEIGHT, MENU_MARGIN, MENU_WIDTH};
use crate::ui::switcher::{self, SwitchEntry, SwitcherView};
use crate::ui::tray::{self, TrayBox, TrayButton};
use crate::updates::Pending;

/// Who is logged in, for the start menu header.
#[derive(Debug, Clone, PartialEq)]
pub struct UserInfo {
    pub name: String,
    pub detail: String,
    pub avatar: Option<PathBuf>,
}

/// When the picture of `user` was last written; a new picture under the
/// same path (`~/.face`) shows up as a new stamp.
fn avatar_stamp(user: &UserInfo) -> Option<std::time::SystemTime> {
    let path = user.avatar.as_deref()?;
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The settings the panel follows.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelSettings {
    pub height: u32,
    pub clock_24h: bool,
    pub clock_seconds: bool,
    pub clock_date: bool,
    /// The search field next to the start button.
    pub show_search: bool,
    /// The desktop switcher next to the start button.
    pub show_desktops: bool,
    /// How many desktops there are.
    pub desktops: u8,
    /// Titles in the window list.
    pub task_titles: bool,
    /// Programs whose symbols are always visible.
    pub tray: Vec<String>,
    /// The charge next to the battery symbol.
    pub battery_percent: bool,
    pub saver_below: u32,
    /// At the upper edge instead of the lower one.
    pub top: bool,
    /// Shows only while the pointer is there.
    pub auto_hide: bool,
    /// Days from Monday to the first day of a calendar week.
    pub week_shift: u32,
    pub animations: bool,
    pub keyboard_layouts: Vec<String>,
    pub terminal: String,
    pub file_manager: String,
    /// What the start menu finds besides programs.
    pub search: orbit_settings::Search,
}

impl Default for PanelSettings {
    fn default() -> Self {
        Self {
            clock_24h: true,
            clock_seconds: false,
            clock_date: true,
            show_search: true,
            show_desktops: true,
            desktops: DESKTOPS,
            task_titles: true,
            tray: Vec::new(),
            height: 36,
            battery_percent: false,
            saver_below: 0,
            top: false,
            auto_hide: false,
            week_shift: 0,
            animations: true,
            keyboard_layouts: Vec::new(),
            terminal: String::new(),
            file_manager: String::new(),
            search: orbit_settings::Search::default(),
        }
    }
}

/// Status popups of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PopupKind {
    /// Wireless displays, while the list is open or one is in use.
    Cast,
    /// Screen sharing, only while it goes on.
    Sharing,
    Network,
    Volume,
    Battery,
    Bluetooth,
    Layout,
    Bell,
    Clock,
    /// Symbols of programs that are not always visible.
    Tray,
    /// Updates that wait, only while there are some.
    Updates,
}

/// What a widget inside a popup does.
#[derive(Debug, Clone, PartialEq)]
enum Cmd {
    /// What goes to the display: screens and windows as in the list.
    CastWhat(Vec<String>),
    CastSound,
    CastTo(Display),
    CastStop,
    StopSharing,
    /// Take this keyboard layout.
    Layout(usize),
    Wifi {
        device: String,
        ap: String,
        secure: bool,
        known: bool,
        connected: bool,
        /// Needs more than a password; the settings ask for it.
        enterprise: bool,
    },
    WifiSwitch,
    Airplane,
    Scan(String),
    Password,
    PasswordGo,
    OutVolume,
    OutMute,
    InVolume,
    InMute,
    OutDevice(Vec<String>),
    Profile(Vec<String>),
    Brightness,
    BtSwitch(String),
    BtDevice {
        path: String,
        connected: bool,
    },
    BtPair(String),
    /// Yes or no to the question of the pairing agent.
    BtAnswer(bool),
    /// The field for the code the agent asks for.
    BtCode,
    Dnd,
    Clear,
    Note(u32),
    Calendar,
    /// Open the page of the settings that shows and installs updates.
    OpenUpdates,
}

struct OpenPopup {
    kind: PopupKind,
    root: WidgetId,
    content: WidgetId,
    filled: Filled,
    /// What the content was built from, see [`Panel::popup_shape`].
    shape: Option<String>,
}

/// What building the content of a popup leaves behind.
#[derive(Default)]
struct Filled {
    cmds: HashMap<WidgetId, Cmd>,
    levels: Vec<Level>,
    /// Where the symbols behind the arrow are, and their buttons.
    tray: Option<(WidgetId, Vec<(WidgetId, String)>)>,
}

/// A slider row that follows its value without being built again: the
/// pointer may hold the thumb.
struct Level {
    cmd: Cmd,
    slider: WidgetId,
    percent: WidgetId,
    mute: Option<WidgetId>,
}

/// Connecting to a Wi-Fi network from the popup.
#[derive(Debug, Clone, PartialEq)]
struct WifiJob {
    /// Path of the access point.
    ap: String,
    id: Option<ActionId>,
    /// Why it failed.
    problem: Option<&'static str>,
}

/// Pairing or connecting a Bluetooth device from the popup.
#[derive(Debug, Clone, PartialEq)]
struct BtJob {
    device: String,
    id: Option<ActionId>,
    pairing: bool,
    failed: bool,
}

/// Tallest list of nearby Bluetooth devices before it scrolls.
const NEARBY_HEIGHT: f32 = 252.0;

/// Unpaired devices worth showing: those that tell a name. BlueZ puts the
/// address in its place, with dashes, when there is none.
fn nearby(b: &BluetoothState) -> Vec<&BtDevice> {
    b.devices
        .iter()
        .filter(|d| !d.paired && !d.name.is_empty())
        .filter(|d| !d.name.replace('-', ":").eq_ignore_ascii_case(&d.address))
        .collect()
}

/// Widgets of the bar.
struct BarIds {
    parts: PanelParts,
    /// Opens the field with the other symbols, and what it sits in.
    tray_arrow: WidgetId,
    tray_arrow_box: WidgetId,
    tray: WidgetId,
    tray_buttons: Vec<(WidgetId, String)>,
    status: Vec<(PopupKind, WidgetId)>,
    clock: WidgetId,
}

struct StartIds {
    root: WidgetId,
    list: WidgetId,
    scroll: WidgetId,
    places: WidgetId,
    footer: WidgetId,
    rows: HashMap<WidgetId, Item>,
}

/// What a context menu opened by the panel is about.
#[derive(Debug, Clone, PartialEq)]
enum MenuOwner {
    Window,
    Tray(String),
}

/// The wireless display.
#[derive(Debug, Default)]
struct Cast {
    displays: Vec<Display>,
    searching: bool,
    /// The list is about to open.
    opening: bool,
    /// Chosen screen or window, as the program names it.
    what: String,
    silent: bool,
    target: Option<Display>,
    showing: bool,
    /// The sound was sent to the display; the user may have changed it
    /// since.
    routed: bool,
    problem: Option<String>,
}

/// Symbols next to each other in the field behind the arrow.
const TRAY_COLUMNS: usize = 5;

/// The name settings know a program's symbol by. The key changes with every
/// start, and so do the numbers Chromium and Electron give their symbols.
fn symbol_name(item: &TrayItem) -> String {
    if item.id.is_empty() || item.id.starts_with("chrome_status_icon") {
        let tip = item.tooltip.as_ref().map_or("", |t| t.title.as_str());
        let name = [item.title.as_str(), tip]
            .into_iter()
            .find(|t| !t.is_empty());
        if let Some(name) = name {
            return name.to_owned();
        }
    }
    item.id.clone()
}

/// What a symbol looks like.
struct Symbol {
    key: String,
    icon: IconRef,
    tip: String,
}

/// Brings the buttons of one place in line with its symbols.
fn fill_tray(
    app: &mut App,
    parent: WidgetId,
    buttons: &mut Vec<(WidgetId, String)>,
    items: Vec<Symbol>,
) {
    if !buttons
        .iter()
        .map(|b| &b.1)
        .eq(items.iter().map(|i| &i.key))
    {
        for (id, _) in buttons.drain(..) {
            app.remove(id);
        }
        for i in &items {
            let id = app.add_child(parent, TrayButton::new(&i.key));
            buttons.push((id, i.key.clone()));
        }
    }
    for ((id, _), i) in buttons.iter().zip(items) {
        app.with_widget::<TrayButton, _>(*id, |w, cx| w.set(cx, i.icon, &i.tip));
        app.update_props(*id, |p| p.tooltip = (!i.tip.is_empty()).then_some(i.tip));
    }
}

/// Volume step of the mouse wheel over the speaker icon.
/// Reads the chosen row of the start menu aloud, even while the keyboard is
/// still with the search field of the bar.
fn read_row(app: &mut App, row: Option<WidgetId>) {
    let row = row.and_then(|id| app.widget::<ListRow>(id));
    if let Some(title) = row.map(|r| r.title().to_owned()) {
        app.announce(&title);
    }
}

/// Drives fill slowly.
const DRIVES_EVERY: Duration = Duration::from_secs(600);

/// Space where the system and the home of the user live.
fn spaces(home: &std::path::Path) -> Vec<Space> {
    let mut found: Vec<(u64, Space)> = Vec::new();
    for path in [std::path::Path::new("/"), home] {
        let Ok(s) = rustix::fs::statvfs(path) else {
            continue;
        };
        if !found.iter().any(|(id, _)| *id == s.f_fsid) {
            let space = Space {
                path: path.display().to_string(),
                total: s.f_blocks.saturating_mul(s.f_frsize),
                free: s.f_bavail.saturating_mul(s.f_frsize),
            };
            found.push((s.f_fsid, space));
        }
    }
    found.into_iter().map(|(_, s)| s).collect()
}

const WHEEL_STEP: f64 = 0.05;

pub struct Panel {
    backend: Box<dyn Backend>,
    base: BaseDirs,
    settings: PanelSettings,
    user: UserInfo,
    user_stamp: Option<std::time::SystemTime>,
    /// Reads the account again when the start menu opens; `None` keeps
    /// the user given at start (tests, previews).
    user_source: Option<Box<dyn Fn() -> UserInfo>>,
    tasks: TaskModel,
    start: StartModel,
    /// All desktop entries including hidden ones, for window icons.
    entries: Vec<DesktopEntry>,
    icons: IconResolver,
    user_dirs: UserDirs,
    saving: bool,
    power: PowerState,
    network: NetworkState,
    audio: AudioState,
    bluetooth: BluetoothState,
    backlight: BacklightState,
    tray: TrayState,
    /// A symbol is on its way between bar and field.
    tray_drag: bool,
    /// Screens and windows programs watch live.
    sharing: Vec<Shared>,
    /// The widget of the window switcher while it is shown.
    switcher_view: Option<WidgetId>,
    /// What an upgrade would bring, as PinkPkg said last.
    updates: Pending,
    /// The active keyboard layout.
    layout: usize,
    cast: Cast,
    /// Screens by name.
    outputs: Vec<String>,
    notes: Summary,
    bar: Option<BarIds>,
    start_ids: Option<StartIds>,
    popup: Option<OpenPopup>,
    menu: Option<(WidgetId, MenuOwner)>,
    calendar: Option<MonthGrid>,
    /// Adapter that searches for devices because the popup is open.
    discovering: Option<String>,
    bt_job: Option<BtJob>,
    bt_ask: Option<AgentRequest>,
    bt_code: String,
    wifi_job: Option<WifiJob>,
    wifi_password: Option<(String, String)>,
    password_text: String,
    confirm: Option<(Power, WidgetId, WidgetId)>,
    clock_deadline: Option<Instant>,
    warner: Warner,
    /// When to look at the space on the drives again.
    drives_at: Option<Instant>,
    start_requested: Option<Instant>,
    /// Signal to first frame of the last start menu opening.
    pub last_open: Option<Duration>,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// Convert model menu rows into kit menu items.
fn menu_items(rows: &[MenuRow]) -> Vec<MenuItem> {
    rows.iter()
        .map(|r| {
            if r.is_separator() {
                MenuItem::separator()
            } else if !r.children.is_empty() {
                MenuItem::submenu(&r.label, menu_items(&r.children))
            } else if let Some(c) = r.checked {
                MenuItem::check(&r.label, &r.command, c).enabled(r.enabled)
            } else {
                MenuItem::action(&r.label, &r.command).enabled(r.enabled)
            }
        })
        .collect()
}

/// The label of an entry of a program's menu as the menu here wants it.
/// The label arrives as plain text with its key apart: an underscore or an
/// ampersand in it is part of a name, and the key gets the mark of the kit.
fn tray_label(label: &str, mnemonic: Option<char>) -> String {
    let mut out = String::with_capacity(label.len() + 2);
    let mut marked = mnemonic.is_none();
    for c in label.chars() {
        if c == '&' {
            out.push_str("&&");
            continue;
        }
        if !marked && mnemonic == Some(c.to_ascii_lowercase()) {
            out.push('&');
            marked = true;
        }
        out.push(c);
    }
    out
}

fn tray_items(key: &str, item: &orbit_system::tray::MenuItem) -> Vec<MenuItem> {
    item.children
        .iter()
        .filter(|c| c.visible)
        .map(|c| {
            let label = tray_label(&c.label, c.mnemonic);
            if c.separator {
                MenuItem::separator()
            } else if !c.children.is_empty() {
                MenuItem::submenu(&label, tray_items(key, c))
            } else {
                let cmd = format!("tray:{key}:{}", c.id);
                match c.toggle {
                    orbit_system::tray::Toggle::Check(v) | orbit_system::tray::Toggle::Radio(v) => {
                        MenuItem::check(&label, &cmd, v.unwrap_or(false)).enabled(c.enabled)
                    }
                    orbit_system::tray::Toggle::None => {
                        MenuItem::action(&label, &cmd).enabled(c.enabled)
                    }
                }
            }
        })
        .collect()
}

fn profile_label(p: &PowerProfile) -> String {
    match p {
        PowerProfile::PowerSaver => tr("Energiesparen").into(),
        PowerProfile::Balanced => tr("Ausgewogen").into(),
        PowerProfile::Performance => tr("Leistung").into(),
        PowerProfile::Other(s) => s.clone(),
    }
}

impl Panel {
    pub fn new(
        backend: Box<dyn Backend>,
        base: BaseDirs,
        settings: PanelSettings,
        user: UserInfo,
        entries: Vec<DesktopEntry>,
        start: StartModel,
        output: Option<String>,
    ) -> Self {
        let mut icons = IconResolver::new(&base);
        icons.preload(start.entries());
        let user_dirs = UserDirs::load(&base);
        let mut tasks = TaskModel::new(output);
        tasks.set_count(settings.desktops);
        Self {
            backend,
            settings,
            user_stamp: avatar_stamp(&user),
            user_source: None,
            user,
            tasks,
            start,
            entries,
            icons,
            user_dirs,
            base,
            power: PowerState::default(),
            saving: false,
            network: NetworkState::default(),
            audio: AudioState::default(),
            bluetooth: BluetoothState::default(),
            backlight: BacklightState::default(),
            tray: TrayState::default(),
            tray_drag: false,
            sharing: Vec::new(),
            switcher_view: None,
            updates: Pending::default(),
            layout: 0,
            cast: Cast::default(),
            outputs: Vec::new(),
            notes: Summary::default(),
            bar: None,
            start_ids: None,
            popup: None,
            menu: None,
            calendar: None,
            discovering: None,
            bt_job: None,
            bt_ask: None,
            bt_code: String::new(),
            wifi_job: None,
            wifi_password: None,
            password_text: String::new(),
            confirm: None,
            clock_deadline: None,
            warner: Warner::default(),
            drives_at: None,
            start_requested: None,
            last_open: None,
        }
    }

    pub fn backend_mut(&mut self) -> &mut dyn Backend {
        self.backend.as_mut()
    }

    pub fn start_model(&self) -> &StartModel {
        &self.start
    }

    pub fn tasks(&self) -> &TaskModel {
        &self.tasks
    }

    pub fn settings(&self) -> &PanelSettings {
        &self.settings
    }

    // --- surfaces ---------------------------------------------------------

    fn panel_spec(&self, screen: Size) -> SurfaceSpec {
        let zoom = self.settings.height as f32 / 36.0;
        let exclusive = (BAR_HEIGHT * zoom).round();
        SurfaceSpec {
            size: Size::new(screen.w, (PANEL_HEIGHT * zoom).round()),
            anchor: if self.settings.top {
                Anchor::TopEdge { exclusive }
            } else {
                Anchor::BottomEdge { exclusive }
            },
            keyboard: Keyboard::OnDemand,
            overlay: false,
        }
    }

    /// Height of the start menu face on this screen.
    fn menu_height(screen: Size) -> f32 {
        MENU_HEIGHT.min(screen.h - PANEL_HEIGHT - 24.0).max(320.0)
    }

    fn start_spec(&self, screen: Size) -> SurfaceSpec {
        let gap = PANEL_HEIGHT + 4.0 - MENU_MARGIN;
        SurfaceSpec {
            size: Size::new(
                MENU_WIDTH + 2.0 * MENU_MARGIN,
                Self::menu_height(screen) + 2.0 * MENU_MARGIN,
            ),
            anchor: if self.settings.top {
                Anchor::TopCenter { gap }
            } else {
                Anchor::BottomCenter { gap }
            },
            // On demand: the compositor hands the menu the keyboard when it
            // opens and takes it back on a click elsewhere, which closes it.
            keyboard: Keyboard::OnDemand,
            overlay: true,
        }
    }

    /// Show the panel and build its widgets.
    pub fn show(&mut self, s: &mut dyn Surfaces) {
        self.choose_terminal();
        let screen = s.screen();
        let Some(app) = s.show(SurfaceId::Panel, self.panel_spec(screen)) else {
            return;
        };
        app.set_content_zoom(self.settings.height as f32 / 36.0);
        let root = app.add(PanelRoot::new(self.settings.top));
        let switcher = app.add_child(root, DesktopSwitcher::new());
        let tasks = app.add_child(root, TaskList::new());
        let search = app.add_child(
            root,
            TextField::new("")
                .placeholder(tr("Suchen"))
                .width(SEARCH_WIDTH),
        );
        let orb = app.add_child(root, StartOrb::new());
        app.update_props(orb, |p| p.tooltip = Some(tr("Startmenü").into()));
        let right = app.add_child(root, Flex::row().spacing(2.0).cross(CrossAlign::Center));
        let tray_arrow_box = app.add_child(right, TrayBox::row());
        let tray_arrow = app.add_child(
            tray_arrow_box,
            BarButton::icon(IconRef::named("pan-up")).small(),
        );
        app.update_props(tray_arrow, |p| {
            p.tooltip = Some(tr("Weitere Symbole").into());
        });
        let tray = app.add_child(right, TrayBox::row());
        let mut status_ids = Vec::new();
        for kind in [
            PopupKind::Updates,
            PopupKind::Cast,
            PopupKind::Sharing,
            PopupKind::Network,
            PopupKind::Bluetooth,
            PopupKind::Volume,
            PopupKind::Battery,
            PopupKind::Layout,
            PopupKind::Bell,
        ] {
            let b = if kind == PopupKind::Layout {
                BarButton::text("")
            } else {
                BarButton::icon(IconRef::named("image-missing"))
            };
            let id = app.add_child(right, b);
            app.update_props(id, |p| p.hidden = true);
            status_ids.push((kind, id));
        }
        app.add_child(right, Spacer::new(4.0, 1.0));
        let clock = app.add_child(right, Clock::new());
        let strip = app.add_child(root, ShowDesktop::new());
        app.update_props(strip, |p| p.tooltip = Some(tr("Desktop zeigen").into()));
        app.set_root(root);
        self.bar = Some(BarIds {
            parts: PanelParts {
                switcher,
                tasks,
                search,
                orb,
                right,
                strip,
            },
            tray_arrow,
            tray_arrow_box,
            tray,
            tray_buttons: Vec::new(),
            status: status_ids,
            clock,
        });
        self.apply_bar_options(s);
        self.refresh_bar(s);
        self.refresh_clock(s, Instant::now());
    }

    fn bar_app<'a>(&self, s: &'a mut dyn Surfaces) -> Option<&'a mut App> {
        s.app(SurfaceId::Panel)
    }

    /// Push every model into the bar.
    pub fn refresh_bar(&mut self, s: &mut dyn Surfaces) {
        self.refresh_tasks(s);
        self.refresh_status(s);
        self.refresh_tray(s);
    }

    /// Shows or hides the optional parts of the bar as the settings say.
    fn apply_bar_options(&mut self, s: &mut dyn Surfaces) {
        let Some(bar) = &self.bar else {
            return;
        };
        let parts = bar.parts;
        let (search, desktops, titles) = (
            self.settings.show_search,
            self.settings.show_desktops,
            self.settings.task_titles,
        );
        let Some(app) = self.bar_app(s) else {
            return;
        };
        app.update_props(parts.search, |p| p.hidden = !search);
        app.update_props(parts.switcher, |p| p.hidden = !desktops);
        app.with_widget::<TaskList, _>(parts.tasks, |w, cx| w.set_titles(cx, titles));
    }

    fn refresh_tasks(&mut self, s: &mut dyn Surfaces) {
        let Some(bar) = &self.bar else {
            return;
        };
        let (switcher, tasks_id) = (bar.parts.switcher, bar.parts.tasks);
        let cells = self.tasks.desktops();
        let views: Vec<TaskView> = self
            .tasks
            .tasks()
            .into_iter()
            .map(|t| TaskView {
                icon: self.icons.for_window(&t.app_id, &self.entries),
                id: t.id,
                title: t.title,
                active: t.active,
                minimized: t.minimized,
                urgent: t.urgent,
            })
            .collect();
        let Some(app) = self.bar_app(s) else {
            return;
        };
        app.with_widget::<DesktopSwitcher, _>(switcher, |w, cx| w.set_cells(cx, cells));
        app.with_widget::<TaskList, _>(tasks_id, |w, cx| w.set_tasks(cx, views));
    }

    fn indicator(&self, kind: PopupKind) -> Option<Indicator> {
        match kind {
            PopupKind::Cast => {
                let shown = self.cast.target.as_ref().map(|d| d.name.as_str());
                (shown.is_some() || self.cast.opening || self.popup_kind() == Some(kind))
                    .then(|| status::cast(shown))
            }
            // The picture on a wireless display is shared, too, but has a
            // symbol of its own.
            PopupKind::Sharing => status::sharing(
                self.sharing
                    .len()
                    .saturating_sub(usize::from(self.cast.showing)),
            ),
            PopupKind::Updates => status::updates(&self.updates),
            PopupKind::Network => status::network(&self.network),
            PopupKind::Bluetooth => status::bluetooth(&self.bluetooth),
            PopupKind::Volume => status::volume(&self.audio),
            PopupKind::Battery => status::battery(&self.power),
            PopupKind::Layout => {
                status::keyboard_layout(&self.settings.keyboard_layouts, self.layout)
            }
            PopupKind::Bell => Some(status::bell(
                self.notes.history.len(),
                self.notes.do_not_disturb,
            )),
            PopupKind::Clock | PopupKind::Tray => None,
        }
    }

    fn refresh_status(&mut self, s: &mut dyn Surfaces) {
        let Some(bar) = &self.bar else {
            return;
        };
        let items: Vec<(PopupKind, WidgetId, Option<Indicator>)> = bar
            .status
            .iter()
            .map(|&(k, id)| (k, id, self.indicator(k)))
            .collect();
        let count = self.notes.history.len();
        let charge = self
            .power
            .battery
            .as_ref()
            .filter(|_| self.settings.battery_percent)
            .map(|b| status::percent(b.percentage.clamp(0.0, 100.0) / 100.0));
        let open = self.popup.as_ref().map(|p| p.kind);
        let Some(app) = self.bar_app(s) else {
            return;
        };
        for (kind, id, ind) in items {
            let hidden = ind.is_none() || (kind == PopupKind::Bell && !self.notes.serving);
            app.update_props(id, |p| {
                p.hidden = hidden;
                p.tooltip = ind.as_ref().map(|i| i.tooltip.clone());
            });
            if let Some(ind) = ind {
                app.with_widget::<BarButton, _>(id, |w, cx| {
                    if kind == PopupKind::Layout {
                        w.set_text(cx, &ind.icon);
                    } else {
                        w.set_icon(cx, IconRef::Named(ind.icon.clone()));
                    }
                    if kind == PopupKind::Bell {
                        w.set_badge(cx, count);
                    }
                    if kind == PopupKind::Battery {
                        w.set_label(cx, charge.clone());
                    }
                    w.set_open(cx, open == Some(kind));
                });
            }
        }
    }

    fn tray_icon(icons: &mut IconResolver, item: &TrayItem) -> IconRef {
        let icon = if item.status == orbit_system::tray::ItemStatus::NeedsAttention
            && !item.attention_icon.is_empty()
        {
            &item.attention_icon
        } else {
            &item.icon
        };
        if !icon.name.is_empty() {
            if icon.name.starts_with('/') {
                if let Some(i) = crate::icons::from_file(Path::new(&icon.name)) {
                    return i;
                }
            }
            if !item.icon_theme_path.is_empty() {
                for ext in ["png", "svg"] {
                    let p = Path::new(&item.icon_theme_path).join(format!("{}.{ext}", icon.name));
                    if let Some(i) = crate::icons::from_file(&p) {
                        return i;
                    }
                }
            }
            if let Some(i) = icons.find(&icon.name) {
                return i;
            }
        }
        if let Some(px) = icon.best_pixmap(48) {
            let mut rgba = px.to_rgba();
            for c in rgba.as_chunks_mut::<4>().0 {
                let a = u16::from(c[3]);
                for v in &mut c[..3] {
                    *v = ((u16::from(*v) * a + 127) / 255) as u8;
                }
            }
            let size = orbit_kit::tiny_skia::IntSize::from_wh(
                u32::try_from(px.width).unwrap_or(0),
                u32::try_from(px.height).unwrap_or(0),
            );
            if let Some(pm) = size.and_then(|s| orbit_kit::tiny_skia::Pixmap::from_vec(rgba, s)) {
                return IconRef::Raster(std::sync::Arc::new(pm));
            }
        }
        IconRef::named(FALLBACK_APP)
    }

    fn tray_tip(i: &TrayItem) -> String {
        i.tooltip
            .as_ref()
            .map(|t| t.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| i.title.clone())
    }

    /// The symbols in the bar and those behind the arrow. One that wants
    /// attention comes to the bar until it has it.
    fn tray_symbols(&self) -> (Vec<&TrayItem>, Vec<&TrayItem>) {
        use orbit_system::tray::ItemStatus;
        let place = |i: &TrayItem| {
            let name = symbol_name(i);
            self.settings.tray.iter().position(|t| *t == name)
        };
        let (mut shown, hidden): (Vec<&TrayItem>, Vec<&TrayItem>) = self
            .tray
            .items
            .iter()
            .filter(|i| i.status != ItemStatus::Passive)
            .partition(|i| i.status == ItemStatus::NeedsAttention || place(i).is_some());
        // Those only visiting stand in front.
        shown.sort_by_key(|i| place(i));
        (shown, hidden)
    }

    fn pictures(&mut self, items: Vec<TrayItem>) -> Vec<Symbol> {
        items
            .into_iter()
            .map(|i| Symbol {
                icon: Self::tray_icon(&mut self.icons, &i),
                tip: Self::tray_tip(&i),
                key: i.key,
            })
            .collect()
    }

    fn refresh_tray(&mut self, s: &mut dyn Surfaces) {
        let (shown, hidden) = self.tray_symbols();
        let arrow = !hidden.is_empty() || self.tray_drag;
        let shown = shown.into_iter().cloned().collect();
        let shown = self.pictures(shown);
        let (Some(bar), Some(app)) = (&self.bar, s.app(SurfaceId::Panel)) else {
            return;
        };
        let mut buttons = bar.tray_buttons.clone();
        fill_tray(app, bar.tray, &mut buttons, shown);
        app.update_props(bar.tray_arrow_box, |p| p.hidden = !arrow);
        app.with_widget::<TrayBox, _>(bar.tray, |w, cx| w.set_open(cx, self.tray_drag));
        if let Some(bar) = &mut self.bar {
            bar.tray_buttons = buttons;
        }
        if self.popup_kind() == Some(PopupKind::Tray) {
            if arrow {
                self.update_popup(s);
            } else {
                self.close_popup(s);
            }
        }
    }

    /// A symbol was dropped: to a place in the bar, or behind the arrow.
    fn move_symbol(&mut self, s: &mut dyn Surfaces, key: &str, place: Option<usize>) {
        self.tray_drag = false;
        let name = self.tray.items.iter().find(|i| i.key == key);
        if let Some(name) = name.map(symbol_name) {
            let (shown, _) = self.tray_symbols();
            // The symbol it goes in front of; programs that are not running
            // keep their places.
            let next = place
                .and_then(|p| shown.get(p..))
                .into_iter()
                .flatten()
                .map(|i| symbol_name(i))
                .find(|n| *n != name);
            let list = &mut self.settings.tray;
            list.retain(|t| *t != name);
            if place.is_some() {
                let at = next
                    .and_then(|n| list.iter().position(|t| *t == n))
                    .unwrap_or(list.len());
                list.insert(at, name);
            }
            let list = list.clone();
            let saved = orbit_settings::Store::from_base(&self.base)
                .update::<orbit_settings::DesktopSettings>(|d| d.panel.tray = list);
            if let Err(e) = saved {
                tracing::warn!(error = %e, "places of the symbols not saved");
            }
        }
        self.refresh_tray(s);
    }

    // --- clock ----------------------------------------------------------

    /// Update the clock text; returns when it has to change next.
    pub fn refresh_clock(&mut self, s: &mut dyn Surfaces, now: Instant) -> Option<Instant> {
        let lt = LocalTime::now()?;
        let time = lt.time_text(self.settings.clock_24h, self.settings.clock_seconds);
        let date = self.settings.clock_date.then(|| lt.date_text());
        let tip = lt.long_date();
        let id = self.bar.as_ref()?.clock;
        let app = s.app(SurfaceId::Panel)?;
        app.with_widget::<Clock, _>(id, |w, cx| w.set(cx, &time, date.as_deref()));
        app.update_props(id, |p| p.tooltip = Some(tip));
        let since = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        let next = now + clock::until_next_tick(since, self.settings.clock_seconds);
        self.clock_deadline = Some(next);
        Some(next)
    }

    /// The next time [`Panel::tick`] must run: the clock's minute or
    /// second.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.clock_deadline
    }

    pub fn tick(&mut self, s: &mut dyn Surfaces, now: Instant) {
        if self.clock_deadline.is_some_and(|d| now >= d) {
            self.refresh_clock(s, now);
        }
        if self.drives_at.is_none_or(|at| now >= at) {
            self.drives_at = Some(now + DRIVES_EVERY);
            let steps = self.warner.drives(&spaces(&self.base.home));
            self.warn(steps);
        }
    }

    fn warn(&mut self, steps: Vec<Step>) {
        for step in steps {
            self.backend.warn(step);
        }
    }

    /// Follow the account: `source` is asked whenever the start menu
    /// opens, so a new name or picture shows without a restart.
    pub fn set_user_source(&mut self, source: Box<dyn Fn() -> UserInfo>) {
        self.user_source = Some(source);
    }

    /// Programs for the command line run in the terminal of the settings.
    fn choose_terminal(&mut self) {
        let chosen = self
            .entries
            .iter()
            .find(|e| e.id.as_deref() == Some(self.settings.terminal.as_str()))
            .and_then(orbit_xdg::launch::terminal_of);
        self.backend.set_terminal(chosen);
    }

    /// Something of the panel is open, so it has to stay.
    pub fn busy(&self, s: &dyn Surfaces) -> bool {
        self.popup.is_some()
            || self.menu.is_some()
            || s.is_shown(SurfaceId::StartMenu)
            || s.is_shown(SurfaceId::Confirm)
    }

    pub fn set_settings(&mut self, s: &mut dyn Surfaces, settings: PanelSettings) {
        let clock_changed = settings.clock_24h != self.settings.clock_24h
            || settings.clock_seconds != self.settings.clock_seconds
            || settings.clock_date != self.settings.clock_date;
        let moved = settings.top != self.settings.top || settings.height != self.settings.height;
        self.settings = settings;
        self.follow_battery();
        self.tasks.set_count(self.settings.desktops);
        self.choose_terminal();
        if moved && s.is_shown(SurfaceId::Panel) {
            self.dismiss_all(s);
            s.hide(SurfaceId::Panel);
            self.show(s);
        }
        self.apply_bar_options(s);
        self.refresh_tasks(s);
        if clock_changed {
            self.refresh_clock(s, Instant::now());
        }
        self.refresh_status(s);
        self.refresh_tray(s);
    }

    // --- incoming events --------------------------------------------------

    pub fn set_compositor_state(&mut self, s: &mut dyn Surfaces, state: orbit_ipc::StateData) {
        let sharing = state.sharing.clone();
        let layout = state.keyboard_layout;
        self.outputs = state.outputs.iter().map(|o| o.name.clone()).collect();
        self.tasks.set_state(state);
        self.refresh_tasks(s);
        self.set_sharing(s, sharing);
        self.set_layout(s, layout);
    }

    fn set_layout(&mut self, s: &mut dyn Surfaces, layout: u32) {
        let layout = layout as usize;
        if layout == self.layout {
            return;
        }
        self.layout = layout;
        if self.popup_kind() == Some(PopupKind::Layout) {
            self.update_popup(s);
        }
        self.refresh_status(s);
    }

    fn set_sharing(&mut self, s: &mut dyn Surfaces, sharing: Vec<Shared>) {
        if sharing == self.sharing {
            return;
        }
        self.sharing = sharing;
        if self.popup_kind() == Some(PopupKind::Sharing) {
            if self.sharing.is_empty() {
                self.close_popup(s);
            } else {
                self.update_popup(s);
            }
        }
        self.refresh_status(s);
    }

    pub fn compositor_event(&mut self, s: &mut dyn Surfaces, event: &orbit_ipc::Event) {
        if let orbit_ipc::Event::Custom { name } = event {
            match name.as_str() {
                "start-menu-toggle" => self.toggle_start(s, Instant::now()),
                "cast-menu" => self.toggle_cast(s),
                // An upgrade ran: what waits is something else now.
                "updates-changed" => self.backend.look_for_updates(),
                _ => {}
            }
            return;
        }
        if let orbit_ipc::Event::Sharing { sharing } = event {
            self.set_sharing(s, sharing.clone());
            return;
        }
        if let orbit_ipc::Event::Switcher { windows, chosen } = event {
            self.show_switcher(s, windows, *chosen);
            return;
        }
        if let orbit_ipc::Event::KeyboardLayout { active } = event {
            self.set_layout(s, *active);
            return;
        }
        match event {
            orbit_ipc::Event::OutputAdded { output } if !self.outputs.contains(output) => {
                self.outputs.push(output.clone());
            }
            orbit_ipc::Event::OutputRemoved { output } => self.outputs.retain(|o| o != output),
            _ => {}
        }
        if let orbit_ipc::Event::Focus { window: Some(_) } = event {
            self.dismiss_all(s);
        }
        if self.tasks.apply(event) {
            self.refresh_tasks(s);
        }
    }

    /// The window switcher of the compositor: shows the windows it goes
    /// through, or goes away when the list is empty.
    fn show_switcher(&mut self, s: &mut dyn Surfaces, windows: &[u64], chosen: Option<u64>) {
        if windows.is_empty() {
            if s.is_shown(SurfaceId::Switcher) {
                s.hide(SurfaceId::Switcher);
            }
            self.switcher_view = None;
            return;
        }
        // Menus of the bar would lie under it and keep the keyboard.
        self.dismiss_all(s);
        let entries: Vec<SwitchEntry> = windows
            .iter()
            .map(|id| match self.tasks.window(*id) {
                Some(w) => SwitchEntry {
                    icon: self.icons.for_window(&w.app_id, &self.entries),
                    title: w.title.clone(),
                    minimized: w.minimized,
                },
                None => SwitchEntry {
                    icon: IconRef::named(FALLBACK_APP),
                    title: String::new(),
                    minimized: false,
                },
            })
            .collect();
        let at = chosen.and_then(|c| windows.iter().position(|w| *w == c));
        let spec = SurfaceSpec {
            size: switcher::size_for(entries.len(), s.screen().w - 48.0),
            anchor: Anchor::Center,
            keyboard: Keyboard::None,
            overlay: true,
        };
        let Some(app) = s.show(SurfaceId::Switcher, spec) else {
            return;
        };
        let view = match self.switcher_view {
            Some(v) if app.contains(v) => v,
            _ => {
                let v = app.add(SwitcherView::new());
                app.set_root(v);
                self.switcher_view = Some(v);
                v
            }
        };
        app.with_widget::<SwitcherView, _>(view, |w, cx| w.set(cx, entries, at));
    }

    fn follow_battery(&mut self) {
        let p = &self.power;
        let threshold = self.settings.saver_below;
        let saving = threshold > 0
            && p.on_battery
            && p.session_active
            && p.logind.is_available()
            && p.upower.is_available()
            && p.profiles.is_available()
            && p.available_profiles.contains(&PowerProfile::PowerSaver)
            && p.battery
                .as_ref()
                .is_some_and(|b| (0.0..f64::from(threshold)).contains(&b.percentage));
        // Never reassert a hold cancelled by a manual profile selection.
        if self.saving != saving {
            self.saving = saving;
            self.backend.system(SystemCommand::HoldSaver(saving));
        }
    }

    pub fn system_event(&mut self, s: &mut dyn Surfaces, event: orbit_system::Event) {
        use orbit_system::Event as E;
        let kind = match event {
            E::Power(PowerEvent::Changed(p)) => {
                self.power = p;
                self.follow_battery();
                let steps = self.warner.power(&self.power);
                self.warn(steps);
                Some(PopupKind::Battery)
            }
            E::Backlight(b) => {
                self.backlight = b;
                Some(PopupKind::Battery)
            }
            E::Network(NetworkEvent::Changed(n)) => {
                self.network = n;
                Some(PopupKind::Network)
            }
            E::Bluetooth(BluetoothEvent::Changed(b)) => {
                self.set_bluetooth(b);
                Some(PopupKind::Bluetooth)
            }
            E::Bluetooth(BluetoothEvent::AgentRequest(r)) => {
                self.bluetooth_asks(s, r);
                None
            }
            E::Bluetooth(BluetoothEvent::AgentCancelled(id)) => {
                if self.bt_ask.as_ref().is_some_and(|r| r.id == id) {
                    self.bt_ask = None;
                }
                Some(PopupKind::Bluetooth)
            }
            E::Audio(a) => {
                self.audio = a;
                self.route_sound();
                Some(PopupKind::Volume)
            }
            E::Tray(t) => {
                self.tray = t;
                self.refresh_tray(s);
                None
            }
            E::ActionFinished { id, result } => {
                if let Err(e) = &result {
                    tracing::warn!(error = %e, "system action failed");
                }
                if self.wifi_job.as_ref().is_some_and(|j| j.id == Some(id)) {
                    self.wifi_done(&result);
                    self.update_popup(s);
                }
                let job = self.bt_job.as_mut().filter(|j| j.id == Some(id));
                job.is_some().then(|| {
                    self.bluetooth_done(result.is_ok());
                    PopupKind::Bluetooth
                })
            }
            _ => None,
        };
        if let Some(kind) = kind {
            self.refresh_status(s);
            if self.popup.as_ref().is_some_and(|p| p.kind == kind) {
                self.update_popup(s);
            }
            self.sync_discovery();
        }
    }

    /// Set every snapshot at once (start-up, previews).
    #[allow(clippy::too_many_arguments)]
    pub fn set_system(
        &mut self,
        s: &mut dyn Surfaces,
        power: PowerState,
        network: NetworkState,
        audio: AudioState,
        bluetooth: BluetoothState,
        backlight: BacklightState,
        tray: TrayState,
    ) {
        self.power = power;
        self.follow_battery();
        let steps = self.warner.power(&self.power);
        self.warn(steps);
        self.network = network;
        self.audio = audio;
        self.set_bluetooth(bluetooth);
        self.backlight = backlight;
        self.tray = tray;
        self.refresh_status(s);
        self.refresh_tray(s);
    }

    pub fn set_notifications(&mut self, s: &mut dyn Surfaces, summary: Summary) {
        if self.notes == summary {
            return;
        }
        self.notes = summary;
        self.refresh_status(s);
        if self
            .popup
            .as_ref()
            .is_some_and(|p| p.kind == PopupKind::Bell)
        {
            self.update_popup(s);
        }
    }

    /// Programs changed on disk.
    pub fn set_entries(
        &mut self,
        s: &mut dyn Surfaces,
        visible: Vec<DesktopEntry>,
        all: Vec<DesktopEntry>,
    ) {
        self.icons.preload(&visible);
        self.start.set_entries(visible);
        self.entries = all;
        self.refresh_tasks(s);
        if s.is_shown(SurfaceId::StartMenu) {
            self.refresh_start(s);
        }
    }

    /// Show everything in the language that is set now, with the programs
    /// under their names in it.
    pub fn language_changed(
        &mut self,
        s: &mut dyn Surfaces,
        visible: Vec<DesktopEntry>,
        all: Vec<DesktopEntry>,
        env: orbit_xdg::Env,
    ) {
        self.dismiss_all(s);
        self.backend.set_env(env);
        if let Some(app) = s.app(SurfaceId::Panel) {
            if let Some(old) = app.root() {
                app.remove(old);
            }
        }
        self.show(s);
        self.set_entries(s, visible, all);
    }

    // --- actions ----------------------------------------------------------

    /// Handle the actions of all surfaces after input (hosts that collect
    /// actions themselves call [`Panel::action`] instead).
    pub fn process(&mut self, s: &mut dyn Surfaces) {
        for id in [SurfaceId::Panel, SurfaceId::StartMenu, SurfaceId::Confirm] {
            let actions = match s.app(id) {
                Some(app) => app.take_actions(),
                None => continue,
            };
            for a in actions {
                self.dispatch(s, id, a);
            }
        }
        self.check_popup(s);
    }

    /// One action of one surface.
    pub fn action(&mut self, s: &mut dyn Surfaces, id: SurfaceId, a: Action) {
        self.dispatch(s, id, a);
        self.check_popup(s);
    }

    fn dispatch(&mut self, s: &mut dyn Surfaces, id: SurfaceId, a: Action) {
        match id {
            SurfaceId::Panel => self.panel_action(s, a),
            SurfaceId::StartMenu => self.start_action(s, a),
            SurfaceId::Confirm => self.confirm_action(s, a),
            _ => {}
        }
    }

    /// Close start menu, popups and menus: another window got the focus.
    /// Popup grabs do not reach every compositor, so the panel follows the
    /// compositor's focus events instead.
    pub fn dismiss_all(&mut self, s: &mut dyn Surfaces) {
        if s.is_shown(SurfaceId::StartMenu) {
            self.close_start(s);
        }
        self.close_popup(s);
        if let Some((m, _)) = self.menu.take() {
            if let Some(app) = s.app(SurfaceId::Panel) {
                app.remove(m);
            }
        }
    }

    /// Notice popups and menus the kit closed (click outside, Escape).
    fn check_popup(&mut self, s: &mut dyn Surfaces) {
        let Some(app) = s.app(SurfaceId::Panel) else {
            return;
        };
        let mut changed = false;
        if let Some(p) = &self.popup {
            if !app.contains(p.root) {
                self.popup = None;
                changed = true;
            }
        }
        if let Some((m, _)) = &self.menu {
            if !app.contains(*m) {
                self.menu = None;
            }
        }
        if changed {
            self.popup_closed(s);
        }
    }

    fn panel_action(&mut self, s: &mut dyn Surfaces, a: Action) {
        let Some(bar) = &self.bar else {
            return;
        };
        let parts = bar.parts;
        let status = bar.status.clone();
        let clock = bar.clock;
        let mut tray = bar.tray_buttons.clone();
        if let Some((_, hidden)) = self.popup.as_ref().and_then(|p| p.filled.tray.as_ref()) {
            tray.extend(hidden.iter().cloned());
        }
        let arrow = bar.tray_arrow;
        // Dropped here, a symbol goes behind the arrow.
        let field = self.popup.as_ref();
        let hiding = [
            Some(bar.tray_arrow_box),
            field.map(|p| p.root),
            field.and_then(|p| p.filled.tray.as_ref()).map(|t| t.0),
        ];
        if let Some(popup) = &self.popup {
            if let Some(cmd) = popup.filled.cmds.get(&a.source).cloned() {
                self.popup_command(s, cmd, a.kind);
                return;
            }
        }
        if let ActionKind::Menu(cmd) = &a.kind {
            if self.menu.as_ref().is_some_and(|(m, _)| *m == a.source) {
                self.menu = None;
                self.menu_command(s, cmd);
                return;
            }
        }
        if let ActionKind::Menu(cmd) = &a.kind {
            if let Some((place, key)) = tray::dropped(cmd) {
                let place = (!hiding.contains(&Some(a.source))).then_some(place);
                self.move_symbol(s, key, place);
                return;
            }
            if cmd == tray::DRAG || cmd == tray::DRAG_END {
                self.tray_drag = cmd == tray::DRAG;
                self.refresh_tray(s);
                return;
            }
        }
        if a.source == arrow {
            if let ActionKind::Clicked = a.kind {
                self.toggle_popup(s, PopupKind::Tray);
            }
        } else if a.source == parts.switcher {
            match a.kind {
                ActionKind::Activated(i) => {
                    let d = u8::try_from(i + 1).unwrap_or(1);
                    if let Some(act) = self.tasks.switch_to(d) {
                        self.backend.compositor(&act);
                    }
                }
                ActionKind::ValueChanged(v) => {
                    if let Some(act) = self.tasks.scroll(v < 0.0) {
                        self.backend.compositor(&act);
                    }
                }
                _ => {}
            }
        } else if a.source == parts.tasks {
            self.task_action(s, a.kind);
        } else if a.source == parts.orb {
            if let ActionKind::Clicked = a.kind {
                self.toggle_start(s, Instant::now());
            }
        } else if a.source == parts.search {
            match a.kind {
                ActionKind::TextChanged(t) if !t.is_empty() => {
                    if s.is_shown(SurfaceId::StartMenu) {
                        self.set_query(s, &t);
                    } else {
                        self.open_start(s, &t, Instant::now());
                    }
                }
                ActionKind::Submitted(_) => {
                    let out = self.start.activate_selection();
                    self.start_outcome(s, out);
                }
                _ => {}
            }
        } else if a.source == parts.strip {
            if let ActionKind::Clicked = a.kind {
                for act in self.tasks.toggle_show_desktop() {
                    self.backend.compositor(&act);
                }
            }
        } else if a.source == clock {
            if let ActionKind::Clicked = a.kind {
                self.toggle_popup(s, PopupKind::Clock);
            }
        } else if let Some(&(kind, _)) = status.iter().find(|(_, id)| *id == a.source) {
            match a.kind {
                ActionKind::Clicked => self.toggle_popup(s, kind),
                ActionKind::ValueChanged(v) if kind == PopupKind::Volume => {
                    if let Some(out) = self.audio.output() {
                        let vol = (out.volume + v * WHEEL_STEP).clamp(0.0, 1.0);
                        self.backend.system(SystemCommand::OutputVolume(vol));
                    }
                }
                ActionKind::Menu(_) if kind == PopupKind::Volume => {
                    let muted = self.audio.output().is_some_and(|o| o.muted);
                    self.backend.system(SystemCommand::OutputMute(!muted));
                }
                _ => {}
            }
        } else if let Some((_, key)) = tray.iter().find(|(id, _)| *id == a.source) {
            self.tray_action(s, key, a.source, a.kind);
        }
    }

    fn task_action(&mut self, s: &mut dyn Surfaces, kind: ActionKind) {
        let Some(id) = self.bar.as_ref().map(|b| b.parts.tasks) else {
            return;
        };
        let shown: Vec<u64> = s
            .app(SurfaceId::Panel)
            .and_then(|app| app.widget::<TaskList>(id))
            .map(|t| t.tasks().iter().map(|t| t.id).collect())
            .unwrap_or_default();
        match kind {
            ActionKind::Activated(i) => {
                if let Some(act) = shown.get(i).and_then(|&w| self.tasks.click(w)) {
                    self.backend.compositor(&act);
                }
            }
            ActionKind::Menu(cmd) => {
                if let Some(w) = cmd.strip_prefix("close:").and_then(|w| w.parse().ok()) {
                    if let Some(act) = self.tasks.middle_click(w) {
                        self.backend.compositor(&act);
                    }
                }
            }
            ActionKind::ContextMenu { pos, row: Some(i) } => {
                if let Some(&w) = shown.get(i) {
                    let rows = self.tasks.window_menu(w);
                    self.open_menu(s, menu_items(&rows), pos, MenuOwner::Window);
                }
            }
            _ => {}
        }
    }

    fn tray_action(&mut self, s: &mut dyn Surfaces, key: &str, source: WidgetId, kind: ActionKind) {
        let Some(item) = self.tray.items.iter().find(|i| i.key == key).cloned() else {
            return;
        };
        let pos = s
            .app(SurfaceId::Panel)
            .and_then(|a| a.rect(source))
            .unwrap_or(Rect::ZERO);
        match kind {
            ActionKind::Clicked if !item.item_is_menu => {
                if self.popup_kind() == Some(PopupKind::Tray) {
                    self.close_popup(s);
                }
                self.backend.system(SystemCommand::TrayActivate {
                    key: key.to_owned(),
                    x: pos.x as i32,
                    y: pos.y as i32,
                });
            }
            ActionKind::Clicked | ActionKind::ContextMenu { .. } => {
                if let Some(menu) = &item.menu {
                    let items = tray_items(key, menu);
                    if !items.is_empty() {
                        self.open_menu(
                            s,
                            items,
                            Point::new(pos.x, pos.y),
                            MenuOwner::Tray(key.to_owned()),
                        );
                    }
                }
            }
            ActionKind::ValueChanged(v) => {
                self.backend.system(SystemCommand::TrayScroll {
                    key: key.to_owned(),
                    delta: (v * -120.0) as i32,
                });
            }
            _ => {}
        }
    }

    fn open_menu(
        &mut self,
        s: &mut dyn Surfaces,
        items: Vec<MenuItem>,
        pos: Point,
        owner: MenuOwner,
    ) {
        self.close_popup(s);
        let Some(app) = s.app(SurfaceId::Panel) else {
            return;
        };
        let y = if self.settings.top {
            pos.y.max(BAR_HEIGHT)
        } else {
            pos.y.min(app.size().h - BAR_HEIGHT)
        };
        let id = app.open_popup(Menu::new(items), Placement::At(Point::new(pos.x, y)));
        self.menu = Some((id, owner));
    }

    fn menu_command(&mut self, s: &mut dyn Surfaces, cmd: &str) {
        if let Some(rest) = cmd.strip_prefix("tray:") {
            if let Some((key, id)) = rest.rsplit_once(':') {
                if let Ok(id) = id.parse() {
                    self.backend.system(SystemCommand::TrayMenu {
                        key: key.to_owned(),
                        id,
                    });
                }
            }
        } else if cmd.starts_with("window ") {
            self.backend.compositor(cmd);
        }
        let _ = s;
    }

    // --- status popups ------------------------------------------------------

    fn set_clock_open(&mut self, s: &mut dyn Surfaces, open: bool) {
        let Some(id) = self.bar.as_ref().map(|b| b.clock) else {
            return;
        };
        if let Some(app) = s.app(SurfaceId::Panel) {
            app.with_widget::<Clock, _>(id, |w, cx| w.set_open(cx, open));
        }
    }

    fn set_arrow_open(&mut self, s: &mut dyn Surfaces, open: bool) {
        let Some(id) = self.bar.as_ref().map(|b| b.tray_arrow) else {
            return;
        };
        if let Some(app) = s.app(SurfaceId::Panel) {
            app.with_widget::<BarButton, _>(id, |w, cx| w.set_open(cx, open));
        }
    }

    fn popup_widget(&self, want: impl Fn(&Cmd) -> bool) -> Option<WidgetId> {
        let cmds = &self.popup.as_ref()?.filled.cmds;
        cmds.iter().find(|(_, c)| want(c)).map(|(id, _)| *id)
    }

    /// The first slider of the open popup.
    pub fn level_slider(&self) -> Option<WidgetId> {
        Some(self.popup.as_ref()?.filled.levels.first()?.slider)
    }

    /// The row of an access point in the open network popup.
    pub fn wifi_row(&self, access_point: &str) -> Option<WidgetId> {
        self.popup_widget(|c| matches!(c, Cmd::Wifi { ap, .. } if ap == access_point))
    }

    /// The row of a device in the open Bluetooth popup.
    pub fn bluetooth_row_of(&self, device: &str) -> Option<WidgetId> {
        self.popup_widget(|c| match c {
            Cmd::BtDevice { path, .. } | Cmd::BtPair(path) => path == device,
            _ => false,
        })
    }

    /// The button that answers the pairing agent.
    pub fn bluetooth_answer_button(&self, yes: bool) -> Option<WidgetId> {
        self.popup_widget(|c| *c == Cmd::BtAnswer(yes))
    }

    pub fn popup_kind(&self) -> Option<PopupKind> {
        self.popup.as_ref().map(|p| p.kind)
    }

    pub fn toggle_popup(&mut self, s: &mut dyn Surfaces, kind: PopupKind) {
        if self.popup.as_ref().is_some_and(|p| p.kind == kind) {
            self.close_popup(s);
        } else {
            self.open_popup(s, kind);
        }
    }

    pub fn close_popup(&mut self, s: &mut dyn Surfaces) {
        if let Some(p) = self.popup.take() {
            if let Some(app) = s.app(SurfaceId::Panel) {
                app.remove(p.root);
            }
        }
        self.popup_closed(s);
    }

    /// The popup is gone: forget its questions and release its button.
    fn popup_closed(&mut self, s: &mut dyn Surfaces) {
        self.wifi_password = None;
        if self.wifi_job.as_ref().is_some_and(|j| j.problem.is_some()) {
            self.wifi_job = None;
        }
        self.bluetooth_answer(false);
        if self.bt_job.as_ref().is_some_and(|j| j.failed) {
            self.bt_job = None;
        }
        self.sync_discovery();
        self.sync_search();
        self.cast.problem = None;
        self.refresh_status(s);
        self.set_clock_open(s, false);
        self.set_arrow_open(s, false);
    }

    fn popup_title(kind: PopupKind) -> (&'static str, f32) {
        match kind {
            PopupKind::Cast => (tr("Auf ein Display übertragen"), 340.0),
            PopupKind::Sharing => (tr("Bildschirm wird geteilt"), 300.0),
            PopupKind::Updates => (tr("Aktualisierung"), 300.0),
            PopupKind::Network => (tr("Netzwerk"), 320.0),
            PopupKind::Volume => (tr("Lautstärke"), 320.0),
            PopupKind::Battery => (tr("Energie"), 300.0),
            PopupKind::Bluetooth => (tr("Bluetooth"), 300.0),
            PopupKind::Layout => (tr("Tastaturbelegung"), 260.0),
            PopupKind::Bell => (tr("Benachrichtigungen"), 360.0),
            PopupKind::Clock => ("", 292.0),
            PopupKind::Tray => (tr("Weitere Symbole"), 174.0),
        }
    }

    pub fn open_popup(&mut self, s: &mut dyn Surfaces, kind: PopupKind) {
        if s.is_shown(SurfaceId::StartMenu) {
            self.close_start(s);
        }
        self.close_popup(s);
        let anchor = self.bar.as_ref().and_then(|b| {
            if kind == PopupKind::Clock {
                Some(b.clock)
            } else if kind == PopupKind::Tray {
                Some(b.tray_arrow)
            } else {
                b.status.iter().find(|(k, _)| *k == kind).map(|(_, id)| *id)
            }
        });
        let Some(anchor) = anchor else {
            return;
        };
        if kind == PopupKind::Clock {
            let today = LocalTime::now().map(|t| (t.year, t.month, t.day));
            let shift = self.settings.week_shift;
            self.calendar =
                today.map(|(y, m, d)| MonthGrid::starting(y, m, Some((y, m, d)), shift));
        }
        let Some(app) = s.app(SurfaceId::Panel) else {
            return;
        };
        if let Some((m, _)) = self.menu.take() {
            app.remove(m);
        }
        let (title, width) = Self::popup_title(kind);
        let frame = PopupFrame::new(title, width);
        let outer = frame.outer_width();
        let screen = app.size();
        let ar = app.rect(anchor).unwrap_or(Rect::ZERO);
        // Leave room for fractional rounding so the positioner cannot flip the entire menu left.
        let x = (ar.x + ar.w / 2.0 - outer / 2.0)
            .round()
            .clamp(0.0, (screen.w - outer - 2.0).floor().max(0.0));
        let y = if self.settings.top {
            BAR_HEIGHT - POPUP_MARGIN + 2.0
        } else {
            screen.h - BAR_HEIGHT + POPUP_MARGIN - 2.0
        };
        let root = app.open_popup(frame, Placement::At(Point::new(x, y)));
        let content = app.add_child(root, Flex::column().spacing(8.0));
        self.popup = Some(OpenPopup {
            kind,
            root,
            content,
            filled: Filled::default(),
            shape: None,
        });
        self.fill_popup(s);
        self.sync_discovery();
        self.sync_search();
        if kind == PopupKind::Network {
            self.scan_wifi();
        }
        if kind == PopupKind::Clock {
            self.set_clock_open(s, true);
        }
        self.set_arrow_open(s, kind == PopupKind::Tray);
        self.refresh_status(s);
    }

    /// Everything the content of a popup shows except the levels of its
    /// sliders; while it stays the same only those are updated. `None` for
    /// popups that are built again on every change.
    fn popup_shape(&self, kind: PopupKind) -> Option<String> {
        match kind {
            PopupKind::Volume => {
                let a = &self.audio;
                let out = a.output().map(|d| &d.description);
                let inp = a.input().map(|d| &d.description);
                let sinks: Vec<_> = a
                    .sinks
                    .iter()
                    .map(|d| (&d.name, &d.description, d.is_default))
                    .collect();
                Some(format!("{out:?} {inp:?} {sinks:?}"))
            }
            PopupKind::Battery => {
                let p = &self.power;
                let b = p.battery.as_ref().map(|b| {
                    (
                        b.percentage.round(),
                        b.state,
                        b.time_to_empty.map(status::duration_text),
                        b.time_to_full.map(status::duration_text),
                    )
                });
                let light = self.backlight.primary().map(|d| &d.name);
                Some(format!(
                    "{b:?} {} {:?} {:?} {:?} {:?} {light:?} {:?}",
                    p.on_battery,
                    p.upower,
                    p.profiles,
                    p.active_profile,
                    p.available_profiles,
                    self.backlight.available,
                ))
            }
            PopupKind::Bluetooth => {
                let b = &self.bluetooth;
                let devices: Vec<_> = b
                    .devices
                    .iter()
                    .filter(|d| d.paired)
                    .chain(nearby(b))
                    .map(|d| (&d.path, &d.name, &d.icon, d.paired, d.connected, d.battery))
                    .collect();
                let on = b.adapters.first().map(|a| (&a.path, a.powered));
                Some(format!(
                    "{on:?} {devices:?} {:?} {:?}",
                    self.bt_job, self.bt_ask
                ))
            }
            PopupKind::Network => {
                let n = &self.network;
                let nets: Vec<_> = n
                    .wifi_networks()
                    .into_iter()
                    .map(|w| {
                        let ap = w.access_point;
                        let level = ap.strength / 10;
                        (ap.path, ap.ssid, ap.security, ap.connected, ap.known, level)
                    })
                    .collect();
                let devices: Vec<_> = n
                    .devices
                    .iter()
                    .map(|d| (&d.path, d.managed, &d.active_connection, &d.ip4))
                    .collect();
                Some(format!(
                    "{:?} {:?} {:?} {:?} {} {} {nets:?} {devices:?} {:?} {:?}",
                    n.available,
                    n.state,
                    n.connectivity,
                    n.primary_connection,
                    n.wireless_enabled,
                    n.airplane_mode(),
                    self.wifi_password,
                    self.wifi_job,
                ))
            }
            PopupKind::Cast => Some(format!("{:?} {:?}", self.cast, self.cast_choices())),
            PopupKind::Tray => {
                let items: Vec<_> = self
                    .tray_symbols()
                    .1
                    .into_iter()
                    .map(|i| {
                        let picture = i.icon.pixmaps.first().map(|p| p.argb.as_ptr());
                        (&i.key, &i.icon.name, picture, Self::tray_tip(i), i.status)
                    })
                    .collect();
                Some(format!("{items:?}"))
            }
            PopupKind::Updates => Some(format!("{:?}", self.updates)),
            PopupKind::Sharing | PopupKind::Layout | PopupKind::Bell | PopupKind::Clock => None,
        }
    }

    /// Bring the sliders of the open popup up to date. Returns whether the
    /// pointer holds one of them.
    fn refresh_levels(&self, s: &mut dyn Surfaces) -> bool {
        let (Some(p), Some(app)) = (&self.popup, s.app(SurfaceId::Panel)) else {
            return false;
        };
        let mut held = false;
        for l in &p.filled.levels {
            if app
                .widget::<Slider>(l.slider)
                .is_some_and(Slider::is_dragging)
            {
                held = true;
                continue;
            }
            let (value, mute) = match &l.cmd {
                Cmd::OutVolume => match self.audio.output() {
                    Some(d) => (
                        d.volume.min(1.0),
                        Some((d.muted, status::volume_icon(d.volume, d.muted))),
                    ),
                    None => continue,
                },
                Cmd::InVolume => match self.audio.input() {
                    Some(d) => (
                        d.volume.min(1.0),
                        Some((d.muted, status::microphone_icon(d.muted))),
                    ),
                    None => continue,
                },
                _ => match self.backlight.primary() {
                    Some(d) => (d.fraction(), None),
                    None => continue,
                },
            };
            app.with_widget::<Slider, _>(l.slider, |w, cx| {
                w.set_value(cx, (value * 100.0).round());
            });
            app.with_widget::<Label, _>(l.percent, |w, cx| {
                w.set_text(cx, &status::percent(value));
            });
            if let (Some(id), Some((muted, icon))) = (l.mute, mute) {
                app.with_widget::<Button, _>(id, |w, cx| {
                    w.set_checked(cx, muted);
                    w.set_icon(cx, icon);
                });
            }
        }
        held
    }

    /// The thumb of a slider moved: its number follows at once, not when
    /// the service reports the change.
    fn show_level(&self, s: &mut dyn Surfaces, cmd: &Cmd, percent: f64) {
        let level = self
            .popup
            .as_ref()
            .and_then(|p| p.filled.levels.iter().find(|l| l.cmd == *cmd));
        if let (Some(l), Some(app)) = (level, s.app(SurfaceId::Panel)) {
            app.with_widget::<Label, _>(l.percent, |w, cx| {
                w.set_text(cx, &status::percent(percent / 100.0));
            });
        }
    }

    /// Ask for fresh results where nothing scans on its own; NetworkManager,
    /// iwd and ConnMan do.
    fn scan_wifi(&mut self) {
        let devices: Vec<String> = self
            .network
            .devices
            .iter()
            .filter(|d| matches!(d.manager, Manager::Supplicant { .. }))
            .map(|d| d.path.clone())
            .collect();
        for device in devices {
            self.backend.system(SystemCommand::ScanWifi { device });
        }
    }

    fn connect_wifi(&mut self, device: String, ap: String, password: Option<String>) {
        let id = self.backend.system(SystemCommand::ConnectWifi {
            device,
            access_point: ap.clone(),
            password,
        });
        self.wifi_job = Some(WifiJob {
            ap,
            id,
            problem: None,
        });
    }

    fn wifi_done(&mut self, result: &orbit_system::Result<()>) {
        use orbit_system::Error;
        match (result, &mut self.wifi_job) {
            (Err(e), Some(job)) => {
                job.problem = Some(match e {
                    Error::WrongPassword => tr("Das Passwort stimmt nicht"),
                    Error::LoginRefused => tr("Anmeldung abgelehnt"),
                    Error::Certificate(_) => tr("Zertifikat passt nicht"),
                    _ => tr("Verbinden fehlgeschlagen"),
                });
            }
            _ => self.wifi_job = None,
        }
    }

    // --- bluetooth ----------------------------------------------------------

    fn set_bluetooth(&mut self, b: BluetoothState) {
        if b.available.is_available() && !self.bluetooth.available.is_available() {
            self.backend.system(SystemCommand::BluetoothAgent);
        }
        self.bluetooth = b;
        // A code to type on the device has done its work once it is paired.
        let paired = self.bt_ask.as_ref().is_some_and(|r| {
            let d = self.bluetooth.devices.iter().find(|d| d.path == r.device);
            shows_code(&r.kind) && d.is_none_or(|d| d.paired)
        });
        if paired {
            self.bt_ask = None;
        }
    }

    /// Search for devices exactly while the Bluetooth popup is open.
    fn sync_discovery(&mut self) {
        let adapter = self.bluetooth.adapters.first().filter(|a| a.powered);
        let on = adapter.map(|a| a.path.clone());
        let open = self
            .popup
            .as_ref()
            .is_some_and(|p| p.kind == PopupKind::Bluetooth);
        let want = on.clone().filter(|_| open);
        if want == self.discovering {
            return;
        }
        // An adapter that was switched off has stopped by itself.
        if let Some(adapter) = self.discovering.take().filter(|a| on.as_ref() == Some(a)) {
            self.backend
                .system(SystemCommand::BluetoothDiscovery { adapter, on: false });
        }
        if let Some(adapter) = want {
            self.backend.system(SystemCommand::BluetoothDiscovery {
                adapter: adapter.clone(),
                on: true,
            });
            self.discovering = Some(adapter);
        }
    }

    fn bluetooth_done(&mut self, ok: bool) {
        let Some(job) = &mut self.bt_job else {
            return;
        };
        if self.bt_ask.as_ref().is_some_and(|r| r.device == job.device) {
            self.bt_ask = None;
        }
        if ok {
            self.bt_job = None;
        } else {
            job.failed = true;
        }
    }

    /// The pairing agent has a question or a code to show.
    fn bluetooth_asks(&mut self, s: &mut dyn Surfaces, mut r: AgentRequest) {
        if self.popup_kind() != Some(PopupKind::Bluetooth) {
            self.open_popup(s, PopupKind::Bluetooth);
        }
        if r.device_name.is_empty() {
            let known = self.bluetooth.devices.iter().find(|d| d.path == r.device);
            r.device_name = known.map(|d| d.name.clone()).unwrap_or_default();
        }
        let id = r.id;
        let shows = shows_code(&r.kind);
        self.bluetooth_answer(false);
        self.bt_code.clear();
        self.bt_ask = Some(r);
        if self.popup_kind() != Some(PopupKind::Bluetooth) {
            // Nowhere to ask.
            self.bluetooth_answer(false);
            return;
        }
        if shows {
            self.backend.system(SystemCommand::BluetoothReply {
                id,
                reply: AgentReply::Accept,
            });
        }
        self.update_popup(s);
    }

    /// Answer the open question of the agent, if there is one.
    fn bluetooth_answer(&mut self, yes: bool) {
        let Some(r) = self.bt_ask.take() else {
            return;
        };
        let code = std::mem::take(&mut self.bt_code);
        let reply = match &r.kind {
            k if shows_code(k) => return,
            _ if !yes => AgentReply::Reject,
            AgentRequestKind::PinCode => AgentReply::Pin(code),
            AgentRequestKind::Passkey => match code.trim().parse() {
                Ok(n) => AgentReply::Passkey(n),
                Err(_) => AgentReply::Reject,
            },
            _ => AgentReply::Accept,
        };
        self.backend
            .system(SystemCommand::BluetoothReply { id: r.id, reply });
    }

    /// Bring the open popup up to date with the models.
    fn update_popup(&mut self, s: &mut dyn Surfaces) {
        let held = self.refresh_levels(s);
        let Some(kind) = self.popup_kind() else {
            return;
        };
        let shape = self.popup_shape(kind);
        let Some(p) = &mut self.popup else {
            return;
        };
        // Building the content again would take a slider out of the hand;
        // the shape stays the old one, so the next change catches up.
        if held || (shape.is_some() && p.shape == shape) {
            return;
        }
        let content = p.content;
        p.filled = Filled::default();
        let Some(app) = s.app(SurfaceId::Panel) else {
            return;
        };
        let kids: Vec<WidgetId> = app.children(content).to_vec();
        for k in kids {
            app.remove(k);
        }
        self.fill_popup(s);
    }

    fn fill_popup(&mut self, s: &mut dyn Surfaces) {
        let Some(kind) = self.popup.as_ref().map(|p| p.kind) else {
            return;
        };
        let Some(content) = self.popup.as_ref().map(|p| p.content) else {
            return;
        };
        let mut filled = Filled::default();
        let hidden = if kind == PopupKind::Tray {
            let items = self.tray_symbols().1.into_iter().cloned().collect();
            self.pictures(items)
        } else {
            Vec::new()
        };
        let Some(app) = s.app(SurfaceId::Panel) else {
            return;
        };
        match kind {
            PopupKind::Cast => self.fill_cast(app, content, &mut filled.cmds),
            PopupKind::Sharing => self.fill_sharing(app, content, &mut filled.cmds),
            PopupKind::Updates => self.fill_updates(app, content, &mut filled.cmds),
            PopupKind::Network => self.fill_network(app, content, &mut filled.cmds),
            PopupKind::Volume => self.fill_volume(app, content, &mut filled),
            PopupKind::Battery => self.fill_battery(app, content, &mut filled),
            PopupKind::Bluetooth => self.fill_bluetooth(app, content, &mut filled.cmds),
            PopupKind::Layout => self.fill_layout(app, content, &mut filled.cmds),
            PopupKind::Bell => self.fill_bell(app, content, &mut filled.cmds),
            PopupKind::Clock => self.fill_clock(app, content, &mut filled.cmds),
            PopupKind::Tray => {
                let id = app.add_child(content, TrayBox::grid(TRAY_COLUMNS));
                let mut buttons = Vec::new();
                fill_tray(app, id, &mut buttons, hidden);
                filled.tray = Some((id, buttons));
            }
        }
        let shape = self.popup_shape(kind);
        if let Some(p) = &mut self.popup {
            p.filled = filled;
            p.shape = shape;
        }
    }

    fn dim(app: &mut App, parent: WidgetId, text: &str) -> WidgetId {
        app.add_child(parent, Label::paragraph(text).style(LabelStyle::Dim))
    }

    fn section(app: &mut App, parent: WidgetId, title: &str) {
        app.add_child(parent, ListRow::new(RowStyle::Header, title).flush());
    }

    fn fill_network(&self, app: &mut App, content: WidgetId, cmds: &mut HashMap<WidgetId, Cmd>) {
        let n = &self.network;
        if !n.available.is_available() {
            Self::dim(app, content, tr("Der Netzwerkdienst ist nicht verfügbar."));
            return;
        }
        let wifi_dev = n
            .devices
            .iter()
            .find(|d| d.kind == orbit_system::network::DeviceKind::Wifi);
        let row = app.add_child(content, Flex::row().spacing(16.0).cross(CrossAlign::Center));
        if wifi_dev.is_some_and(|d| d.managed) {
            let sw = app.add_child(row, Switch::new(tr("WLAN")).on(n.wireless_enabled));
            cmds.insert(sw, Cmd::WifiSwitch);
        }
        let air = app.add_child(row, Switch::new(tr("Flugmodus")).on(n.airplane_mode()));
        cmds.insert(air, Cmd::Airplane);
        // The list below marks the connected network itself.
        let listed = n.wireless_enabled
            && wifi_dev.is_some_and(|d| d.managed)
            && n.wifi_networks().iter().any(|w| w.access_point.connected);
        if let Some(ind) = status::network(n).filter(|i| !listed || i.icon.contains("wired")) {
            app.add_child(
                content,
                ListRow::new(RowStyle::Entry, &ind.tooltip)
                    .icon(IconRef::Named(ind.icon))
                    .current(true),
            );
        }
        match wifi_dev {
            Some(d) if !d.managed => {
                Self::dim(
                    app,
                    content,
                    tr("Ein Programm, das der Desktop nicht kennt, verwaltet dieses WLAN. Netze lassen sich hier deshalb nicht wählen."),
                );
            }
            Some(d) if n.wireless_enabled => {
                let head =
                    app.add_child(content, Flex::row().spacing(8.0).cross(CrossAlign::Center));
                app.add_child(
                    head,
                    Label::new(tr("Verfügbare Netze")).style(LabelStyle::Bold),
                );
                let gap = app.add_child(head, Spacer::flexible());
                app.update_props(gap, |p| p.flex = 1.0);
                let scan = app.add_child(head, Button::tool("view-refresh").kind(ButtonKind::Tool));
                app.update_props(scan, |p| p.tooltip = Some(tr("Neu suchen").into()));
                cmds.insert(scan, Cmd::Scan(d.path.clone()));
                let nets = n.wifi_networks();
                if nets.is_empty() {
                    Self::dim(app, content, tr("Keine Netze gefunden."));
                }
                let list = app.add_child(content, Flex::column().spacing(2.0));
                for net in nets.iter().take(7) {
                    let ap = &net.access_point;
                    let secure = ap.security.needs_password();
                    let job = self.wifi_job.as_ref().filter(|j| j.ap == ap.path);
                    let sub = if let Some(j) = job {
                        j.problem.unwrap_or(tr("Wird verbunden …"))
                    } else if ap.connected {
                        tr("Verbunden")
                    } else if ap.known {
                        tr("Gespeichert")
                    } else if secure {
                        tr("Gesichert")
                    } else {
                        tr("Offen")
                    };
                    let name = if ap.ssid.is_empty() {
                        tr("(verborgen)")
                    } else {
                        ap.ssid.as_str()
                    };
                    let mut r = ListRow::new(RowStyle::Entry, name)
                        .icon(IconRef::Named(status::wifi_row_icon(ap.strength, false)))
                        .subtitle(sub)
                        .trailing(&status::percent(f64::from(ap.strength) / 100.0))
                        .current(ap.connected);
                    if secure {
                        r = r.trailing_icon(IconRef::named("network-wireless-encrypted"));
                    }
                    let id = app.add_child(list, r);
                    cmds.insert(
                        id,
                        Cmd::Wifi {
                            device: net.device.clone(),
                            ap: ap.path.clone(),
                            secure,
                            known: ap.known,
                            connected: ap.connected,
                            enterprise: ap.security == Security::Enterprise,
                        },
                    );
                    if self
                        .wifi_password
                        .as_ref()
                        .is_some_and(|(_, a)| *a == ap.path)
                    {
                        let pw =
                            app.add_child(list, Flex::row().spacing(6.0).cross(CrossAlign::Center));
                        let field = app.add_child(
                            pw,
                            TextField::new(&self.password_text)
                                .password(true)
                                .placeholder(tr("Passwort"))
                                .width(180.0),
                        );
                        app.update_props(field, |p| p.flex = 1.0);
                        cmds.insert(field, Cmd::Password);
                        let go = app
                            .add_child(pw, Button::new(tr("Verbinden")).kind(ButtonKind::Default));
                        cmds.insert(go, Cmd::PasswordGo);
                        app.set_focus(Some(field));
                    }
                }
            }
            Some(_) => {
                Self::dim(app, content, tr("WLAN ist ausgeschaltet."));
            }
            None => {}
        }
    }

    fn slider_row(
        app: &mut App,
        parent: WidgetId,
        icon: &str,
        tip: &str,
        value: f64,
        muted: Option<bool>,
        cmd: Cmd,
    ) -> Level {
        let row = app.add_child(parent, Flex::row().spacing(8.0).cross(CrossAlign::Center));
        let mute = match muted {
            Some(m) => {
                let b = app.add_child(
                    row,
                    Button::tool(icon).kind(ButtonKind::ToolToggle).checked(m),
                );
                app.update_props(b, |p| p.tooltip = Some(tip.to_owned()));
                Some(b)
            }
            None => {
                app.add_child(row, Image::icon(icon, 24.0));
                None
            }
        };
        let slider = app.add_child(
            row,
            Slider::new(0.0, 100.0, (value * 100.0).round()).step(1.0),
        );
        app.update_props(slider, |p| p.flex = 1.0);
        let pct = app.add_child(row, Label::new(&status::percent(value)));
        app.update_props(pct, |p| p.min = Size::new(44.0, 0.0));
        Level {
            cmd,
            slider,
            percent: pct,
            mute,
        }
    }

    fn fill_volume(&self, app: &mut App, content: WidgetId, filled: &mut Filled) {
        let a = &self.audio;
        let Some(out) = a.output() else {
            Self::dim(app, content, tr("Kein Soundserver verfügbar."));
            return;
        };
        Self::section(app, content, tr("Ausgabe"));
        let level = Self::slider_row(
            app,
            content,
            status::volume_icon(out.volume, out.muted),
            tr("Stumm"),
            out.volume.min(1.0),
            Some(out.muted),
            Cmd::OutVolume,
        );
        filled.add_level(level, Some(Cmd::OutMute));
        if a.sinks.len() > 1 {
            let names: Vec<String> = a.sinks.iter().map(|d| d.name.clone()).collect();
            let labels: Vec<String> = a.sinks.iter().map(|d| d.description.clone()).collect();
            let sel = a.sinks.iter().position(|d| d.is_default).unwrap_or(0);
            let combo = app.add_child(content, ComboBox::new(&labels).selected(sel).width(296.0));
            filled.cmds.insert(combo, Cmd::OutDevice(names));
        } else {
            Self::dim(app, content, &out.description);
        }
        if let Some(inp) = a.input() {
            Self::section(app, content, tr("Eingabe"));
            let level = Self::slider_row(
                app,
                content,
                status::microphone_icon(inp.muted),
                tr("Mikrofon stumm"),
                inp.volume.min(1.0),
                Some(inp.muted),
                Cmd::InVolume,
            );
            filled.add_level(level, Some(Cmd::InMute));
            Self::dim(app, content, &inp.description);
        }
    }

    fn fill_battery(&self, app: &mut App, content: WidgetId, filled: &mut Filled) {
        let p = &self.power;
        if let Some(b) = p.battery.as_ref().filter(|_| p.upower.is_available()) {
            let row = app.add_child(content, Flex::row().spacing(12.0).cross(CrossAlign::Center));
            let charging =
                !p.on_battery || matches!(b.state, orbit_system::power::BatteryState::Charging);
            app.add_child(
                row,
                Image::icon(&status::battery_icon(b.percentage, charging), 48.0),
            );
            let col = app.add_child(row, Flex::column().spacing(2.0));
            app.add_child(
                col,
                Label::new(&status::percent(b.percentage / 100.0)).style(LabelStyle::Heading),
            );
            app.add_child(col, Label::new(status::battery_state_text(b.state)));
            if !p.on_battery {
                app.add_child(col, Label::new(tr("Netzbetrieb")));
            }
            let rest = match (b.time_to_empty, b.time_to_full) {
                (Some(d), _) if !p.on_battery_is_charging(b) => {
                    Some(tr!("Noch {dauer}", dauer = status::duration_text(d)))
                }
                (_, Some(d)) => Some(tr!("Voll in {dauer}", dauer = status::duration_text(d))),
                _ => None,
            };
            if let Some(rest) = rest {
                app.add_child(col, Label::new(&rest).style(LabelStyle::Dim));
            }
        }
        if !p.devices.is_empty() {
            Self::section(app, content, tr("Geräte"));
            for d in &p.devices {
                let row =
                    app.add_child(content, Flex::row().spacing(8.0).cross(CrossAlign::Center));
                let charging = matches!(d.state, orbit_system::power::BatteryState::Charging);
                let icon = status::battery_icon(d.percentage, charging);
                app.add_child(row, Image::icon(&icon, 22.0));
                app.add_child(row, Label::new(device_name(d)));
                let charge = status::percent(d.percentage / 100.0);
                app.add_child(row, Label::new(&charge).style(LabelStyle::Dim));
            }
        }
        if p.profiles.is_available() && !p.available_profiles.is_empty() {
            Self::section(app, content, tr("Energieprofil"));
            let names: Vec<String> = p
                .available_profiles
                .iter()
                .map(|x| x.name().to_owned())
                .collect();
            let labels: Vec<String> = p.available_profiles.iter().map(profile_label).collect();
            let sel = p
                .active_profile
                .as_ref()
                .and_then(|a| p.available_profiles.iter().position(|x| x == a))
                .unwrap_or(0);
            let combo = app.add_child(content, ComboBox::new(&labels).selected(sel).width(276.0));
            filled.cmds.insert(combo, Cmd::Profile(names));
        }
        if let Some(dev) = self
            .backlight
            .primary()
            .filter(|_| self.backlight.available.is_available())
        {
            Self::section(app, content, tr("Helligkeit"));
            let level = Self::slider_row(
                app,
                content,
                "display-brightness",
                "",
                dev.fraction(),
                None,
                Cmd::Brightness,
            );
            filled.add_level(level, None);
        }
    }

    fn fill_bluetooth(&self, app: &mut App, content: WidgetId, cmds: &mut HashMap<WidgetId, Cmd>) {
        let b = &self.bluetooth;
        let Some(adapter) = b.adapters.first() else {
            Self::dim(app, content, tr("Kein Bluetooth-Adapter gefunden."));
            return;
        };
        let sw = app.add_child(content, Switch::new(tr("Bluetooth")).on(adapter.powered));
        cmds.insert(sw, Cmd::BtSwitch(adapter.path.clone()));
        if !adapter.powered {
            return;
        }
        if let Some(r) = &self.bt_ask {
            self.fill_pairing(app, content, cmds, r);
        }
        let paired: Vec<_> = b.devices.iter().filter(|d| d.paired).collect();
        if !paired.is_empty() {
            Self::section(app, content, tr("Gekoppelt"));
            let list = app.add_child(content, Flex::column().spacing(2.0));
            for d in paired {
                let state = match (d.connected, d.battery) {
                    (true, Some(b)) => tr!("Verbunden, Akku {n} %", n = b),
                    (true, None) => tr("Verbunden").into(),
                    (false, _) => tr("Nicht verbunden").into(),
                };
                let cmd = Cmd::BtDevice {
                    path: d.path.clone(),
                    connected: d.connected,
                };
                cmds.insert(self.bluetooth_row(app, list, d, &state), cmd);
            }
        }
        Self::section(app, content, tr("In der Nähe"));
        let found = nearby(b);
        if found.is_empty() {
            Self::dim(app, content, tr("Geräte werden gesucht …"));
            return;
        }
        let height = (found.len() as f32 * 42.0 - 2.0).min(NEARBY_HEIGHT);
        let scroll = app.add_child(content, ScrollColumn::new());
        app.update_props(scroll, |p| p.max = Size::new(f32::INFINITY, height));
        let list = app.add_child(scroll, Flex::column().spacing(2.0));
        for d in found {
            let id = self.bluetooth_row(app, list, d, tr("Zum Koppeln anklicken"));
            cmds.insert(id, Cmd::BtPair(d.path.clone()));
        }
    }

    /// A device with its state or what is being done with it.
    fn bluetooth_row(&self, app: &mut App, list: WidgetId, d: &BtDevice, state: &str) -> WidgetId {
        let job = self.bt_job.as_ref().filter(|j| j.device == d.path);
        let sub = match job.map(|j| (j.pairing, j.failed)) {
            Some((true, false)) => tr("Wird gekoppelt …"),
            Some((true, true)) => tr("Koppeln fehlgeschlagen"),
            Some((false, false)) => tr("Wird verbunden …"),
            Some((false, true)) => tr("Verbinden fehlgeschlagen"),
            None => state,
        };
        let icon = if d.icon.is_empty() {
            "bluetooth"
        } else {
            d.icon.as_str()
        };
        app.add_child(
            list,
            ListRow::new(RowStyle::Entry, &d.name)
                .icon(IconRef::named(icon))
                .subtitle(sub)
                .current(d.connected),
        )
    }

    /// The question of the pairing agent, above the devices.
    fn fill_pairing(
        &self,
        app: &mut App,
        content: WidgetId,
        cmds: &mut HashMap<WidgetId, Cmd>,
        r: &AgentRequest,
    ) {
        let name = if r.device_name.is_empty() {
            tr("Das Gerät")
        } else {
            r.device_name.as_str()
        };
        let (text, code, yes) = match &r.kind {
            AgentRequestKind::Confirm(n) => (
                tr!("{name}: Steht dort derselbe Code?", name = name),
                Some(format!("{n:06}")),
                Some(tr("Koppeln")),
            ),
            AgentRequestKind::DisplayPinCode(pin) => (
                tr!("{name}: Diesen Code dort eingeben.", name = name),
                Some(pin.clone()),
                None,
            ),
            AgentRequestKind::DisplayPasskey { passkey, .. } => (
                tr!("{name}: Diesen Code dort eingeben.", name = name),
                Some(format!("{passkey:06}")),
                None,
            ),
            AgentRequestKind::PinCode | AgentRequestKind::Passkey => (
                tr!("{name} verlangt einen Code.", name = name),
                None,
                Some(tr("Koppeln")),
            ),
            AgentRequestKind::Authorize | AgentRequestKind::AuthorizeService(_) => (
                tr!("{name} möchte sich verbinden.", name = name),
                None,
                Some(tr("Erlauben")),
            ),
        };
        Self::section(app, content, tr("Koppeln"));
        app.add_child(content, Label::paragraph(&text));
        if let Some(code) = code {
            app.add_child(content, Label::new(&code).style(LabelStyle::Heading));
        }
        if matches!(
            r.kind,
            AgentRequestKind::PinCode | AgentRequestKind::Passkey
        ) {
            let field = app.add_child(
                content,
                TextField::new(&self.bt_code)
                    .placeholder(tr("Code"))
                    .width(180.0),
            );
            cmds.insert(field, Cmd::BtCode);
            app.set_focus(Some(field));
        }
        let Some(yes) = yes else {
            return;
        };
        let row = app.add_child(
            content,
            Flex::row()
                .spacing(8.0)
                .main(orbit_kit::layout::MainAlign::End),
        );
        let no = app.add_child(row, Button::new(tr("Ablehnen")));
        cmds.insert(no, Cmd::BtAnswer(false));
        let ok = app.add_child(row, Button::new(yes).kind(ButtonKind::Default));
        cmds.insert(ok, Cmd::BtAnswer(true));
    }

    // --- wireless displays --------------------------------------------------

    /// Mod+K: the list of displays, or close it again.
    fn toggle_cast(&mut self, s: &mut dyn Surfaces) {
        if self.popup_kind() == Some(PopupKind::Cast) {
            self.close_popup(s);
            return;
        }
        // The popup points to the symbol, so that has to have its place.
        self.cast.opening = true;
        self.refresh_status(s);
        if let Some(app) = s.app(SurfaceId::Panel) {
            app.render();
        }
        self.open_popup(s, PopupKind::Cast);
        self.cast.opening = false;
    }

    /// Looks for displays only while the list is open.
    fn sync_search(&mut self) {
        let wanted = self.popup_kind() == Some(PopupKind::Cast);
        if wanted != self.cast.searching {
            self.cast.searching = wanted;
            if wanted {
                self.cast.displays.clear();
            }
            self.backend.cast(CastCommand::Search(wanted));
        }
    }

    /// Label and name of everything that can be shown.
    fn cast_choices(&self) -> Vec<(String, String)> {
        let several = self.outputs.len() > 1;
        let screens = self.outputs.iter().map(|name| {
            let label = if several {
                tr!("Ganzer Bildschirm {name}", name = name)
            } else {
                tr("Ganzer Bildschirm").to_owned()
            };
            (label, format!("screen:{name}"))
        });
        let windows = self.tasks.all().iter().map(|w| {
            (
                tr!("Fenster: {titel}", titel = w.title),
                format!("window:{}", w.id),
            )
        });
        let extend = (tr("Als zweiter Bildschirm").to_owned(), "extend".to_owned());
        screens.chain([extend]).chain(windows).collect()
    }

    fn cast_to(&mut self, s: &mut dyn Surfaces, display: Display) {
        let choices = self.cast_choices();
        let what = choices
            .iter()
            .find(|(_, what)| *what == self.cast.what)
            .or(choices.first())
            .map(|(_, what)| what.clone());
        let Some(what) = what else {
            return;
        };
        self.cast.target = Some(display.clone());
        self.cast.showing = false;
        self.cast.routed = false;
        self.cast.problem = None;
        self.backend.cast(CastCommand::Show {
            display,
            what,
            sound: !self.cast.silent,
        });
        self.update_popup(s);
        self.refresh_status(s);
    }

    /// Sound goes to the display as soon as it is there as an output. When
    /// it leaves, the sound server goes back to the one before by itself.
    fn route_sound(&mut self) {
        let there = self
            .audio
            .sinks
            .iter()
            .any(|o| o.name == crate::cast::OUTPUT);
        if self.cast.target.is_some() && there && !self.cast.routed {
            self.cast.routed = true;
            self.backend
                .system(SystemCommand::DefaultOutput(crate::cast::OUTPUT.into()));
        }
    }

    pub fn cast_event(&mut self, s: &mut dyn Surfaces, event: CastEvent) {
        match event {
            CastEvent::Found(d) => {
                self.cast.displays.retain(|x| x.id != d.id);
                self.cast.displays.push(d);
                self.cast
                    .displays
                    .sort_by_key(|d| (d.name.to_lowercase(), d.id.clone()));
            }
            CastEvent::Showing => self.cast.showing = true,
            CastEvent::Ended(reason) => {
                let name = self.cast.target.take().map(|d| d.name).unwrap_or_default();
                self.cast.showing = false;
                self.cast.problem = match reason {
                    Reason::Stopped => None,
                    Reason::Display => Some(tr!("Auf {name} beendet.", name = name)),
                    Reason::Unreachable => Some(tr!("{name} antwortet nicht.", name = name)),
                    Reason::Unsupported => Some(tr!(
                        "{name} kann kein Bild vom Computer zeigen.",
                        name = name
                    )),
                    Reason::Refused => Some(tr!("{name} hat abgelehnt.", name = name)),
                    Reason::Lost => {
                        Some(tr!("Die Verbindung zu {name} ist abgerissen.", name = name))
                    }
                    Reason::Broken => Some(
                        tr("Das Übertragen ging nicht. Vielleicht fehlt ein Programmteil.")
                            .to_owned(),
                    ),
                };
            }
        }
        if self.popup_kind() == Some(PopupKind::Cast) {
            self.update_popup(s);
        }
        self.refresh_status(s);
    }

    fn fill_cast(&self, app: &mut App, content: WidgetId, cmds: &mut HashMap<WidgetId, Cmd>) {
        let cast = &self.cast;
        if let Some(d) = &cast.target {
            let state = if cast.showing {
                tr("Verbunden")
            } else {
                tr("Wird verbunden …")
            };
            app.add_child(
                content,
                ListRow::new(RowStyle::Entry, &d.name)
                    .icon(IconRef::named("video-display-wireless"))
                    .subtitle(state)
                    .current(cast.showing),
            );
            let row = app.add_child(content, Flex::row().main(orbit_kit::layout::MainAlign::End));
            let stop = app.add_child(row, Button::new(tr("Trennen")).kind(ButtonKind::Default));
            cmds.insert(stop, Cmd::CastStop);
            return;
        }
        let choices = self.cast_choices();
        let labels: Vec<&str> = choices.iter().map(|(l, _)| l.as_str()).collect();
        let at = choices
            .iter()
            .position(|(_, w)| *w == cast.what)
            .unwrap_or(0);
        let combo = app.add_child(content, ComboBox::new(&labels).selected(at).width(316.0));
        cmds.insert(
            combo,
            Cmd::CastWhat(choices.into_iter().map(|(_, w)| w).collect()),
        );
        let sound = app.add_child(content, Switch::new(tr("Mit Ton")).on(!cast.silent));
        cmds.insert(sound, Cmd::CastSound);
        Self::section(app, content, tr("Displays"));
        if let Some(text) = &cast.problem {
            Self::dim(app, content, text);
        }
        if cast.displays.is_empty() {
            Self::dim(app, content, tr("Displays werden gesucht …"));
        }
        let list = app.add_child(content, Flex::column().spacing(2.0));
        for d in &cast.displays {
            let row = app.add_child(
                list,
                ListRow::new(RowStyle::Entry, &d.name)
                    .icon(IconRef::named("video-display"))
                    .subtitle(&d.model),
            );
            cmds.insert(row, Cmd::CastTo(d.clone()));
        }
    }

    fn fill_sharing(&self, app: &mut App, content: WidgetId, cmds: &mut HashMap<WidgetId, Cmd>) {
        Self::dim(
            app,
            content,
            tr("Ein Programm sieht live, was hier zu sehen ist:"),
        );
        let list = app.add_child(content, Flex::column().spacing(2.0));
        for what in &self.sharing {
            let (name, sub, icon) = match what {
                Shared::Output(name) => (
                    tr("Ganzer Bildschirm").to_owned(),
                    name.clone(),
                    IconRef::named("video-display"),
                ),
                Shared::Window(id) => match self.tasks.window(*id) {
                    Some(w) => (
                        w.title.clone(),
                        tr("Fenster").to_owned(),
                        IconRef::named("window-new"),
                    ),
                    None => continue,
                },
            };
            app.add_child(
                list,
                ListRow::new(RowStyle::Entry, &name)
                    .icon(icon)
                    .subtitle(&sub),
            );
        }
        let row = app.add_child(content, Flex::row().main(orbit_kit::layout::MainAlign::End));
        let stop = app.add_child(
            row,
            Button::new(tr("Freigabe beenden")).kind(ButtonKind::Default),
        );
        cmds.insert(stop, Cmd::StopSharing);
    }

    fn fill_updates(&self, app: &mut App, content: WidgetId, cmds: &mut HashMap<WidgetId, Cmd>) {
        let n = self.updates.count();
        Self::dim(
            app,
            content,
            &orbit_i18n::trn!("{n} Update steht bereit:", "{n} Updates stehen bereit:", n),
        );
        let list = app.add_child(content, Flex::column().spacing(2.0));
        for (project, version, packages) in &self.updates.projects {
            let sub = orbit_i18n::trn!("{n} Paket", "{n} Pakete", *packages);
            app.add_child(
                list,
                ListRow::new(RowStyle::Entry, &format!("{project} {version}"))
                    .icon(IconRef::named("software-update-available"))
                    .subtitle(&sub),
            );
        }
        if self.updates.debian > 0 {
            let sub = orbit_i18n::trn!("{n} Paket", "{n} Pakete", self.updates.debian);
            app.add_child(
                list,
                ListRow::new(RowStyle::Entry, "Debian")
                    .icon(IconRef::named("software-update-available"))
                    .subtitle(&sub),
            );
        }
        let row = app.add_child(content, Flex::row().main(orbit_kit::layout::MainAlign::End));
        let open = app.add_child(
            row,
            Button::new(tr("Anzeigen und aktualisieren")).kind(ButtonKind::Default),
        );
        cmds.insert(open, Cmd::OpenUpdates);
    }

    /// What PinkPkg said an upgrade would bring.
    pub fn set_updates(&mut self, s: &mut dyn Surfaces, pending: Pending) {
        if pending == self.updates {
            return;
        }
        self.updates = pending;
        if self.popup_kind() == Some(PopupKind::Updates) {
            if self.updates.count() == 0 {
                self.close_popup(s);
            } else {
                self.update_popup(s);
            }
        }
        self.refresh_status(s);
    }

    fn fill_layout(&self, app: &mut App, content: WidgetId, cmds: &mut HashMap<WidgetId, Cmd>) {
        for (i, l) in self.settings.keyboard_layouts.iter().enumerate() {
            let row = app.add_child(
                content,
                ListRow::new(RowStyle::Entry, &l.to_uppercase())
                    .icon(IconRef::named("input-keyboard"))
                    .current(i == self.layout),
            );
            cmds.insert(row, Cmd::Layout(i));
        }
        Self::dim(
            app,
            content,
            tr("Super und Leertaste wechseln ebenfalls die Belegung."),
        );
    }

    fn fill_bell(&self, app: &mut App, content: WidgetId, cmds: &mut HashMap<WidgetId, Cmd>) {
        let sw = app.add_child(
            content,
            Switch::new(tr("Nicht stören")).on(self.notes.do_not_disturb),
        );
        cmds.insert(sw, Cmd::Dnd);
        if self.notes.history.is_empty() {
            Self::dim(app, content, tr("Keine Benachrichtigungen."));
            return;
        }
        let now = unix_now();
        let list = app.add_child(content, Flex::column().spacing(2.0));
        for n in self.notes.history.iter().take(6) {
            let body = crate::model::markup::plain(&crate::model::markup::parse(&n.body));
            let body = body.lines().next().unwrap_or("").to_owned();
            let title = if n.summary.is_empty() {
                n.app.clone()
            } else {
                n.summary.clone()
            };
            let icon = if n.icon.is_empty() {
                "dialog-information".to_owned()
            } else {
                n.icon.clone()
            };
            let id = app.add_child(
                list,
                ListRow::new(RowStyle::Entry, &title)
                    .icon(IconRef::Named(icon))
                    .subtitle(&body)
                    .trailing(&clock::relative_time(n.received, now))
                    .current(n.critical),
            );
            cmds.insert(id, Cmd::Note(n.id));
        }
        if self.notes.history.len() > 6 {
            Self::dim(
                app,
                content,
                &tr!("und {n} weitere", n = self.notes.history.len() - 6),
            );
        }
        let row = app.add_child(content, Flex::row().main(orbit_kit::layout::MainAlign::End));
        let clear = app.add_child(row, Button::new(tr("Alle löschen")).icon("edit-clear-all"));
        cmds.insert(clear, Cmd::Clear);
    }

    fn fill_clock(&self, app: &mut App, content: WidgetId, cmds: &mut HashMap<WidgetId, Cmd>) {
        if let Some(t) = LocalTime::now() {
            let head = app.add_child(content, Flex::column().spacing(0.0));
            app.add_child(
                head,
                Label::new(&t.time_text(self.settings.clock_24h, false)).style(LabelStyle::Heading),
            );
            app.add_child(head, Label::new(&t.long_date()).style(LabelStyle::Dim));
        }
        if let Some(grid) = &self.calendar {
            let cal = app.add_child(content, CalendarView::new(grid.clone()));
            cmds.insert(cal, Cmd::Calendar);
        }
    }

    fn popup_command(&mut self, s: &mut dyn Surfaces, cmd: Cmd, kind: ActionKind) {
        match (cmd, kind) {
            (Cmd::WifiSwitch, ActionKind::Toggled(on)) => {
                self.backend.system(SystemCommand::Wireless(on));
            }
            (Cmd::Airplane, ActionKind::Toggled(on)) => {
                self.backend.system(SystemCommand::Airplane(on));
            }
            (Cmd::CastWhat(list), ActionKind::Selected(Some(i))) => {
                self.cast.what = list.get(i).cloned().unwrap_or_default();
            }
            (Cmd::CastSound, ActionKind::Toggled(on)) => self.cast.silent = !on,
            (Cmd::CastTo(display), ActionKind::Clicked) => self.cast_to(s, display),
            (Cmd::CastStop, ActionKind::Clicked) => {
                self.backend.cast(CastCommand::Stop);
                self.cast_event(s, CastEvent::Ended(Reason::Stopped));
            }
            (Cmd::OpenUpdates, ActionKind::Clicked) => {
                self.backend
                    .spawn(&["orbit-settings".to_owned(), "updates".to_owned()]);
                self.close_popup(s);
            }
            (Cmd::StopSharing, ActionKind::Clicked) => {
                self.backend
                    .compositor(&orbit_ipc::Action::StopSharing.to_string());
            }
            (Cmd::Layout(i), ActionKind::Clicked) => {
                if let Ok(n) = u8::try_from(i + 1) {
                    let step = orbit_ipc::LayoutStep::To(n);
                    self.backend
                        .compositor(&orbit_ipc::Action::Layout(step).to_string());
                }
            }
            (Cmd::Scan(device), ActionKind::Clicked) => {
                self.backend.system(SystemCommand::ScanWifi { device });
            }
            (
                Cmd::Wifi {
                    device,
                    ap,
                    secure,
                    known,
                    connected,
                    enterprise,
                },
                ActionKind::Clicked,
            ) => {
                let failed = self
                    .wifi_job
                    .as_ref()
                    .is_some_and(|j| j.ap == ap && j.problem.is_some());
                if connected || self.wifi_job.as_ref().is_some_and(|j| j.problem.is_none()) {
                    return;
                }
                if enterprise && (!known || failed) {
                    self.close_popup(s);
                    let program = "orbit-settings".to_owned();
                    self.backend.spawn(&[program, "network".to_owned()]);
                } else if secure && (!known || failed) {
                    self.wifi_job = None;
                    self.wifi_password = Some((device, ap));
                    self.password_text.clear();
                    self.update_popup(s);
                } else {
                    self.connect_wifi(device, ap, None);
                    self.update_popup(s);
                }
            }
            (Cmd::Password, ActionKind::TextChanged(t)) => self.password_text = t,
            (Cmd::Password, ActionKind::Submitted(_)) | (Cmd::PasswordGo, ActionKind::Clicked) => {
                if let Some((device, ap)) = self.wifi_password.take() {
                    let password = std::mem::take(&mut self.password_text);
                    self.connect_wifi(device, ap, Some(password));
                    self.update_popup(s);
                }
            }
            (Cmd::OutVolume, ActionKind::ValueChanged(v)) => {
                self.show_level(s, &Cmd::OutVolume, v);
                self.backend.notify(NotifyCommand::QuietOsd);
                self.backend.system(SystemCommand::OutputVolume(v / 100.0));
            }
            (Cmd::OutMute, ActionKind::Toggled(m)) => {
                self.backend.system(SystemCommand::OutputMute(m));
            }
            (Cmd::InVolume, ActionKind::ValueChanged(v)) => {
                self.show_level(s, &Cmd::InVolume, v);
                self.backend.system(SystemCommand::InputVolume(v / 100.0));
            }
            (Cmd::InMute, ActionKind::Toggled(m)) => {
                self.backend.system(SystemCommand::InputMute(m));
            }
            (Cmd::OutDevice(names), ActionKind::Selected(Some(i))) => {
                if let Some(n) = names.get(i) {
                    self.backend.system(SystemCommand::DefaultOutput(n.clone()));
                }
            }
            (Cmd::Profile(names), ActionKind::Selected(Some(i))) => {
                if let Some(n) = names.get(i) {
                    self.backend.system(SystemCommand::PowerProfile(n.clone()));
                }
            }
            (Cmd::Brightness, ActionKind::ValueChanged(v)) => {
                self.show_level(s, &Cmd::Brightness, v.max(1.0));
                self.backend.notify(NotifyCommand::QuietOsd);
                self.backend
                    .system(SystemCommand::Brightness((v / 100.0).max(0.01)));
            }
            (Cmd::BtSwitch(adapter), ActionKind::Toggled(on)) => {
                self.backend
                    .system(SystemCommand::Bluetooth { adapter, on });
            }
            (Cmd::BtDevice { path, connected }, ActionKind::Clicked) => {
                if self.bt_job.as_ref().is_some_and(|j| !j.failed) {
                    return;
                }
                let id = self.backend.system(SystemCommand::BluetoothDevice {
                    device: path.clone(),
                    connect: !connected,
                });
                self.bt_job = (!connected).then_some(BtJob {
                    device: path,
                    id,
                    pairing: false,
                    failed: false,
                });
                self.update_popup(s);
            }
            (Cmd::BtPair(path), ActionKind::Clicked) => {
                if self.bt_job.as_ref().is_some_and(|j| !j.failed) {
                    return;
                }
                let id = self.backend.system(SystemCommand::BluetoothPair {
                    device: path.clone(),
                });
                self.bt_job = Some(BtJob {
                    device: path,
                    id,
                    pairing: true,
                    failed: false,
                });
                self.update_popup(s);
            }
            (Cmd::BtCode, ActionKind::TextChanged(t)) => self.bt_code = t,
            (Cmd::BtCode, ActionKind::Submitted(_)) => {
                self.bluetooth_answer(true);
                self.update_popup(s);
            }
            (Cmd::BtAnswer(yes), ActionKind::Clicked) => {
                self.bluetooth_answer(yes);
                self.update_popup(s);
            }
            (Cmd::Dnd, ActionKind::Toggled(on)) => {
                self.backend.notify(NotifyCommand::DoNotDisturb(on))
            }
            (Cmd::Clear, ActionKind::Clicked) => self.backend.notify(NotifyCommand::ClearHistory),
            (Cmd::Note(id), ActionKind::Clicked) => {
                self.backend
                    .notify(NotifyCommand::Invoke(id, "default".into()));
                // The list stays for the other entries and shrinks by one.
                if self.notes.history.len() <= 1 {
                    self.close_popup(s);
                }
            }
            (Cmd::Calendar, ActionKind::ValueChanged(v)) => {
                let today = LocalTime::now().map(|t| (t.year, t.month, t.day));
                let shift = self.settings.week_shift;
                let grid = match (&self.calendar, v as i32) {
                    (_, 0) | (None, _) => {
                        today.map(|(y, m, _)| MonthGrid::starting(y, m, today, shift))
                    }
                    (Some(g), d) => Some(g.step(d, today)),
                };
                if let (Some(grid), Some(p)) = (grid, &self.popup) {
                    let cal = p
                        .filled
                        .cmds
                        .iter()
                        .find(|(_, c)| **c == Cmd::Calendar)
                        .map(|(id, _)| *id);
                    if let (Some(cal), Some(app)) = (cal, s.app(SurfaceId::Panel)) {
                        app.with_widget::<CalendarView, _>(cal, |w, cx| {
                            w.set_grid(cx, grid.clone())
                        });
                    }
                    self.calendar = Some(grid);
                }
            }
            _ => {}
        }
    }

    // --- start menu ---------------------------------------------------------

    pub fn start_open(&self, s: &dyn Surfaces) -> bool {
        s.is_shown(SurfaceId::StartMenu)
    }

    pub fn toggle_start(&mut self, s: &mut dyn Surfaces, signal: Instant) {
        if s.is_shown(SurfaceId::StartMenu) {
            self.close_start(s);
        } else {
            self.open_start(s, "", signal);
        }
    }

    /// Open the start menu; `signal` is when the request came in, for the
    /// time to the first frame.
    pub fn open_start(&mut self, s: &mut dyn Surfaces, query: &str, signal: Instant) {
        self.start_requested = Some(signal);
        self.close_popup(s);
        if let Some(app) = s.app(SurfaceId::Panel) {
            if let Some((m, _)) = self.menu.take() {
                app.remove(m);
            }
        }
        self.start.reset();
        self.start.set_query(query);
        self.look_for(query);
        let screen = s.screen();
        let spec = self.start_spec(screen);
        let Some(app) = s.show(SurfaceId::StartMenu, spec) else {
            return;
        };
        // The account may have a new name or picture since the menu was
        // built; its header is cheap to build again.
        if let Some(source) = &self.user_source {
            let user = source();
            let stamp = avatar_stamp(&user);
            if user != self.user || stamp != self.user_stamp {
                self.user = user;
                self.user_stamp = stamp;
                if let Some(root) = app.root() {
                    app.remove(root);
                }
                self.start_ids = None;
            }
        }
        if self.start_ids.is_none() || app.root().is_none() {
            self.start_ids = Some(self.build_start(app));
        }
        if let Some(ids) = &self.start_ids {
            let root = ids.root;
            app.with_widget::<StartMenu, _>(root, |w, cx| {
                w.set_query(query);
                w.opening(cx);
            });
        }
        self.refresh_start(s);
        if let Some(bar) = &self.bar {
            let orb = bar.parts.orb;
            if let Some(app) = s.app(SurfaceId::Panel) {
                app.with_widget::<StartOrb, _>(orb, |w, cx| w.set_open(cx, true));
            }
        }
    }

    /// Call after the first frame of the start menu was rendered.
    pub fn start_frame_done(&mut self, now: Instant) {
        if let Some(t) = self.start_requested.take() {
            self.last_open = Some(now.saturating_duration_since(t));
        }
    }

    pub fn close_start(&mut self, s: &mut dyn Surfaces) {
        s.hide(SurfaceId::StartMenu);
        self.start_ids = None;
        self.start.reset();
        self.backend.find(None);
        if let Some(bar) = &self.bar {
            let (orb, search) = (bar.parts.orb, bar.parts.search);
            if let Some(app) = s.app(SurfaceId::Panel) {
                app.with_widget::<StartOrb, _>(orb, |w, cx| w.set_open(cx, false));
                app.with_widget::<TextField, _>(search, |w, cx| w.set_text(cx, ""));
            }
        }
    }

    fn build_start(&self, app: &mut App) -> StartIds {
        let root = app.add(StartMenu::new());
        let host = std::env::var("HOSTNAME").unwrap_or_default();
        let detail = if host.is_empty() {
            self.user.detail.clone()
        } else {
            tr!(
                "{konto} auf {rechner}",
                konto = self.user.detail,
                rechner = host
            )
        };
        let avatar = self
            .user
            .avatar
            .as_deref()
            .and_then(crate::icons::from_file)
            .unwrap_or_else(|| IconRef::named("avatar-default"));
        app.add_child(root, UserHeader::new(avatar, &self.user.name, &detail));
        let scroll = app.add_child(root, crate::ui::scroll::ScrollColumn::new());
        let list = app.add_child(
            scroll,
            Flex::column().spacing(1.0).padding(Insets::xy(2.0, 2.0)),
        );
        let places = app.add_child(root, Flex::column().spacing(1.0));
        let footer = app.add_child(root, Footer);
        app.set_root(root);
        StartIds {
            root,
            list,
            scroll,
            places,
            footer,
            rows: HashMap::new(),
        }
    }

    fn row_for_app(&mut self, id: &str, style: RowStyle, selected: bool) -> Option<ListRow> {
        let app = self.start.app(id)?;
        let (name, desc, icon) = (
            app.name.to_owned(),
            app.description.map(str::to_owned),
            app.icon.map(str::to_owned),
        );
        let icon = self.icons.resolve(icon.as_deref());
        let mut row = ListRow::new(style, &name).icon(icon).selected(selected);
        if style == RowStyle::Result {
            row = row.subtitle(desc.as_deref().unwrap_or(""));
        }
        Some(row)
    }

    /// Rebuild the rows of the start menu from the model.
    pub fn refresh_start(&mut self, s: &mut dyn Surfaces) {
        let Some(ids) = self.start_ids.take() else {
            return;
        };
        let (places, footer, root, scroll) = (ids.places, ids.footer, ids.root, ids.scroll);
        let mut rows: HashMap<WidgetId, Item> = HashMap::new();
        let sel = self.start.selected_item();
        // Collect the rows first: building them needs `&mut self` for icons.
        let mut left: Vec<(ListRow, Option<Item>)> = Vec::new();
        if self.start.searching() {
            let q = self.start.query().to_owned();
            left.push((
                ListRow::new(RowStyle::Header, &tr!("Suchergebnisse für „{q}“", q = q)),
                None,
            ));
            for id in self.start.results().to_vec() {
                let item = Item::App(id.clone());
                if let Some(r) =
                    self.row_for_app(&id, RowStyle::Result, sel.as_ref() == Some(&item))
                {
                    left.push((r, Some(item)));
                }
            }
            self.found_rows(sel.as_ref(), &mut left);
        } else {
            for row in self.start.left_rows() {
                match row {
                    LeftRow::Header(h) => left.push((ListRow::new(RowStyle::Header, h), None)),
                    LeftRow::App(id) => {
                        let item = Item::App(id.clone());
                        if let Some(r) =
                            self.row_for_app(&id, RowStyle::Item, sel.as_ref() == Some(&item))
                        {
                            left.push((r, Some(item)));
                        }
                    }
                    LeftRow::Category {
                        category,
                        open,
                        count,
                    } => {
                        let item = Item::Category(category);
                        let r = ListRow::new(RowStyle::Category { open }, category_name(category))
                            .icon(IconRef::named(orbit_xdg::MenuCategory::icon_name(category)))
                            .trailing(&count.to_string())
                            .selected(sel.as_ref() == Some(&item));
                        left.push((r, Some(item)));
                    }
                }
            }
        }
        let empty_search = self.start.searching() && self.start.first_result().is_none();
        let right: Vec<(ListRow, Item)> = {
            let mut v = vec![];
            let mut last_folder = true;
            for p in self.start.places().to_vec() {
                let is_folder = matches!(p, Place::Home | Place::Folder(_));
                if last_folder && !is_folder {
                    v.push((
                        ListRow::new(RowStyle::Header, tr("System")),
                        Item::Power(Power::Lock),
                    ));
                }
                last_folder = is_folder;
                let item = Item::Place(p);
                v.push((
                    ListRow::new(RowStyle::Item, p.label())
                        .icon(IconRef::named(p.icon()))
                        .selected(sel.as_ref() == Some(&item)),
                    item,
                ));
            }
            v
        };
        let power: Vec<(ListRow, Item)> = Power::ALL
            .iter()
            .map(|&p| {
                let item = Item::Power(p);
                (
                    ListRow::new(RowStyle::Item, p.label())
                        .icon(IconRef::named(p.icon()))
                        .selected(sel.as_ref() == Some(&item)),
                    item,
                )
            })
            .collect();
        let query = self.start.query().to_owned();
        let Some(app) = s.app(SurfaceId::StartMenu) else {
            self.start_ids = Some(ids);
            return;
        };
        app.with_widget::<StartMenu, _>(root, |w, _| w.set_query(&query));
        let list = ids.list;
        let _ = scroll;
        for parent in [list, places, footer] {
            let kids: Vec<WidgetId> = app.children(parent).to_vec();
            for k in kids {
                app.remove(k);
            }
        }
        let mut focus = None;
        for (row, item) in left {
            let id = app.add_child(list, row);
            if let Some(item) = item {
                if sel.as_ref() == Some(&item) {
                    focus = Some(id);
                }
                rows.insert(id, item);
            }
        }
        if empty_search {
            app.add_child(
                list,
                Label::paragraph(tr(
                    "Keine Programme gefunden. Enter startet den Text als Befehl.",
                ))
                .style(LabelStyle::Dim),
            );
        }
        app.add_child(places, ListRow::new(RowStyle::Header, tr("Orte")));
        for (row, item) in right {
            let header = row.is_header();
            let id = app.add_child(places, row);
            if !header {
                if sel.as_ref() == Some(&item) {
                    focus = Some(id);
                }
                rows.insert(id, item);
            }
        }
        for (row, item) in power {
            let id = app.add_child(footer, row);
            if sel.as_ref() == Some(&item) {
                focus = Some(id);
            }
            rows.insert(id, item);
        }
        app.set_focus(focus);
        read_row(app, focus);
        self.start_ids = Some(StartIds { rows, list, ..ids });
    }

    /// Rows of the settings and files that were found.
    fn found_rows(&mut self, sel: Option<&Item>, rows: &mut Vec<(ListRow, Option<Item>)>) {
        let settings = self.start.found_settings().to_vec();
        if !settings.is_empty() {
            rows.push((ListRow::new(RowStyle::Header, tr("Einstellungen")), None));
        }
        for hit in settings {
            let item = Item::Setting(hit.target);
            // A page needs no line that says which page it is on.
            let page = if hit.page == hit.label { "" } else { &hit.page };
            let row = ListRow::new(RowStyle::Result, &hit.label)
                .subtitle(page)
                .icon(self.icons.resolve(Some(&hit.icon)))
                .selected(sel == Some(&item));
            rows.push((row, Some(item)));
        }
        let files = self.start.found_files().to_vec();
        if !files.is_empty() {
            rows.push((ListRow::new(RowStyle::Header, tr("Dateien")), None));
        }
        for hit in files {
            let name = hit.path.file_name().unwrap_or_default().to_string_lossy();
            let folder = hit.path.parent().unwrap_or(&hit.path);
            let folder = orbit_settings::Search::spelled(folder, &self.base.home);
            let icon = hit
                .icons
                .iter()
                .find_map(|i| self.icons.find(i))
                .unwrap_or_else(|| IconRef::named("text-x-generic"));
            let item = Item::File(hit.path.clone());
            let row = ListRow::new(RowStyle::Result, &name)
                .subtitle(&folder)
                .icon(icon)
                .selected(sel == Some(&item));
            rows.push((row, Some(item)));
        }
    }

    /// Looks for settings and files in the background, as far as the user
    /// wants them found.
    fn look_for(&mut self, q: &str) {
        let search = &self.settings.search;
        let folders = if search.files {
            search.paths(&self.base.home)
        } else {
            Vec::new()
        };
        let wanted = Wanted {
            query: q.to_owned(),
            settings: search.settings,
            folders,
        };
        let any = !q.trim().is_empty() && (wanted.settings || !wanted.folders.is_empty());
        self.backend.find(any.then_some(wanted));
    }

    /// Something was found for a text in the start menu.
    pub fn found(&mut self, s: &mut dyn Surfaces, found: Found) {
        if self.start_open(s) && self.start.set_found(found) == Outcome::Redraw {
            self.refresh_start(s);
        }
    }

    fn set_query(&mut self, s: &mut dyn Surfaces, q: &str) {
        if self.start.set_query(q) == Outcome::Redraw {
            self.look_for(q);
            self.refresh_start(s);
        }
        if let Some(bar) = &self.bar {
            let search = bar.parts.search;
            if let Some(app) = s.app(SurfaceId::Panel) {
                let current = app.widget::<TextField>(search).map(|f| f.text().to_owned());
                if current.as_deref() != Some(q) {
                    app.with_widget::<TextField, _>(search, |w, cx| w.set_text(cx, q));
                }
            }
        }
    }

    fn start_action(&mut self, s: &mut dyn Surfaces, a: Action) {
        let Some(ids) = &self.start_ids else {
            return;
        };
        if let Some(item) = ids.rows.get(&a.source).cloned() {
            match a.kind {
                ActionKind::Selected(_) => {
                    if self.start.select(&item) {
                        self.update_selection(s);
                    }
                }
                ActionKind::Clicked => {
                    let out = self.start.activate(&item);
                    self.start_outcome(s, out);
                }
                ActionKind::ContextMenu { pos, .. } => {
                    if let Item::App(id) = item {
                        self.app_menu(s, &id, pos);
                    }
                }
                _ => {}
            }
            return;
        }
        if a.source == ids.root {
            match a.kind {
                ActionKind::TextChanged(q) => self.set_query(s, &q),
                ActionKind::Menu(cmd) => {
                    let (k, _) = crate::ui::common::parse_command(&cmd);
                    let out = match (k, cmd.as_str()) {
                        ("nav", c) => {
                            let nav = match c {
                                "nav:up" => Nav::Up,
                                "nav:down" => Nav::Down,
                                "nav:left" => Nav::Left,
                                "nav:right" => Nav::Right,
                                "nav:home" => Nav::Home,
                                "nav:end" => Nav::End,
                                "nav:prev" => Nav::Prev,
                                _ => Nav::Next,
                            };
                            self.start.navigate(nav)
                        }
                        ("enter", _) => {
                            if self.start.selected_item().is_none() && self.start.searching() {
                                let path = std::env::var("PATH").unwrap_or_default();
                                let words = crate::model::run::command(self.start.query(), &path);
                                if let Some(words) = words {
                                    self.close_start(s);
                                    self.backend.spawn(&words);
                                } else if let Some(item) = self.start.first_result() {
                                    let out = self.start.activate(&item);
                                    self.start_outcome(s, out);
                                }
                                return;
                            }
                            self.start.activate_selection()
                        }
                        ("escape", _) => self.start.escape(),
                        ("context", _) => {
                            if let Some(Item::App(id)) = self.start.selected_item() {
                                let pos = Point::new(MENU_WIDTH / 2.0, 120.0);
                                self.app_menu(s, &id, pos);
                            }
                            Outcome::Nothing
                        }
                        _ => Outcome::Nothing,
                    };
                    self.start_outcome(s, out);
                }
                _ => {}
            }
            return;
        }
        if let ActionKind::Menu(cmd) = a.kind {
            self.app_menu_command(s, &cmd);
        }
    }

    fn update_selection(&mut self, s: &mut dyn Surfaces) {
        let sel = self.start.selected_item();
        let Some(ids) = &self.start_ids else {
            return;
        };
        let rows: Vec<(WidgetId, Item)> = ids.rows.iter().map(|(k, v)| (*k, v.clone())).collect();
        let Some(app) = s.app(SurfaceId::StartMenu) else {
            return;
        };
        let mut focus = None;
        for (id, item) in rows {
            let on = sel.as_ref() == Some(&item);
            if on {
                focus = Some(id);
            }
            app.with_widget::<ListRow, _>(id, |w, cx| w.set_selected(cx, on));
        }
        if focus.is_some() {
            app.set_focus(focus);
            read_row(app, focus);
        }
    }

    fn start_outcome(&mut self, s: &mut dyn Surfaces, out: Outcome) {
        match out {
            Outcome::Nothing => {}
            Outcome::Redraw => {
                if self.start.searching()
                    || matches!(self.start.selected_item(), Some(Item::Category(_)))
                {
                    self.refresh_start(s);
                } else {
                    self.update_selection(s);
                }
            }
            Outcome::Launch(id) => {
                self.launch(&id, None);
                self.close_start(s);
            }
            Outcome::Open(place) => {
                self.open_place(place);
                self.close_start(s);
            }
            Outcome::OpenSetting(target) => {
                self.backend.spawn(&["orbit-settings".to_owned(), target]);
                self.close_start(s);
            }
            Outcome::OpenFile(path) => {
                if path.is_dir() {
                    self.open_folder(&path);
                } else {
                    self.backend.open(&path);
                }
                self.close_start(s);
            }
            Outcome::Power(p) => {
                self.close_start(s);
                self.power_request(s, p);
            }
            Outcome::Close => self.close_start(s),
        }
    }

    fn launch(&mut self, id: &str, action: Option<&str>) {
        if let Some(e) = self.start.entry(id).cloned() {
            self.backend.launch(&e, action, &[]);
            self.start.record_launch(id);
        }
    }

    fn app_menu(&mut self, s: &mut dyn Surfaces, id: &str, pos: Point) {
        let items: Vec<MenuItem> = self
            .start
            .app_menu(id)
            .into_iter()
            .map(|(label, cmd)| {
                if label.is_empty() {
                    MenuItem::separator()
                } else {
                    MenuItem::action(&label, &cmd)
                }
            })
            .collect();
        if let Some(app) = s.app(SurfaceId::StartMenu) {
            app.open_popup(Menu::new(items), Placement::At(pos));
        }
    }

    fn app_menu_command(&mut self, s: &mut dyn Surfaces, cmd: &str) {
        if let Some(id) = cmd.strip_prefix("launch:") {
            let id = id.to_owned();
            self.launch(&id, None);
            self.close_start(s);
        } else if let Some(id) = cmd.strip_prefix("pin:") {
            let list = self.start.toggle_pin(id);
            let path = crate::model::start::pins_path(&self.base.config_home);
            if let Err(e) = crate::model::start::save_pins(&path, &list) {
                tracing::warn!(error = %e, "pins not saved");
            }
            self.refresh_start(s);
        } else if let Some(rest) = cmd.strip_prefix("action:") {
            if let Some((id, action)) = rest.rsplit_once(':') {
                let (id, action) = (id.to_owned(), action.to_owned());
                self.launch(&id, Some(&action));
                self.close_start(s);
            }
        }
    }

    /// Open a place: folders in the file manager, the rest by their app.
    fn entry_of(&self, id: &str) -> Option<DesktopEntry> {
        let same = |e: &&DesktopEntry| !id.is_empty() && e.id.as_deref() == Some(id);
        self.entries.iter().find(same).cloned()
    }

    /// Without a choice in the settings: our own file manager, then any
    /// graphical one. A terminal program is the last resort.
    fn file_manager(&self) -> Option<DesktopEntry> {
        let managers = || {
            self.entries
                .iter()
                .filter(|e| e.categories.iter().any(|c| c == "FileManager"))
        };
        self.entry_of(&self.settings.file_manager)
            .or_else(|| self.entry_of("pinkstaros-files.desktop"))
            .or_else(|| {
                managers()
                    .find(|e| !e.terminal)
                    .or_else(|| managers().next())
                    .cloned()
            })
    }

    fn open_folder(&mut self, dir: &Path) {
        if let Some(fm) = self.file_manager() {
            let uri = orbit_xdg::uri::path_to_uri(dir).unwrap_or_default();
            self.backend.launch(&fm, None, &[uri]);
        }
    }

    fn open_place(&mut self, place: Place) {
        match place {
            Place::Home | Place::Folder(_) => {
                let dir = match place {
                    Place::Folder(d) => self.user_dirs.get(d).map(Path::to_path_buf),
                    _ => Some(self.base.home.clone()),
                };
                if let Some(dir) = dir {
                    self.open_folder(&dir);
                }
            }
            Place::FileManager => {
                if let Some(fm) = self.file_manager() {
                    self.backend.launch(&fm, None, &[]);
                }
            }
            Place::Terminal => {
                let term = self.entry_of(&self.settings.terminal).or_else(|| {
                    self.entries
                        .iter()
                        .find(|e| e.categories.iter().any(|c| c == "TerminalEmulator"))
                        .cloned()
                });
                if let Some(t) = term {
                    self.backend.launch(&t, None, &[]);
                }
            }
            Place::Settings => {
                if let Some(e) = settings_entry(&self.entries) {
                    self.backend.launch(&e.clone(), None, &[]);
                }
            }
        }
    }

    // --- power and logout dialog --------------------------------------------

    fn power_request(&mut self, s: &mut dyn Surfaces, p: Power) {
        let Some((title, text)) = p.question() else {
            self.backend.power(p);
            return;
        };
        let spec = SurfaceSpec {
            size: Size::new(440.0, 180.0),
            anchor: Anchor::Center,
            keyboard: Keyboard::Exclusive,
            overlay: true,
        };
        let Some(app) = s.show(SurfaceId::Confirm, spec) else {
            return;
        };
        let frame = app.add(PopupFrame::new("", 428.0).padding(0.0));
        let dialog = app.add_child(frame, Dialog::new().default_button(1).cancel_button(0));
        let top = app.add_child(dialog, Flex::row().spacing(16.0).cross(CrossAlign::Start));
        app.add_child(top, Image::icon(p.icon(), 48.0));
        let texts = app.add_child(top, Flex::column().spacing(6.0));
        app.update_props(texts, |pr| pr.flex = 1.0);
        app.add_child(texts, Label::new(title).style(LabelStyle::Heading));
        app.add_child(texts, Label::paragraph(text));
        let cancel = app.add_child(dialog, Button::new(tr("Abbrechen")));
        let ok = app.add_child(dialog, Button::new(p.label()).kind(ButtonKind::Default));
        app.set_root(frame);
        app.set_focus(Some(ok));
        self.confirm = Some((p, ok, cancel));
    }

    pub fn confirm_open(&self) -> Option<Power> {
        self.confirm.map(|(p, _, _)| p)
    }

    fn confirm_action(&mut self, s: &mut dyn Surfaces, a: Action) {
        let Some((p, ok, cancel)) = self.confirm else {
            return;
        };
        if a.kind != ActionKind::Clicked {
            return;
        }
        if a.source == ok {
            self.confirm = None;
            s.hide(SurfaceId::Confirm);
            self.backend.power(p);
        } else if a.source == cancel {
            self.confirm = None;
            s.hide(SurfaceId::Confirm);
        }
    }

    /// Escape in the confirmation dialog.
    pub fn cancel_confirm(&mut self, s: &mut dyn Surfaces) {
        if self.confirm.take().is_some() {
            s.hide(SurfaceId::Confirm);
        }
    }

    /// Widgets of the bar, for hosts that drive it (tests, previews).
    pub fn bar_parts(&self) -> Option<PanelParts> {
        self.bar.as_ref().map(|b| b.parts)
    }

    /// The arrow to the symbols that are not always visible, while there
    /// are any.
    pub fn tray_arrow(&self) -> Option<WidgetId> {
        let bar = self.bar.as_ref()?;
        (self.tray_drag || !self.tray_symbols().1.is_empty()).then_some(bar.tray_arrow)
    }

    /// Where a program's symbol is, in the bar or behind the arrow.
    pub fn symbol(&self, key: &str) -> Option<WidgetId> {
        let hidden = self.popup.as_ref().and_then(|p| p.filled.tray.as_ref());
        let bar = &self.bar.as_ref()?.tray_buttons;
        bar.iter()
            .chain(hidden.into_iter().flat_map(|(_, b)| b))
            .find_map(|(id, k)| (k == key).then_some(*id))
    }

    /// Names of the programs whose symbols are in the bar.
    pub fn visible_symbols(&self) -> Vec<String> {
        self.tray_symbols().0.into_iter().map(symbol_name).collect()
    }

    /// The row of a wireless display in the open list.
    pub fn cast_row_of(&self, id: &str) -> Option<WidgetId> {
        self.popup
            .as_ref()?
            .filled
            .cmds
            .iter()
            .find_map(|(w, c)| matches!(c, Cmd::CastTo(d) if d.id == id).then_some(*w))
    }

    pub fn status_button(&self, kind: PopupKind) -> Option<WidgetId> {
        let bar = self.bar.as_ref()?;
        if kind == PopupKind::Clock {
            return Some(bar.clock);
        }
        bar.status
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, id)| *id)
    }

    /// The row of an item in the open start menu.
    pub fn start_row(&self, item: &Item) -> Option<WidgetId> {
        let ids = self.start_ids.as_ref()?;
        ids.rows.iter().find(|(_, i)| *i == item).map(|(id, _)| *id)
    }

    /// Widget of a popup command row, by the label shown.
    pub fn popup_root(&self) -> Option<WidgetId> {
        self.popup.as_ref().map(|p| p.root)
    }

    /// Selection in the start menu, for tests and the preview.
    pub fn start_selection(&self) -> Option<(Column, usize)> {
        self.start.selection()
    }

    /// Places of the right column available on this machine.
    pub fn places(
        base: &BaseDirs,
        entries: &[DesktopEntry],
        settings: &PanelSettings,
    ) -> Vec<Place> {
        let dirs = UserDirs::load(base);
        let mut out = vec![Place::Home];
        for d in crate::model::start::FOLDERS {
            if dirs.get(d).is_some_and(|p| p.is_dir() && p != base.home) {
                out.push(Place::Folder(d));
            }
        }
        if settings_entry(entries).is_some() {
            out.push(Place::Settings);
        }
        let has = |cat: &str, id: &str| {
            (!id.is_empty() && entries.iter().any(|e| e.id.as_deref() == Some(id)))
                || entries
                    .iter()
                    .any(|e| e.categories.iter().any(|c| c == cat))
        };
        if has("FileManager", &settings.file_manager) {
            out.push(Place::FileManager);
        }
        if has("TerminalEmulator", &settings.terminal) {
            out.push(Place::Terminal);
        }
        let _ = UserDir::ALL;
        out
    }
}

/// The settings program: an entry with the `Settings` and
/// `DesktopSettings` categories (Desktop Menu Specification).
pub fn settings_entry(entries: &[DesktopEntry]) -> Option<&DesktopEntry> {
    // Our own settings come first; other programs carry the same categories
    // (theme managers, for example) and would be a confusing answer.
    let own = entries.iter().find(|e| {
        e.id.as_deref()
            .is_some_and(|id| id == "pinkstaros-settings.desktop" || id == "orbit-settings.desktop")
    });
    own.or_else(|| {
        entries.iter().find(|e| {
            e.categories.iter().any(|c| c == "DesktopSettings")
                && e.categories.iter().any(|c| c == "Settings")
                && !e.no_display
        })
    })
}

/// The agent only shows a code and waits for no answer.
fn shows_code(kind: &AgentRequestKind) -> bool {
    matches!(
        kind,
        AgentRequestKind::DisplayPinCode(_) | AgentRequestKind::DisplayPasskey { .. }
    )
}

impl Filled {
    fn add_level(&mut self, level: Level, mute: Option<Cmd>) {
        if let (Some(id), Some(cmd)) = (level.mute, mute) {
            self.cmds.insert(id, cmd);
        }
        self.cmds.insert(level.slider, level.cmd.clone());
        self.levels.push(level);
    }
}

trait ChargingHint {
    fn on_battery_is_charging(&self, b: &orbit_system::power::Battery) -> bool;
}

impl ChargingHint for PowerState {
    fn on_battery_is_charging(&self, b: &orbit_system::power::Battery) -> bool {
        !self.on_battery && matches!(b.state, orbit_system::power::BatteryState::Charging)
    }
}

#[cfg(test)]
mod label_tests {
    use super::tray_label;

    #[test]
    fn a_tray_label_keeps_its_underscores_and_ampersands() {
        assert_eq!(tray_label("x86_64 · 100 %", None), "x86_64 · 100 %");
        assert_eq!(
            tray_label("Bildschirm zeigen", Some('b')),
            "&Bildschirm zeigen"
        );
        assert_eq!(tray_label("Open & close", Some('c')), "Open && &close");
        // A key that is not in the text marks nothing.
        assert_eq!(tray_label("Quit", Some('x')), "Quit");
    }
}
