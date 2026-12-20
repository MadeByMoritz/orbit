// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The D-Bus service: the portal interfaces at
//! `/org/freedesktop/portal/desktop`, one `Request` object per open dialog,
//! and the settings watcher.

use std::{
    collections::HashMap,
    os::fd::AsFd,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
};

use zbus::{interface, Connection, ObjectServer, OwnedObjectPath, OwnedVariant};

use crate::{
    file_chooser,
    frontend::{
        DialogFrontend, DialogRequest, DialogResponse, ParentWindow, RequestId, RequestInfo,
        UserInfo,
    },
    oneshot::{self, Canceller},
    screencast::{Casts, ScreenCast, ScreenCastSource},
    screenshot::ScreenshotSource,
    settings::{self, SettingsTable},
    values::{bool_of, opt, put, str_of, Options, Results},
};

/// Well-known name of the backend.
pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.pinkstaros";
/// Object path of all interfaces.
pub const PATH: &str = "/org/freedesktop/portal/desktop";

pub(crate) const SUCCESS: u32 = 0;
pub(crate) const CANCELLED: u32 = 1;
pub(crate) const OTHER: u32 = 2;

/// Which bus to serve on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bus {
    /// The user's session bus.
    Session,
    /// The system bus (only for the account picture lookup).
    System,
    /// An explicit address (tests with a private bus).
    Address(String),
}

/// What [`Service::start`] sets up.
pub struct ServiceConfig {
    /// Bus to serve on.
    pub bus: Bus,
    /// Take the well-known name [`BUS_NAME`].
    pub request_name: bool,
    /// Shows the dialogs; `None` answers every dialog with code 2.
    pub frontend: Option<Arc<dyn DialogFrontend>>,
    /// Folder of `desktop.toml`; `None` for the user's settings folder.
    pub settings_dir: Option<PathBuf>,
    /// Takes screenshots.
    pub screenshot: Arc<dyn ScreenshotSource>,
    /// Shares screens and windows; `None` offers no such sources.
    pub screencast: Option<Arc<dyn ScreenCastSource>>,
    /// Bus with AccountsService for the account picture; `None` skips it.
    pub accounts_bus: Option<Bus>,
}

pub(crate) struct Core {
    frontend: Option<Arc<dyn DialogFrontend>>,
    next_id: AtomicU64,
    settings: Mutex<SettingsTable>,
    screenshot: Arc<dyn ScreenshotSource>,
    pub(crate) casts: Casts,
    accounts_bus: Option<Bus>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn connect(bus: &Bus) -> zbus::Result<Connection> {
    match bus {
        Bus::Session => zbus::conn::Builder::session().build().await,
        Bus::System => zbus::conn::Builder::system().build().await,
        Bus::Address(a) => zbus::conn::Builder::address(a.as_str()).build().await,
    }
}

impl Core {
    pub(crate) fn info(&self, app_id: String, parent_window: &str, modal: bool) -> RequestInfo {
        RequestInfo {
            id: RequestId(self.next_id.fetch_add(1, Ordering::Relaxed)),
            app_id,
            parent_window: ParentWindow::parse(parent_window),
            modal,
        }
    }

    /// Shows a dialog and waits for its answer. `None` means response 2:
    /// no frontend, the frontend gave up, or the request was closed.
    pub(crate) async fn ask(
        &self,
        server: &ObjectServer,
        handle: &OwnedObjectPath,
        request: DialogRequest,
    ) -> Option<DialogResponse> {
        let frontend = self.frontend.clone()?;
        let id = request.info().id;
        let (reply, answer) = oneshot::channel();
        let object = RequestObject {
            id,
            canceller: answer.canceller(),
            frontend: frontend.clone(),
        };
        let registered = match server.at(handle.as_ref(), object).await {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!(error = %e, handle = %handle.as_str(), "cannot export the request object");
                false
            }
        };
        frontend.present(request, reply);
        let response = answer.recv().await;
        if registered {
            let _ = server.remove::<RequestObject, _>(handle.as_ref()).await;
        }
        response
    }
}

