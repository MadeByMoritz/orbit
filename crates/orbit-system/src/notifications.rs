// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Server side of the freedesktop Notifications specification 1.2 as a
//! model without rendering: popups with a queue, a history of open
//! notifications, do not disturb and per application settings. The shell
//! only draws what the snapshot says and reports user actions back.
//!
//! Life cycle: a new notification becomes a popup (or waits in the queue
//! while the maximum number of popups is shown). When its timeout runs out
//! it moves to the history and stays open, so its actions still work from
//! the notification center; transient notifications and applications
//! without history are closed instead. With do not disturb only critical
//! notifications pop up; the rest go straight to the history.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use futures_util::StreamExt;
use zbus::{interface, message::Header, Connection, OwnedVariant};

use crate::{
    dbus,
    event::lock,
    runtime::{Ctx, StateCell},
    ActionId, Availability, Error, Event,
};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// Urgency hint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Urgency {
    /// Low.
    Low,
    /// Normal.
    #[default]
    Normal,
    /// Critical: shown even with do not disturb and never expires.
    Critical,
}

/// Raw pixels from the `image-data` hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageData {
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Bytes per row.
    pub rowstride: i32,
    /// Has an alpha channel.
    pub has_alpha: bool,
    /// Bits per sample (8).
    pub bits_per_sample: i32,
    /// Channels (3 or 4).
    pub channels: i32,
    /// RGB(A) bytes.
    pub data: Arc<[u8]>,
}

/// The image of a notification, in the order of precedence of the spec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Image {
    /// Pixels.
    Data(ImageData),
    /// A file path (from `image-path` or `app_icon` given as a path).
    Path(String),
    /// An icon name from the theme.
    Name(String),
}

/// An action button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationAction {
    /// Key sent back to the application; `default` is the click on the
    /// notification itself.
    pub key: String,
    /// Label (or icon name with the `action-icons` hint).
    pub label: String,
}

/// One notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    /// Id.
    pub id: u32,
    /// Sending application.
    pub app_name: String,
    /// Application icon (name or path).
    pub app_icon: String,
    /// Summary line.
    pub summary: String,
    /// Body, may contain the spec's simple markup.
    pub body: String,
    /// Actions.
    pub actions: Vec<NotificationAction>,
    /// Urgency.
    pub urgency: Urgency,
    /// Category such as `email.arrived`.
    pub category: Option<String>,
    /// Desktop entry of the sender, without `.desktop`.
    pub desktop_entry: Option<String>,
    /// Image to show.
    pub image: Option<Image>,
    /// Action labels are icon names.
    pub action_icons: bool,
    /// Never goes to the history.
    pub transient: bool,
    /// Stays after an action was invoked.
    pub resident: bool,
    /// Do not play a sound.
    pub suppress_sound: bool,
    /// Sound file to play.
    pub sound_file: Option<String>,
    /// Sound theme name to play.
    pub sound_name: Option<String>,
    /// Timeout requested by the sender in ms (-1 default, 0 never).
    pub expire_timeout: i32,
    /// When it arrived.
    pub received: SystemTime,
}

impl Notification {
    /// Key for per application settings: the desktop entry, else the name.
    pub fn app_key(&self) -> &str {
        self.desktop_entry.as_deref().unwrap_or(&self.app_name)
    }

    /// The body without markup, for shells that draw plain text.
    pub fn body_plain(&self) -> String {
        strip_markup(&self.body)
    }
}

/// Removes tags and decodes the entities of the spec's body markup.
pub fn strip_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(['<', '&']) {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with('<') {
            match rest.find('>') {
                Some(end) => rest = &rest[end + 1..],
                None => {
                    out.push_str(rest);
                    rest = "";
                }
            }
        } else {
            let end = rest.find(';').filter(|e| *e <= 10);
            let decoded = end.and_then(|e| {
                let ent = &rest[1..e];
                match ent {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ => ent
                        .strip_prefix("#x")
                        .and_then(|h| u32::from_str_radix(h, 16).ok())
                        .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                        .and_then(char::from_u32),
                }
            });
            match (decoded, end) {
                (Some(c), Some(e)) => {
                    out.push(c);
                    rest = &rest[e + 1..];
                }
                _ => {
                    out.push('&');
                    rest = &rest[1..];
                }
            }
        }
    }
    out.push_str(rest);
    out
}

/// Why a notification was closed (values of the spec).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    /// Timed out.
    Expired = 1,
    /// The user dismissed it.
    Dismissed = 2,
    /// `CloseNotification` was called.
    Closed = 3,
    /// Anything else.
    Undefined = 4,
}

/// What the user allows an application to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppSettings {
    /// Notifications are accepted at all.
    pub enabled: bool,
    /// They may pop up.
    pub popups: bool,
    /// They are kept in the history.
    pub history: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            popups: true,
            history: true,
        }
    }
}

/// Settings of the notification server.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerConfig {
    /// Popups shown at once; more wait in the queue.
    pub max_popups: usize,
    /// Timeout for low and normal urgency when the sender asks for the
    /// default.
    pub default_timeout: Duration,
    /// Notifications kept in the history; the oldest are closed.
    pub history_limit: usize,
    /// Capabilities announced to clients.
    pub capabilities: Vec<String>,
    /// Start with do not disturb on.
    pub do_not_disturb: bool,
    /// Settings per application key (desktop entry or name).
    pub apps: BTreeMap<String, AppSettings>,
    /// Take the bus name from a running server instead of queueing.
    pub replace_existing: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            max_popups: 3,
            default_timeout: Duration::from_secs(6),
            history_limit: 100,
            capabilities: [
                "actions",
                "body",
                "body-markup",
                "icon-static",
                "persistence",
            ]
            .map(String::from)
            .to_vec(),
            do_not_disturb: false,
            apps: BTreeMap::new(),
            replace_existing: false,
        }
    }
}

/// Snapshot of the notification module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotificationState {
    /// Whether this process owns the bus name.
    pub serving: Availability,
    /// Do not disturb.
    pub do_not_disturb: bool,
    /// Visible popups, oldest first.
    pub popups: Vec<Notification>,
    /// Notifications waiting for a popup slot.
    pub queued: usize,
    /// Open notifications without popup, newest first.
    pub history: Vec<Notification>,
    /// Settings of all configured or seen applications.
    pub apps: BTreeMap<String, AppSettings>,
}

/// Events of the notification module.
// Snapshots dominate the size; boxing them would add an allocation per
// event while the queue holds at most one snapshot per module anyway.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationEvent {
    /// New snapshot.
    Changed(NotificationState),
    /// A notification arrived or was replaced (for sounds and counters);
    /// `popup` tells whether it is shown as popup now or later.
    Arrived {
        /// The notification.
        notification: Notification,
        /// It will pop up.
        popup: bool,
    },
    /// A notification was closed.
    Closed {
        /// Id.
        id: u32,
        /// Reason.
        reason: CloseReason,
    },
}

/// Effects of a model change that the server sends out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    Closed(u32, CloseReason),
    Invoked(u32, String, Option<String>),
}

struct Popup {
    n: Notification,
    deadline: Option<Instant>,
}

/// The pure notification logic; time is passed in so tests control it.
pub(crate) struct Model {
    cfg: ServerConfig,
    next_id: u32,
    dnd: bool,
    popups: Vec<Popup>,
    queue: VecDeque<Notification>,
    history: VecDeque<Notification>,
    apps: BTreeMap<String, AppSettings>,
}

impl Model {
    pub(crate) fn new(cfg: ServerConfig) -> Self {
        Self {
            dnd: cfg.do_not_disturb,
            apps: cfg.apps.clone(),
            cfg,
            next_id: 1,
            popups: Vec::new(),
            queue: VecDeque::new(),
            history: VecDeque::new(),
        }
    }

    fn timeout(&self, n: &Notification) -> Option<Duration> {
        if n.urgency == Urgency::Critical {
            return None;
        }
        match n.expire_timeout {
            0 => None,
            t if t > 0 => Some(Duration::from_millis(t.unsigned_abs().into())),
            _ => Some(self.cfg.default_timeout),
        }
    }

    fn fresh_id(&mut self) -> u32 {
        loop {
            let id = self.next_id;
            self.next_id = self.next_id.checked_add(1).unwrap_or(1);
            if id != 0 && !self.contains(id) {
                return id;
            }
        }
    }

    fn contains(&self, id: u32) -> bool {
        self.popups.iter().any(|p| p.n.id == id)
            || self.queue.iter().any(|n| n.id == id)
            || self.history.iter().any(|n| n.id == id)
    }

    fn remove(&mut self, id: u32) -> bool {
        let before = self.popups.len() + self.queue.len() + self.history.len();
        self.popups.retain(|p| p.n.id != id);
        self.queue.retain(|n| n.id != id);
        self.history.retain(|n| n.id != id);
        before != self.popups.len() + self.queue.len() + self.history.len()
    }

    fn settings(&mut self, key: &str) -> AppSettings {
        *self.apps.entry(key.to_owned()).or_default()
    }

    /// Fills free popup slots from the queue.
    fn promote(&mut self, now: Instant) {
        while self.popups.len() < self.cfg.max_popups {
            let Some(n) = self.queue.pop_front() else {
                break;
            };
            let deadline = self.timeout(&n).map(|t| now + t);
            self.popups.push(Popup { n, deadline });
        }
    }