/// `org.freedesktop.impl.portal.Request` while a dialog is open.
struct RequestObject {
    id: RequestId,
    canceller: Canceller,
    frontend: Arc<dyn DialogFrontend>,
}

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl RequestObject {
    fn close(&self) {
        tracing::debug!(id = self.id.0, "request closed by the application");
        self.canceller.cancel();
        self.frontend.close(self.id);
    }
}

pub(crate) fn empty() -> (u32, Results) {
    (OTHER, Results::new())
}

fn files_response(r: Option<DialogResponse>, with_writable: bool) -> (u32, Results) {
    match r {
        Some(DialogResponse::Files(sel)) => (SUCCESS, file_chooser::results(&sel, with_writable)),
        Some(DialogResponse::Cancelled) => (CANCELLED, Results::new()),
        Some(other) => {
            tracing::warn!(
                ?other,
                "frontend answered a file dialog with the wrong kind"
            );
            empty()
        }
        None => empty(),
    }
}

struct FileChooser {
    core: Arc<Core>,
}

#[interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooser {
    #[zbus(out_args("response", "results"))]
    async fn open_file(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: Options,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let info = self
            .core
            .info(app_id, &parent_window, file_chooser::modal(&options));
        let request = DialogRequest::OpenFile {
            dialog: file_chooser::parse_dialog(info, title, &options),
            multiple: file_chooser::flag(&options, "multiple"),
            directory: file_chooser::flag(&options, "directory"),
        };
        files_response(self.core.ask(server, &handle, request).await, true)
    }

    #[zbus(out_args("response", "results"))]
    async fn save_file(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: Options,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let info = self
            .core
            .info(app_id, &parent_window, file_chooser::modal(&options));
        let request = DialogRequest::SaveFile {
            dialog: file_chooser::parse_dialog(info, title, &options),
            current_name: file_chooser::current_name(&options),
            current_file: file_chooser::current_file(&options),
        };
        files_response(self.core.ask(server, &handle, request).await, false)
    }

    #[zbus(out_args("response", "results"))]
    async fn save_files(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: Options,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let info = self
            .core
            .info(app_id, &parent_window, file_chooser::modal(&options));
        let request = DialogRequest::SaveFiles {
            dialog: file_chooser::parse_dialog(info, title, &options),
            files: file_chooser::files(&options),
        };
        files_response(self.core.ask(server, &handle, request).await, false)
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.portal.Error")]
enum PortalError {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotFound(String),
}

struct Settings {
    core: Arc<Core>,
}

#[interface(name = "org.freedesktop.impl.portal.Settings")]
impl Settings {
    #[zbus(out_args("value"))]
    fn read_all(&self, namespaces: Vec<String>) -> HashMap<String, HashMap<String, OwnedVariant>> {
        let table = lock(&self.core.settings);
        let mut out = HashMap::new();
        for (ns, keys) in table.iter() {
            let wanted =
                namespaces.is_empty() || namespaces.iter().any(|p| settings::matches(p, ns));
            if !wanted {
                continue;
            }
            let values = keys
                .iter()
                .filter_map(|(k, v)| Some(((*k).to_owned(), v.to_variant()?)))
                .collect();
            out.insert((*ns).to_owned(), values);
        }
        out
    }

    #[zbus(out_args("value"))]
    fn read(&self, namespace: String, key: String) -> Result<OwnedVariant, PortalError> {
        let table = lock(&self.core.settings);
        table
            .get(namespace.as_str())
            .and_then(|k| k.get(key.as_str()))
            .and_then(settings::SettingValue::to_variant)
            .ok_or_else(|| PortalError::NotFound(format!("{namespace} {key}")))
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        2
    }
}

struct Screenshot {
    core: Arc<Core>,
}

#[interface(name = "org.freedesktop.impl.portal.Screenshot")]
impl Screenshot {
    #[zbus(out_args("response", "results"))]
    async fn screenshot(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        options: Options,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let interactive = opt(&options, "interactive")
            .and_then(bool_of)
            .unwrap_or(false);
        let checked = opt(&options, "permission_store_checked")
            .and_then(bool_of)
            .unwrap_or(false);
        // Without a permission recorded by the portal frontend, or when the
        // application asks for options, the user decides.
        if interactive || !checked {
            let modal = opt(&options, "modal").and_then(bool_of).unwrap_or(true);
            let info = self.core.info(app_id, &parent_window, modal);
            match self
                .core
                .ask(
                    server,
                    &handle,
                    DialogRequest::Screenshot { info, interactive },
                )
                .await
            {
                Some(DialogResponse::ScreenshotAllowed) => {}
                Some(DialogResponse::Cancelled) => return (CANCELLED, Results::new()),
                _ => return empty(),
            }
        }
        let source = self.core.screenshot.clone();
        let (reply, answer) = oneshot::channel();
        let spawned = thread::Builder::new()
            .name("portal-screenshot".into())
            .spawn(move || {
                let _ = reply.send(source.take());
            });
        if spawned.is_err() {
            return empty();
        }
        match answer.recv().await {
            Some(Ok(path)) => {
                let mut r = Results::new();
                put(&mut r, "uri", file_chooser::file_uri(&path));
                (SUCCESS, r)
            }
            Some(Err(e)) => {
                tracing::warn!(error = %e, "screenshot failed");
                empty()
            }
            None => empty(),
        }
    }

    #[zbus(out_args("response", "results"))]
    async fn pick_color(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        _options: Options,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let info = self.core.info(app_id, &parent_window, true);
        match self
            .core
            .ask(server, &handle, DialogRequest::PickColor { info })
            .await
        {
            Some(DialogResponse::Color(r, g, b)) => {
                let mut res = Results::new();
                put(
                    &mut res,
                    "color",
                    (r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)),
                );
                (SUCCESS, res)
            }
            Some(DialogResponse::Cancelled) => (CANCELLED, Results::new()),
            _ => empty(),
        }
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        2
    }
}