    /// Moves a notification out of the popups: into the history if it
    /// may be kept, otherwise it is closed with `reason`.
    fn retire(&mut self, n: Notification, reason: CloseReason, effects: &mut Vec<Effect>) {
        let keep = !n.transient
            && self
                .apps
                .get(n.app_key())
                .copied()
                .unwrap_or_default()
                .history;
        if keep {
            self.history.push_front(n);
            while self.history.len() > self.cfg.history_limit {
                if let Some(old) = self.history.pop_back() {
                    effects.push(Effect::Closed(old.id, CloseReason::Expired));
                }
            }
        } else {
            effects.push(Effect::Closed(n.id, reason));
        }
    }

    /// Handles `Notify`. Returns the id, whether it pops up, and effects.
    pub(crate) fn notify(
        &mut self,
        mut n: Notification,
        replaces: u32,
        now: Instant,
    ) -> (u32, bool, Vec<Effect>) {
        let mut effects = Vec::new();
        let settings = self.settings(n.app_key());
        n.id = if replaces != 0 && self.contains(replaces) {
            replaces
        } else {
            self.fresh_id()
        };
        if !settings.enabled {
            // The sender still gets an id; closing it at once tells it the
            // notification will never be seen.
            self.remove(n.id);
            effects.push(Effect::Closed(n.id, CloseReason::Undefined));
            return (n.id, false, effects);
        }
        // A replacement keeps its place: update in place where it is.
        let deadline = self.timeout(&n).map(|t| now + t);
        if let Some(p) = self.popups.iter_mut().find(|p| p.n.id == n.id) {
            p.deadline = deadline;
            p.n = n;
            return (p.n.id, true, effects);
        }
        if let Some(q) = self.queue.iter_mut().find(|q| q.id == n.id) {
            *q = n;
            return (q.id, true, effects);
        }
        self.history.retain(|h| h.id != n.id);
        let id = n.id;
        let popup = settings.popups && (!self.dnd || n.urgency == Urgency::Critical);
        if popup {
            if n.urgency == Urgency::Critical {
                self.queue.push_front(n);
            } else {
                self.queue.push_back(n);
            }
            self.promote(now);
        } else {
            self.retire(n, CloseReason::Expired, &mut effects);
        }
        (id, popup, effects)
    }

    /// Closes a notification wherever it is.
    pub(crate) fn close(&mut self, id: u32, reason: CloseReason, now: Instant) -> Vec<Effect> {
        if !self.remove(id) {
            return Vec::new();
        }
        self.promote(now);
        vec![Effect::Closed(id, reason)]
    }

    /// Moves a popup into the history without closing it.
    pub(crate) fn hide_popup(&mut self, id: u32, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Some(i) = self.popups.iter().position(|p| p.n.id == id) {
            let p = self.popups.remove(i);
            self.retire(p.n, CloseReason::Dismissed, &mut effects);
            self.promote(now);
        }
        effects
    }

    /// Invokes an action; non-resident notifications close afterwards.
    pub(crate) fn invoke(
        &mut self,
        id: u32,
        key: &str,
        token: Option<String>,
        now: Instant,
    ) -> Vec<Effect> {
        let found = self
            .popups
            .iter()
            .map(|p| &p.n)
            .chain(self.history.iter())
            .find(|n| n.id == id)
            .map(|n| {
                (
                    n.resident,
                    n.actions.iter().any(|a| a.key == key) || key == "default",
                )
            });
        let Some((resident, valid)) = found else {
            return Vec::new();
        };
        if !valid {
            return Vec::new();
        }
        let mut effects = vec![Effect::Invoked(id, key.to_owned(), token)];
        if !resident {
            effects.extend(self.close(id, CloseReason::Dismissed, now));
        }
        effects
    }

    /// Expires popups whose time is up.
    pub(crate) fn tick(&mut self, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        let (due, keep): (Vec<Popup>, Vec<Popup>) = std::mem::take(&mut self.popups)
            .into_iter()
            .partition(|p| p.deadline.is_some_and(|d| d <= now));
        self.popups = keep;
        for p in due {
            self.retire(p.n, CloseReason::Expired, &mut effects);
        }
        self.promote(now);
        effects
    }

    /// An open notification by id.
    pub(crate) fn get(&self, id: u32) -> Option<&Notification> {
        self.popups
            .iter()
            .map(|p| &p.n)
            .chain(self.queue.iter())
            .chain(self.history.iter())
            .find(|n| n.id == id)
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.popups.iter().filter_map(|p| p.deadline).min()
    }

    pub(crate) fn clear_history(&mut self) -> Vec<Effect> {
        self.history
            .drain(..)
            .map(|n| Effect::Closed(n.id, CloseReason::Dismissed))
            .collect()
    }

    pub(crate) fn set_dnd(&mut self, on: bool) {
        self.dnd = on;
    }

    pub(crate) fn set_app(&mut self, key: &str, settings: AppSettings) {
        self.apps.insert(key.to_owned(), settings);
    }

    /// Exactly these applications show nothing.
    pub(crate) fn set_muted(&mut self, keys: &[String]) {
        for (key, settings) in &mut self.apps {
            settings.enabled = !keys.contains(key);
        }
        for key in keys {
            self.apps.entry(key.clone()).or_default().enabled = false;
        }
    }

    pub(crate) fn set_default_timeout(&mut self, timeout: Duration) {
        self.cfg.default_timeout = timeout;
    }

    pub(crate) fn snapshot(&self, serving: Availability) -> NotificationState {
        NotificationState {
            serving,
            do_not_disturb: self.dnd,
            popups: self.popups.iter().map(|p| p.n.clone()).collect(),
            queued: self.queue.len(),
            history: self.history.iter().cloned().collect(),
            apps: self.apps.clone(),
        }
    }
}

/// The longest texts a notification keeps, in characters. The protocol sets
/// no limit; a body of half a megabyte made the service that shows it
/// take hundreds of megabytes.
const NAME_CHARS: usize = 200;
const SUMMARY_CHARS: usize = 500;
const BODY_CHARS: usize = 5000;

/// `text`, cut after `chars` characters with an ellipsis when it is longer.
fn clipped(mut text: String, chars: usize) -> String {
    if let Some((at, _)) = text.char_indices().nth(chars) {
        text.truncate(at);
        text.push('…');
    }
    text
}

/// Parses the hints and arguments of `Notify` into a notification.
pub(crate) fn parse_notify(
    app_name: String,
    app_icon: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    hints: &HashMap<String, OwnedVariant>,
    expire_timeout: i32,
) -> Notification {
    let hint = |k: &str| hints.get(k).map(|v| &**v);
    let hint_str = |k: &str| hint(k).and_then(dbus::v_str).filter(|s| !s.is_empty());
    let hint_bool = |k: &str| hint(k).and_then(dbus::v_bool).unwrap_or(false);
    let urgency = match hint("urgency").and_then(dbus::v_i64) {
        Some(0) => Urgency::Low,
        Some(2) => Urgency::Critical,
        _ => Urgency::Normal,
    };
    let image_data = ["image-data", "image_data", "icon_data"]
        .iter()
        .find_map(|k| hint(k))
        .and_then(|v| {
            let f = dbus::v_fields(v);
            if f.len() != 7 {
                return None;
            }
            let int = |i: usize| {
                f.get(i)
                    .and_then(dbus::v_i64)
                    .and_then(|n| i32::try_from(n).ok())
            };
            Some(ImageData {
                width: int(0)?,
                height: int(1)?,
                rowstride: int(2)?,
                has_alpha: dbus::v_bool(&f[3])?,
                bits_per_sample: int(4)?,
                channels: int(5)?,
                data: dbus::v_bytes(&f[6]).into(),
            })
        });
    let image = image_data
        .map(Image::Data)
        .or_else(|| {
            hint_str("image-path")
                .or_else(|| hint_str("image_path"))
                .map(|p| match p.strip_prefix("file://") {
                    Some(path) => Image::Path(path.to_owned()),
                    None if p.starts_with('/') => Image::Path(p),
                    None => Image::Name(p),
                })
        })
        .or_else(|| {
            (!app_icon.is_empty()).then(|| match app_icon.strip_prefix("file://") {
                Some(path) => Image::Path(path.to_owned()),
                None if app_icon.starts_with('/') => Image::Path(app_icon.clone()),
                None => Image::Name(app_icon.clone()),
            })
        });
    let actions = actions
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[key, label]| NotificationAction {
            key: key.clone(),
            label: label.clone(),
        })
        .collect();
    Notification {
        id: 0,
        app_name: clipped(app_name, NAME_CHARS),
        app_icon,
        summary: clipped(summary, SUMMARY_CHARS),
        body: clipped(body, BODY_CHARS),
        actions,
        urgency,
        category: hint_str("category"),
        desktop_entry: hint_str("desktop-entry").map(|d| d.trim_end_matches(".desktop").to_owned()),
        image,
        action_icons: hint_bool("action-icons"),
        transient: hint_bool("transient"),
        resident: hint_bool("resident"),
        suppress_sound: hint_bool("suppress-sound"),
        sound_file: hint_str("sound-file"),
        sound_name: hint_str("sound-name"),
        expire_timeout,
        received: SystemTime::now(),
    }
}