struct Access {
    core: Arc<Core>,
}

#[interface(name = "org.freedesktop.impl.portal.Access")]
impl Access {
    #[allow(clippy::too_many_arguments)]
    #[zbus(out_args("response", "results"))]
    async fn access_dialog(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        subtitle: String,
        body: String,
        options: Options,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let modal = opt(&options, "modal").and_then(bool_of).unwrap_or(true);
        let info = self.core.info(app_id, &parent_window, modal);
        let text = |k: &str| opt(&options, k).and_then(str_of).filter(|s| !s.is_empty());
        let dialog = file_chooser::parse_dialog(info.clone(), String::new(), &options);
        let request = DialogRequest::Access {
            info,
            title,
            subtitle,
            body,
            deny_label: text("deny_label"),
            grant_label: text("grant_label"),
            icon: text("icon"),
            choices: dialog.choices,
        };
        match self.core.ask(server, &handle, request).await {
            Some(DialogResponse::Granted(choices)) => {
                let mut r = Results::new();
                if !choices.is_empty() {
                    put(&mut r, "choices", choices);
                }
                (SUCCESS, r)
            }
            Some(DialogResponse::Cancelled) => (CANCELLED, Results::new()),
            _ => empty(),
        }
    }
}

struct Account {
    core: Arc<Core>,
}

/// The current user from the password database, with the picture from
/// AccountsService when it answers.
async fn current_user(accounts_bus: Option<&Bus>) -> UserInfo {
    let uid = rustix::process::getuid().as_raw();
    let passwd = orbit_auth::users::all_passwd()
        .into_iter()
        .find(|p| p.uid == uid);
    let Some(p) = passwd else {
        return UserInfo::default();
    };
    let mut user = UserInfo {
        id: p.name.clone(),
        name: p.real_name().to_owned(),
        image: String::new(),
    };
    if let Some(bus) = accounts_bus {
        if let Some(icon) = account_icon(bus, &p.name).await {
            user.image = file_chooser::file_uri(&icon);
        }
    }
    user
}