struct Shared {
    model: Mutex<Model>,
    state: Arc<StateCell<NotificationState>>,
    serving: Mutex<Availability>,
    /// Wakes the expiry timer after a change.
    wake: zruntime::Event,
    conn: Connection,
    capabilities: Vec<String>,
}

impl Shared {
    fn publish(&self) {
        let serving = *lock(&self.serving);
        let snapshot = lock(&self.model).snapshot(serving);
        self.state.update(|s| *s = snapshot);
        self.wake.notify(usize::MAX);
    }

    async fn emit(&self, effects: Vec<Effect>) {
        for effect in effects {
            let sent = match &effect {
                Effect::Closed(id, reason) => {
                    self.state
                        .send(Event::Notifications(NotificationEvent::Closed {
                            id: *id,
                            reason: *reason,
                        }));
                    self.conn
                        .emit_signal(
                            None::<&str>,
                            PATH,
                            NAME,
                            "NotificationClosed",
                            &(*id, *reason as u32),
                        )
                        .await
                }
                Effect::Invoked(id, key, token) => {
                    if let Some(token) = token {
                        if let Err(e) = self
                            .conn
                            .emit_signal(
                                None::<&str>,
                                PATH,
                                NAME,
                                "ActivationToken",
                                &(*id, token.as_str()),
                            )
                            .await
                        {
                            tracing::debug!(error = %e, "ActivationToken not sent");
                        }
                    }
                    self.conn
                        .emit_signal(
                            None::<&str>,
                            PATH,
                            NAME,
                            "ActionInvoked",
                            &(*id, key.as_str()),
                        )
                        .await
                }
            };
            if let Err(e) = sent {
                tracing::debug!(error = %e, "notification signal not sent");
            }
        }
    }
}

struct Server {
    shared: Arc<Shared>,
}

#[interface(name = "org.freedesktop.Notifications")]
impl Server {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        #[zbus(header)] header: Header<'_>,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        expire_timeout: i32,
    ) -> u32 {
        let n = parse_notify(
            app_name,
            app_icon,
            summary,
            body,
            actions,
            &hints,
            expire_timeout,
        );
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let (id, popup, effects) = lock(&self.shared.model).notify(n, replaces_id, Instant::now());
        tracing::trace!(id, sender, "notification");
        self.shared.publish();
        let arrived = lock(&self.shared.model).get(id).cloned();
        if let Some(notification) = arrived {
            self.shared
                .state
                .send(Event::Notifications(NotificationEvent::Arrived {
                    notification,
                    popup,
                }));
        }
        // Closing signals for this id must come after the reply that tells
        // the sender the id, so they are sent from a separate task.
        if !effects.is_empty() {
            let shared = self.shared.clone();
            if let Ok(rt) = zruntime::SharedRuntime::current() {
                rt.spawn(
                    "notification-effects",
                    async move { shared.emit(effects).await },
                )
                .detach();
            }
        }
        id
    }

    async fn close_notification(&self, id: u32) {
        let effects = lock(&self.shared.model).close(id, CloseReason::Closed, Instant::now());
        self.shared.publish();
        self.shared.emit(effects).await;
    }

    fn get_capabilities(&self) -> Vec<String> {
        self.shared.capabilities.clone()
    }

    #[zbus(out_args("name", "vendor", "version", "spec_version"))]
    fn get_server_information(&self) -> (String, String, String, String) {
        (
            "PinkStarOS".into(),
            "PinkStarOS".into(),
            env!("CARGO_PKG_VERSION").into(),
            "1.2".into(),
        )
    }
}

/// Handle of the notification module.
#[derive(Clone)]
pub struct Notifications {
    ctx: Ctx,
    state: Arc<StateCell<NotificationState>>,
    shared: Option<Arc<Shared>>,
}

fn wrap(s: NotificationState) -> Event {
    Event::Notifications(NotificationEvent::Changed(s))
}

impl Notifications {
    pub(crate) fn start(ctx: &Ctx, config: Option<ServerConfig>) -> Self {
        let state = StateCell::new(NotificationState::default(), ctx.events().clone(), wrap);
        let shared = match (config, ctx.session()) {
            (Some(cfg), Some(conn)) => {
                let shared = Arc::new(Shared {
                    capabilities: cfg.capabilities.clone(),
                    model: Mutex::new(Model::new(cfg.clone())),
                    state: state.clone(),
                    serving: Mutex::new(Availability::Unavailable),
                    wake: zruntime::Event::new(),
                    conn,
                });
                shared.publish();
                ctx.spawn(
                    "notification-server",
                    serve(ctx.rt().clone(), shared.clone(), cfg.replace_existing),
                );
                Some(shared)
            }
            _ => None,
        };
        Self {
            ctx: ctx.clone(),
            state,
            shared,
        }
    }

    /// Current snapshot.
    pub fn state(&self) -> NotificationState {
        self.state.get()
    }

    fn change(
        &self,
        name: &'static str,
        f: impl FnOnce(&mut Model, Instant) -> Vec<Effect> + Send + 'static,
    ) -> ActionId {
        let shared = self.shared.clone();
        self.ctx.action(name, async move {
            let shared = shared.ok_or(Error::Unavailable)?;
            let effects = f(&mut lock(&shared.model), Instant::now());
            shared.publish();
            shared.emit(effects).await;
            Ok(())
        })
    }

    /// The user clicked an action (`default` for the notification body).
    /// `activation_token` is an xdg-activation token for the application.
    pub fn invoke_action(&self, id: u32, key: &str, activation_token: Option<String>) -> ActionId {
        let key = key.to_owned();
        self.change("notification-invoke", move |m, now| {
            m.invoke(id, &key, activation_token, now)
        })
    }

    /// The user dismissed a notification (popup or history).
    pub fn dismiss(&self, id: u32) -> ActionId {
        self.change("notification-dismiss", move |m, now| {
            m.close(id, CloseReason::Dismissed, now)
        })
    }

    /// Hides a popup but keeps the notification in the history.
    pub fn hide_popup(&self, id: u32) -> ActionId {
        self.change("notification-hide", move |m, now| m.hide_popup(id, now))
    }

    /// Dismisses everything in the history.
    pub fn clear_history(&self) -> ActionId {
        self.change("notification-clear", |m, _| m.clear_history())
    }

    /// Switches do not disturb.
    pub fn set_do_not_disturb(&self, on: bool) -> ActionId {
        self.change("notification-dnd", move |m, _| {
            m.set_dnd(on);
            Vec::new()
        })
    }

    /// Only these applications (desktop entry or name) are kept silent.
    pub fn set_muted(&self, keys: Vec<String>) -> ActionId {
        self.change("notification-mute", move |m, _| {
            m.set_muted(&keys);
            Vec::new()
        })
    }

    /// How long a notification stays that leaves it to the desktop.
    pub fn set_default_timeout(&self, timeout: Duration) -> ActionId {
        self.change("notification-timeout", move |m, _| {
            m.set_default_timeout(timeout);
            Vec::new()
        })
    }

    /// Changes the settings of one application.
    pub fn set_app_settings(&self, app_key: &str, settings: AppSettings) -> ActionId {
        let key = app_key.to_owned();
        self.change("notification-app", move |m, _| {
            m.set_app(&key, settings);
            Vec::new()
        })
    }
}

async fn serve(rt: zruntime::SharedRuntime, shared: Arc<Shared>, replace: bool) {
    let conn = shared.conn.clone();
    if let Err(e) = conn
        .object_server()
        .at(
            PATH,
            Server {
                shared: shared.clone(),
            },
        )
        .await
    {
        tracing::warn!(error = %e, "cannot export the notification server");
        return;
    }
    // Ownership changes arrive as NameAcquired and NameLost signals; the
    // stream is set up before the request so none is missed.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(dbus::DBUS_NAME)
        .interface(dbus::DBUS_NAME)
        .arg(0, NAME)
        .build();
    let mut ownership = match rule {
        Ok(rule) => match zbus::MessageStream::for_match_rule(rule, &conn, None).await {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::warn!(error = %e, "cannot watch the notification name");
                None
            }
        },
        Err(_) => None,
    };
    let flags = if replace {
        zbus::fdo::RequestNameFlags::REPLACE_EXISTING
            | zbus::fdo::RequestNameFlags::ALLOW_REPLACEMENT
    } else {
        zbus::fdo::RequestNameFlags::ALLOW_REPLACEMENT
    };
    match conn.request_name_with_flags(NAME, flags).await {
        Ok(
            zbus::fdo::RequestNameReply::PrimaryOwner | zbus::fdo::RequestNameReply::AlreadyOwner,
        ) => {
            *lock(&shared.serving) = Availability::Available;
        }
        Ok(_) => tracing::info!("another notification server runs; waiting in the queue"),
        Err(e) => tracing::warn!(error = %e, "cannot request the notification name"),
    }
    shared.publish();

    let timer = expiry_timer(rt, shared.clone());
    let names = async {
        if let Some(stream) = ownership.as_mut() {
            while let Some(Ok(msg)) = stream.next().await {
                let member = msg.header().member().map(|m| m.to_string());
                let serving = match member.as_deref() {
                    Some("NameAcquired") => Availability::Available,
                    Some("NameLost") => Availability::Unavailable,
                    _ => continue,
                };
                *lock(&shared.serving) = serving;
                shared.publish();
            }
        }
        std::future::pending::<()>().await;
    };
    futures_util::pin_mut!(timer, names);
    futures_util::future::select(timer, names).await;
}