async fn account_icon(bus: &Bus, name: &str) -> Option<PathBuf> {
    let conn = connect(bus).await.ok()?;
    let reply = conn
        .call_method(
            Some("org.freedesktop.Accounts"),
            "/org/freedesktop/Accounts",
            Some("org.freedesktop.Accounts"),
            "FindUserByName",
            &(name,),
        )
        .await
        .ok()?;
    let path: OwnedObjectPath = reply.body().deserialize().ok()?;
    let reply = conn
        .call_method(
            Some("org.freedesktop.Accounts"),
            path.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.Accounts.User", "IconFile"),
        )
        .await
        .ok()?;
    let v: OwnedVariant = reply.body().deserialize().ok()?;
    let icon = PathBuf::from(str_of(&v)?);
    icon.is_file().then_some(icon)
}

#[interface(name = "org.freedesktop.impl.portal.Account")]
impl Account {
    #[zbus(out_args("response", "results"))]
    async fn get_user_information(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        window: String,
        options: Options,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let info = self.core.info(app_id, &window, true);
        let user = current_user(self.core.accounts_bus.as_ref()).await;
        let reason = opt(&options, "reason")
            .and_then(str_of)
            .filter(|s| !s.is_empty());
        let request = DialogRequest::Account {
            info,
            reason,
            user: user.clone(),
        };
        match self.core.ask(server, &handle, request).await {
            Some(DialogResponse::AccountShared) => {
                let mut r = Results::new();
                put(&mut r, "id", user.id);
                put(&mut r, "name", user.name);
                put(&mut r, "image", user.image);
                (SUCCESS, r)
            }
            Some(DialogResponse::Cancelled) => (CANCELLED, Results::new()),
            _ => empty(),
        }
    }
}

fn load_table(dir: &std::path::Path) -> settings::SettingsTable {
    let desktop = orbit_settings::Store::new(dir)
        .load::<orbit_settings::DesktopSettings>()
        .value;
    let compositor = std::fs::read_to_string(dir.join(COMPOSITOR.file_name)).unwrap_or_default();
    settings::table(&desktop, settings::cursor_size(&compositor))
}

/// The file of the compositor, which holds the size of the pointer.
const COMPOSITOR: orbit_settings::Schema = orbit_settings::Schema {
    file_name: "compositor.toml",
    migrations: &[],
};

/// Reads the settings again on every change and announces what differs.
async fn watch_settings(conn: Connection, core: Arc<Core>, dir: PathBuf) {
    let schema = <orbit_settings::DesktopSettings as orbit_settings::SettingsFile>::SCHEMA;
    let mut watcher = match orbit_settings::Watcher::new(&dir, &[schema, COMPOSITOR]) {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(error = %e, "settings are not watched");
            return;
        }
    };
    let Ok(rt) = zruntime::SharedRuntime::current() else {
        return;
    };
    let fd = match watcher.as_fd().try_clone_to_owned() {
        Ok(fd) => fd,
        Err(e) => {
            tracing::warn!(error = %e, "settings are not watched");
            return;
        }
    };
    let io = match zruntime::AsyncIo::new(&rt, fd) {
        Ok(io) => io,
        Err(e) => {
            tracing::warn!(error = %e, "settings are not watched");
            return;
        }
    };
    loop {
        if io.readable().await.is_err() {
            return;
        }
        if watcher.dispatch().is_empty() {
            continue;
        }
        let new = load_table(&dir);
        let changed = {
            let mut table = lock(&core.settings);
            let c = settings::changes(&table, &new);
            *table = new;
            c
        };
        for (ns, key, value) in changed {
            let Some(v) = value.to_variant() else {
                continue;
            };
            if let Err(e) = conn
                .emit_signal(
                    None::<&str>,
                    PATH,
                    "org.freedesktop.impl.portal.Settings",
                    "SettingChanged",
                    &(ns, key, v),
                )
                .await
            {
                tracing::debug!(error = %e, "SettingChanged not sent");
            }
        }
    }
}