async fn expiry_timer(rt: zruntime::SharedRuntime, shared: Arc<Shared>) {
    loop {
        let listener = shared.wake.listen();
        let deadline = lock(&shared.model).next_deadline();
        match deadline {
            Some(d) => {
                let sleep = rt.sleep_until(d);
                futures_util::pin_mut!(sleep, listener);
                futures_util::future::select(sleep, listener).await;
            }
            None => listener.await,
        }
        let effects = lock(&shared.model).tick(Instant::now());
        if !effects.is_empty() || deadline.is_some_and(|d| d <= Instant::now()) {
            let serving = *lock(&shared.serving);
            let snapshot = lock(&shared.model).snapshot(serving);
            shared.state.update(|s| *s = snapshot);
            shared.emit(effects).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Variant;

    fn note(app: &str, urgency: Urgency, timeout: i32) -> Notification {
        Notification {
            id: 0,
            app_name: app.into(),
            app_icon: String::new(),
            summary: "s".into(),
            body: String::new(),
            actions: vec![NotificationAction {
                key: "open".into(),
                label: "Open".into(),
            }],
            urgency,
            category: None,
            desktop_entry: None,
            image: None,
            action_icons: false,
            transient: false,
            resident: false,
            suppress_sound: false,
            sound_file: None,
            sound_name: None,
            expire_timeout: timeout,
            received: SystemTime::UNIX_EPOCH,
        }
    }

    fn cfg() -> ServerConfig {
        ServerConfig {
            max_popups: 2,
            history_limit: 2,
            ..ServerConfig::default()
        }
    }

    #[test]
    fn popups_queue_and_expire_into_history() {
        let t0 = Instant::now();
        let mut m = Model::new(cfg());
        let (a, popup, _) = m.notify(note("a", Urgency::Normal, 1000), 0, t0);
        assert!(popup);
        let (b, _, _) = m.notify(note("b", Urgency::Normal, -1), 0, t0);
        let (c, _, _) = m.notify(note("c", Urgency::Normal, 0), 0, t0);
        let s = m.snapshot(Availability::Available);
        assert_eq!(
            s.popups.iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![a, b]
        );
        assert_eq!(s.queued, 1);
        assert_eq!(m.next_deadline(), Some(t0 + Duration::from_secs(1)));

        let effects = m.tick(t0 + Duration::from_secs(1));
        assert!(effects.is_empty());
        let s = m.snapshot(Availability::Available);
        assert_eq!(
            s.popups.iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![b, c]
        );
        assert_eq!(s.history.iter().map(|n| n.id).collect::<Vec<_>>(), vec![a]);
        // c never expires, b uses the default timeout.
        assert_eq!(m.next_deadline(), Some(t0 + cfg().default_timeout));
    }

    #[test]
    fn replace_keeps_id_and_place() {
        let t0 = Instant::now();
        let mut m = Model::new(cfg());
        let (a, _, _) = m.notify(note("a", Urgency::Normal, -1), 0, t0);
        let mut n = note("a", Urgency::Normal, -1);
        n.summary = "new".into();
        let (a2, _, _) = m.notify(n, a, t0);
        assert_eq!(a, a2);
        let s = m.snapshot(Availability::Available);
        assert_eq!(s.popups.len(), 1);
        assert_eq!(s.popups[0].summary, "new");
        // Unknown replaces_id gets a fresh id.
        let (b, _, _) = m.notify(note("a", Urgency::Normal, -1), 999, t0);
        assert_ne!(b, 999);
    }

    #[test]
    fn dnd_and_app_settings() {
        let t0 = Instant::now();
        let mut m = Model::new(cfg());
        m.set_dnd(true);
        let (a, popup, _) = m.notify(note("a", Urgency::Normal, -1), 0, t0);
        assert!(!popup);
        let (_, popup, _) = m.notify(note("a", Urgency::Critical, -1), 0, t0);
        assert!(popup);
        assert_eq!(m.snapshot(Availability::Available).history[0].id, a);

        m.set_app(
            "muted",
            AppSettings {
                enabled: false,
                ..AppSettings::default()
            },
        );
        let (id, popup, effects) = m.notify(note("muted", Urgency::Normal, -1), 0, t0);
        assert!(!popup);
        assert_eq!(effects, vec![Effect::Closed(id, CloseReason::Undefined)]);
        assert!(m
            .snapshot(Availability::Available)
            .apps
            .contains_key("muted"));
    }

    #[test]
    fn transient_closes_and_history_is_limited() {
        let t0 = Instant::now();
        let mut m = Model::new(ServerConfig {
            max_popups: 1,
            history_limit: 1,
            ..ServerConfig::default()
        });
        let mut t = note("a", Urgency::Low, 10);
        t.transient = true;
        let (tid, _, _) = m.notify(t, 0, t0);
        let effects = m.tick(t0 + Duration::from_millis(10));
        assert_eq!(effects, vec![Effect::Closed(tid, CloseReason::Expired)]);

        let (x, _, _) = m.notify(note("a", Urgency::Low, 10), 0, t0);
        m.tick(t0 + Duration::from_secs(1));
        let (y, _, _) = m.notify(note("a", Urgency::Low, 10), 0, t0);
        let effects = m.tick(t0 + Duration::from_secs(2));
        assert_eq!(effects, vec![Effect::Closed(x, CloseReason::Expired)]);
        assert_eq!(m.snapshot(Availability::Available).history[0].id, y);
    }

    #[test]
    fn invoke_resident_and_close() {
        let t0 = Instant::now();
        let mut m = Model::new(cfg());
        let mut r = note("a", Urgency::Normal, 0);
        r.resident = true;
        let (rid, _, _) = m.notify(r, 0, t0);
        let (nid, _, _) = m.notify(note("a", Urgency::Normal, 0), 0, t0);
        assert_eq!(
            m.invoke(rid, "open", Some("tok".into()), t0),
            vec![Effect::Invoked(rid, "open".into(), Some("tok".into()))]
        );
        assert_eq!(
            m.invoke(nid, "open", None, t0),
            vec![
                Effect::Invoked(nid, "open".into(), None),
                Effect::Closed(nid, CloseReason::Dismissed)
            ]
        );
        assert!(m.invoke(rid, "missing", None, t0).is_empty());
        assert_eq!(
            m.close(rid, CloseReason::Closed, t0),
            vec![Effect::Closed(rid, CloseReason::Closed)]
        );
        assert!(m.close(rid, CloseReason::Closed, t0).is_empty());
    }

    #[test]
    fn hints_are_parsed() {
        let mut hints: HashMap<String, OwnedVariant> = HashMap::new();
        let mut put = |k: &str, v: Variant<'static>| {
            if let Ok(v) = OwnedVariant::try_from(v) {
                hints.insert(k.into(), v);
            }
        };
        put("urgency", Variant::from(2u8));
        put("desktop-entry", Variant::from("org.example.Mail.desktop"));
        put("transient", Variant::from(true));
        put("image-path", Variant::from("file:///tmp/a.png"));
        put("category", Variant::from("email.arrived"));
        let n = parse_notify(
            "Mail".into(),
            "mail".into(),
            "Hi".into(),
            "<b>x</b> &amp; y".into(),
            vec!["default".into(), "Open".into(), "odd".into()],
            &hints,
            -1,
        );
        assert_eq!(n.urgency, Urgency::Critical);
        assert_eq!(n.desktop_entry.as_deref(), Some("org.example.Mail"));
        assert_eq!(n.app_key(), "org.example.Mail");
        assert!(n.transient);
        assert_eq!(n.image, Some(Image::Path("/tmp/a.png".into())));
        assert_eq!(n.actions.len(), 1);
        assert_eq!(n.body_plain(), "x & y");
    }

    #[test]
    fn overlong_texts_are_cut() {
        let hints = HashMap::new();
        let n = parse_notify(
            "A".repeat(5_000),
            String::new(),
            "T".repeat(20_000),
            "ä".repeat(500_000),
            Vec::new(),
            &hints,
            -1,
        );
        assert_eq!(n.app_name.chars().count(), NAME_CHARS + 1);
        assert_eq!(n.summary.chars().count(), SUMMARY_CHARS + 1);
        assert_eq!(n.body.chars().count(), BODY_CHARS + 1);
        assert!(n.body.ends_with('…') && n.body.starts_with('ä'));
        // What fits stays as it came.
        let n = parse_notify(
            "Mail".into(),
            String::new(),
            "Hi".into(),
            "ä".repeat(BODY_CHARS),
            Vec::new(),
            &hints,
            -1,
        );
        assert_eq!((n.app_name.as_str(), n.summary.as_str()), ("Mail", "Hi"));
        assert_eq!(n.body, "ä".repeat(BODY_CHARS));
    }

    #[test]
    fn markup_stripping() {
        assert_eq!(
            strip_markup("a <i>b</i> &lt;c&gt; &#65;&#x42; & d"),
            "a b <c> AB & d"
        );
        assert_eq!(strip_markup("broken <tag"), "broken <tag");
    }
}