/// The running service; dropping it stops the thread and closes the
/// connection.
pub struct Service {
    stop: Arc<zruntime::Event>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Service {
    /// Connects, exports all interfaces and (if configured) takes the bus
    /// name. Returns once the service answers calls.
    pub fn start(config: ServiceConfig) -> std::io::Result<Self> {
        let settings_dir = config
            .settings_dir
            .clone()
            .unwrap_or_else(|| orbit_settings::Store::from_env().dir().to_path_buf());
        let core = Arc::new(Core {
            frontend: config.frontend.clone(),
            next_id: AtomicU64::new(1),
            settings: Mutex::new(load_table(&settings_dir)),
            screenshot: config.screenshot.clone(),
            casts: Casts::new(config.screencast.clone()),
            accounts_bus: config.accounts_bus.clone(),
        });
        let stop = Arc::new(zruntime::Event::new());
        let thread_stop = stop.clone();
        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        let bus = config.bus.clone();
        let request_name = config.request_name;
        let thread = thread::Builder::new()
            .name("orbit-portal".into())
            .spawn(move || {
                zruntime::block_on(async move {
                    let listener = thread_stop.listen();
                    let setup = async {
                        let conn = connect(&bus).await?;
                        let changes = crate::screencast::owner_changes(&conn).await?;
                        let server = conn.object_server();
                        server.at(PATH, FileChooser { core: core.clone() }).await?;
                        server.at(PATH, crate::secret::Secret).await?;
                        server.at(PATH, Settings { core: core.clone() }).await?;
                        server.at(PATH, Screenshot { core: core.clone() }).await?;
                        server.at(PATH, ScreenCast { core: core.clone() }).await?;
                        server.at(PATH, Access { core: core.clone() }).await?;
                        server.at(PATH, Account { core: core.clone() }).await?;
                        if request_name {
                            conn.request_name(BUS_NAME).await?;
                        }
                        Ok::<_, zbus::Error>((conn, changes))
                    };
                    let (conn, changes) = match setup.await {
                        Ok(c) => c,
                        Err(e) => {
                            let _ = tx.send(Err(e.to_string()));
                            return;
                        }
                    };
                    let owner_watch = zruntime::SharedRuntime::current().map(|rt| {
                        rt.spawn(
                            "portal-owner",
                            crate::screencast::watch_owner(conn.clone(), core.clone(), changes),
                        )
                    });
                    let watch = zruntime::SharedRuntime::current().map(|rt| {
                        rt.spawn(
                            "portal-settings",
                            watch_settings(conn.clone(), core.clone(), settings_dir),
                        )
                    });
                    let _ = tx.send(Ok(()));
                    listener.await;
                    drop(watch);
                    drop(owner_watch);
                    drop(conn);
                });
            })?;
        match rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(std::io::Error::other(e))
            }
            Err(_) => Err(std::io::Error::other("portal thread ended early")),
        }
    }

    /// Blocks until the service stops (it never does on its own).
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop.notify(usize::MAX);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::array;

    #[test]
    fn response_mapping() {
        assert_eq!(files_response(None, true).0, OTHER);
        assert_eq!(
            files_response(Some(DialogResponse::Cancelled), true).0,
            CANCELLED
        );
        assert_eq!(
            files_response(Some(DialogResponse::AccountShared), true).0,
            OTHER
        );
        let (code, r) = files_response(
            Some(DialogResponse::Files(crate::frontend::FileSelection {
                files: vec![PathBuf::from("/a")],
                ..Default::default()
            })),
            false,
        );
        assert_eq!(code, SUCCESS);
        let uris: Vec<String> = r
            .get("uris")
            .map(|v| array(v).iter().filter_map(str_of).collect())
            .unwrap_or_default();
        assert_eq!(uris, ["file:///a"]);
    }
}
