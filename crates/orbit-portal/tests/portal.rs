// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The portal service on a private dbus-daemon, driven like
//! xdg-desktop-portal drives a backend, with a test frontend.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};

use orbit_portal::{
    Bus, CastInfo, DialogFrontend, DialogRequest, DialogResponse, FileSelection, FilterRule,
    ParentWindow, Reply, RequestId, RunningCast, ScreenCastSource, ScreenshotSource, Service,
    ServiceConfig, ShareTarget, BUS_NAME, PATH,
};
use zbus::{ObjectPath, OwnedVariant, Variant};

struct TestBus {
    child: Child,
    address: String,
    _dir: tempfile::TempDir,
}

impl TestBus {
    fn start() -> Option<Self> {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let spawned = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .arg(format!(
                "--address=unix:path={}",
                dir.path().join("bus").display()
            ))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("dbus-daemon not installed, skipping this bus test");
                return None;
            }
            Err(e) => panic!("dbus-daemon: {e}"),
        };
        let stdout = child.stdout.take().unwrap_or_else(|| panic!("no stdout"));
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .unwrap_or_else(|e| panic!("address: {e}"));
        Some(Self {
            child,
            address: line.trim().to_owned(),
            _dir: dir,
        })
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How the test frontend answers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Answer,
    Cancel,
    Hang,
}

#[derive(Default)]
struct Seen {
    requests: Vec<DialogRequest>,
    closed: Vec<RequestId>,
    pending: Vec<Reply<DialogResponse>>,
}

struct TestFrontend {
    mode: Mutex<Mode>,
    seen: Mutex<Seen>,
    notify: Mutex<mpsc::Sender<()>>,
}

impl DialogFrontend for TestFrontend {
    fn present(&self, request: DialogRequest, reply: Reply<DialogResponse>) {
        let mode = *self.mode.lock().unwrap_or_else(|e| e.into_inner());
        let answer = match (&request, mode) {
            (_, Mode::Cancel) => Some(DialogResponse::Cancelled),
            (_, Mode::Hang) => None,
            (DialogRequest::OpenFile { .. }, _) => Some(DialogResponse::Files(FileSelection {
                files: vec![
                    PathBuf::from("/home/u/a b.png"),
                    PathBuf::from("/home/u/c.png"),
                ],
                choices: vec![("encoding".into(), "utf8".into())],
                current_filter: None,
                writable: true,
            })),
            (DialogRequest::SaveFile { .. } | DialogRequest::SaveFiles { .. }, _) => {
                Some(DialogResponse::Files(FileSelection {
                    files: vec![PathBuf::from("/home/u/out.txt")],
                    ..Default::default()
                }))
            }
            (DialogRequest::Screenshot { .. }, _) => Some(DialogResponse::ScreenshotAllowed),
            (DialogRequest::PickColor { .. }, _) => Some(DialogResponse::Color(1.0, 0.24, 0.5)),
            (DialogRequest::Access { .. }, _) => Some(DialogResponse::Granted(vec![(
                "remember".into(),
                "true".into(),
            )])),
            (DialogRequest::Account { .. }, _) => Some(DialogResponse::AccountShared),
            (DialogRequest::ScreenCast { .. }, _) => {
                Some(DialogResponse::Share(ShareTarget::Window(7)))
            }
        };
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.requests.push(request);
        match answer {
            Some(a) => {
                let _ = reply.send(a);
            }
            None => seen.pending.push(reply),
        }
        drop(seen);
        let _ = self
            .notify
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(());
    }

    fn close(&self, id: RequestId) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.closed.push(id);
        // Drop the dialog's reply the way a UI drops a closed dialog.
        seen.pending.clear();
    }
}

struct FakeShot(PathBuf);

impl ScreenshotSource for FakeShot {
    fn take(&self) -> Result<PathBuf, String> {
        std::fs::write(&self.0, b"png").map_err(|e| e.to_string())?;
        Ok(self.0.clone())
    }
}

/// Remembers what was shared and whether it ended.
#[derive(Default)]
struct FakeCasts {
    started: Mutex<Vec<(ShareTarget, bool)>>,
    ended: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    dropped: Arc<AtomicBool>,
}

struct FakeCast(Arc<AtomicBool>);

impl RunningCast for FakeCast {
    fn info(&self) -> CastInfo {
        CastInfo {
            node: 42,
            width: 800,
            height: 600,
        }
    }
}

impl Drop for FakeCast {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl ScreenCastSource for FakeCasts {
    fn start(
        &self,
        target: &ShareTarget,
        pointer: bool,
        ended: Box<dyn FnOnce() + Send>,
    ) -> Result<Box<dyn RunningCast>, String> {
        let mut started = self.started.lock().unwrap_or_else(|e| e.into_inner());
        started.push((target.clone(), pointer));
        *self.ended.lock().unwrap_or_else(|e| e.into_inner()) = Some(ended);
        Ok(Box::new(FakeCast(Arc::clone(&self.dropped))))
    }
}

struct Setup {
    casts: Arc<FakeCasts>,
    bus: TestBus,
    _service: Service,
    frontend: Option<Arc<TestFrontend>>,
    presented: mpsc::Receiver<()>,
    settings_dir: tempfile::TempDir,
}

fn setup(with_frontend: bool) -> Option<Setup> {
    let bus = TestBus::start()?;
    let settings_dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let (tx, rx) = mpsc::channel();
    let frontend = with_frontend.then(|| {
        Arc::new(TestFrontend {
            mode: Mutex::new(Mode::Answer),
            seen: Mutex::new(Seen::default()),
            notify: Mutex::new(tx),
        })
    });
    let casts = Arc::new(FakeCasts::default());
    let service = Service::start(ServiceConfig {
        bus: Bus::Address(bus.address.clone()),
        request_name: true,
        frontend: frontend.clone().map(|f| f as Arc<dyn DialogFrontend>),
        settings_dir: Some(settings_dir.path().to_path_buf()),
        screenshot: Arc::new(FakeShot(settings_dir.path().join("shot.png"))),
        screencast: Some(Arc::clone(&casts) as Arc<dyn ScreenCastSource>),
        accounts_bus: None,
    })
    .unwrap_or_else(|e| panic!("service: {e}"));
    Some(Setup {
        casts,
        bus,
        _service: service,
        frontend,
        presented: rx,
        settings_dir,
    })
}

type Results = HashMap<String, OwnedVariant>;

fn connect(address: &str) -> zbus::Connection {
    zbus::block_on(async {
        zbus::conn::Builder::address(address)
            .build()
            .await
            .unwrap_or_else(|e| panic!("connect: {e}"))
    })
}

fn call<B>(conn: &zbus::Connection, iface: &str, method: &str, body: &B) -> (u32, Results)
where
    B: serde::Serialize + zbus::DynamicType,
{
    zbus::block_on(async {
        let reply = conn
            .call_method(Some(BUS_NAME), PATH, Some(iface), method, body)
            .await
            .unwrap_or_else(|e| panic!("{method}: {e}"));
        reply
            .body()
            .deserialize::<(u32, Results)>()
            .unwrap_or_else(|e| panic!("{method} reply: {e}"))
    })
}

fn opts(pairs: Vec<(&'static str, Variant<'static>)>) -> HashMap<&'static str, Variant<'static>> {
    pairs.into_iter().collect()
}

fn strings(v: Option<&OwnedVariant>) -> Vec<String> {
    match v.map(|v| &**v) {
        Some(Variant::Array(a)) => a
            .inner()
            .iter()
            .filter_map(|s| match s {
                Variant::Str(s) => Some(s.as_str().to_owned()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

const FC: &str = "org.freedesktop.impl.portal.FileChooser";

#[test]
fn without_frontend_every_dialog_answers_other() {
    let Some(s) = setup(false) else { return };
    let conn = connect(&s.bus.address);
    let handle = ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_1/t1")
        .unwrap_or_else(|e| panic!("{e}"));
    let (code, results) = call(
        &conn,
        FC,
        "OpenFile",
        &(handle.clone(), "org.example.App", "", "Open", opts(vec![])),
    );
    assert_eq!(code, 2);
    assert!(results.is_empty());
    let (code, _) = call(
        &conn,
        "org.freedesktop.impl.portal.Screenshot",
        "PickColor",
        &(handle.clone(), "", "", opts(vec![])),
    );
    assert_eq!(code, 2);
    // A screenshot the permission store allowed needs no dialog.
    let (code, results) = call(
        &conn,
        "org.freedesktop.impl.portal.Screenshot",
        "Screenshot",
        &(
            handle.clone(),
            "",
            "",
            opts(vec![("permission_store_checked", Variant::from(true))]),
        ),
    );
    assert_eq!(code, 0);
    let uri = results
        .get("uri")
        .map(|v| format!("{:?}", **v))
        .unwrap_or_default();
    assert!(uri.contains("shot.png"), "{uri}");
    // Interactive ones need the user.
    let (code, _) = call(
        &conn,
        "org.freedesktop.impl.portal.Screenshot",
        "Screenshot",
        &(
            handle,
            "",
            "",
            opts(vec![
                ("permission_store_checked", Variant::from(true)),
                ("interactive", Variant::from(true)),
            ]),
        ),
    );
    assert_eq!(code, 2);
}

#[test]
fn file_chooser_round_trip() {
    let Some(s) = setup(true) else { return };
    let conn = connect(&s.bus.address);
    let handle = ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_1/t2")
        .unwrap_or_else(|e| panic!("{e}"));
    let filters = vec![(
        "Images".to_owned(),
        vec![(0u32, "*.png".to_owned()), (1u32, "image/jpeg".to_owned())],
    )];
    let choices = vec![(
        "encoding".to_owned(),
        "Encoding".to_owned(),
        vec![("utf8".to_owned(), "UTF-8".to_owned())],
        "utf8".to_owned(),
    )];
    let (code, results) = call(
        &conn,
        FC,
        "OpenFile",
        &(
            handle.clone(),
            "org.example.App",
            "wayland:abc",
            "Open images",
            opts(vec![
                ("multiple", Variant::from(true)),
                ("filters", Variant::from(filters)),
                ("choices", Variant::from(choices)),
                ("current_folder", Variant::from(b"/home/u\0".to_vec())),
                ("accept_label", Variant::from("_Open")),
            ]),
        ),
    );
    assert_eq!(code, 0);
    assert_eq!(
        strings(results.get("uris")),
        ["file:///home/u/a%20b.png", "file:///home/u/c.png"]
    );
    assert!(results.contains_key("choices"));
    assert!(results.contains_key("writable"));

    let fe = s.frontend.as_ref().unwrap_or_else(|| panic!("frontend"));
    {
        let seen = fe.seen.lock().unwrap_or_else(|e| e.into_inner());
        let Some(DialogRequest::OpenFile {
            dialog,
            multiple,
            directory,
        }) = seen.requests.first()
        else {
            panic!("no OpenFile request");
        };
        assert!(*multiple && !*directory);
        assert_eq!(dialog.title, "Open images");
        assert_eq!(dialog.info.app_id, "org.example.App");
        assert_eq!(
            dialog.info.parent_window,
            ParentWindow::Wayland("abc".into())
        );
        assert_eq!(dialog.accept_label.as_deref(), Some("_Open"));
        assert_eq!(
            dialog.filters[0].rules[1],
            FilterRule::Mime("image/jpeg".into())
        );
        assert_eq!(dialog.choices[0].id, "encoding");
        assert_eq!(dialog.current_folder, Some(PathBuf::from("/home/u")));
    }

    let (code, results) = call(
        &conn,
        FC,
        "SaveFile",
        &(
            handle.clone(),
            "org.example.App",
            "",
            "Save",
            opts(vec![("current_name", Variant::from("out.txt"))]),
        ),
    );
    assert_eq!(code, 0);
    assert_eq!(strings(results.get("uris")), ["file:///home/u/out.txt"]);
    assert!(!results.contains_key("writable"));

    let (code, _) = call(
        &conn,
        FC,
        "SaveFiles",
        &(
            handle.clone(),
            "org.example.App",
            "",
            "Save all",
            opts(vec![("files", Variant::from(vec![b"a.txt\0".to_vec()]))]),
        ),
    );
    assert_eq!(code, 0);
    {
        let seen = fe.seen.lock().unwrap_or_else(|e| e.into_inner());
        let Some(DialogRequest::SaveFiles { files, .. }) = seen.requests.last() else {
            panic!("no SaveFiles request");
        };
        assert_eq!(files, &[PathBuf::from("a.txt")]);
    }

    *fe.mode.lock().unwrap_or_else(|e| e.into_inner()) = Mode::Cancel;
    let (code, results) = call(&conn, FC, "OpenFile", &(handle, "", "", "", opts(vec![])));
    assert_eq!((code, results.len()), (1, 0));
}

#[test]
fn close_ends_the_dialog() {
    let Some(s) = setup(true) else { return };
    let fe = s.frontend.clone().unwrap_or_else(|| panic!("frontend"));
    *fe.mode.lock().unwrap_or_else(|e| e.into_inner()) = Mode::Hang;
    let address = s.bus.address.clone();
    let path = "/org/freedesktop/portal/desktop/request/1_1/t3";
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let conn = connect(&address);
        let handle = ObjectPath::try_from(path).unwrap_or_else(|e| panic!("{e}"));
        let _ = tx.send(call(
            &conn,
            FC,
            "OpenFile",
            &(handle, "", "", "", opts(vec![])),
        ));
    });
    s.presented
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|e| panic!("dialog not shown: {e}"));
    assert!(
        rx.recv_timeout(Duration::from_millis(200)).is_err(),
        "answered too early"
    );
    let conn = connect(&s.bus.address);
    zbus::block_on(async {
        conn.call_method(
            Some(BUS_NAME),
            path,
            Some("org.freedesktop.impl.portal.Request"),
            "Close",
            &(),
        )
        .await
        .unwrap_or_else(|e| panic!("Close: {e}"));
    });
    let (code, _) = rx
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|e| panic!("no answer after Close: {e}"));
    assert_eq!(code, 2);
    let seen = fe.seen.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(seen.closed.len(), 1);
    drop(seen);
    // The request object is gone afterwards.
    let gone = zbus::block_on(async {
        conn.call_method(
            Some(BUS_NAME),
            path,
            Some("org.freedesktop.impl.portal.Request"),
            "Close",
            &(),
        )
        .await
    });
    assert!(gone.is_err());
}

#[test]
fn settings_read_and_change() {
    let Some(s) = setup(false) else { return };
    let conn = connect(&s.bus.address);
    const SI: &str = "org.freedesktop.impl.portal.Settings";
    let all: HashMap<String, HashMap<String, OwnedVariant>> = zbus::block_on(async {
        conn.call_method(
            Some(BUS_NAME),
            PATH,
            Some(SI),
            "ReadAll",
            &(vec!["org.freedesktop.*"],),
        )
        .await
        .unwrap_or_else(|e| panic!("ReadAll: {e}"))
        .body()
        .deserialize()
        .unwrap_or_else(|e| panic!("ReadAll body: {e}"))
    });
    assert_eq!(all.len(), 1);
    let appearance = &all["org.freedesktop.appearance"];
    assert!(matches!(&*appearance["color-scheme"], Variant::U32(1)));
    let accent = format!("{:?}", *appearance["accent-color"]);
    assert!(accent.contains("1.0"), "{accent}");
    let one: OwnedVariant = zbus::block_on(async {
        conn.call_method(
            Some(BUS_NAME),
            PATH,
            Some(SI),
            "Read",
            &("org.gnome.desktop.interface", "font-name"),
        )
        .await
        .unwrap_or_else(|e| panic!("Read: {e}"))
        .body()
        .deserialize()
        .unwrap_or_else(|e| panic!("Read body: {e}"))
    });
    assert!(format!("{:?}", *one).contains("Moritz Beat 10.5"));
    let missing = zbus::block_on(async {
        conn.call_method(Some(BUS_NAME), PATH, Some(SI), "Read", &("x.y", "z"))
            .await
    });
    let err = missing.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(
        err.contains("org.freedesktop.portal.Error.NotFound"),
        "{err}"
    );

    // Changing desktop.toml announces the changed keys.
    let changes = zbus::block_on(async {
        use futures_util::{future::Either, StreamExt};
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(SI)
            .member("SettingChanged")
            .build()
            .unwrap_or_else(|e| panic!("{e}"));
        let mut stream = zbus::MessageStream::for_match_rule(rule, &conn, None)
            .await
            .unwrap_or_else(|e| panic!("match: {e}"));
        std::fs::write(
            s.settings_dir.path().join("desktop.toml"),
            "version = 1\n[appearance]\naccent = \"#0000FF\"\nanimations = false\n",
        )
        .unwrap_or_else(|e| panic!("write: {e}"));
        let rt = zruntime::SharedRuntime::current().unwrap_or_else(|e| panic!("{e}"));
        let mut keys = Vec::new();
        while keys.len() < 3 {
            let sleep = Box::pin(rt.sleep(Duration::from_secs(10)));
            let Either::Left((Some(Ok(msg)), _)) =
                futures_util::future::select(stream.next(), sleep).await
            else {
                break;
            };
            if let Ok((ns, key, _)) = msg.body().deserialize::<(String, String, OwnedVariant)>() {
                keys.push(format!("{ns} {key}"));
            }
        }
        keys
    });
    assert!(
        changes.contains(&"org.freedesktop.appearance accent-color".to_owned()),
        "{changes:?}"
    );
    assert!(
        changes.contains(&"org.freedesktop.appearance reduced-motion".to_owned()),
        "{changes:?}"
    );
}

#[test]
fn screenshot_color_access_account() {
    let Some(s) = setup(true) else { return };
    let conn = connect(&s.bus.address);
    let handle = ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_1/t4")
        .unwrap_or_else(|e| panic!("{e}"));
    const SS: &str = "org.freedesktop.impl.portal.Screenshot";
    let (code, results) = call(
        &conn,
        SS,
        "Screenshot",
        &(
            handle.clone(),
            "org.example.App",
            "",
            opts(vec![("interactive", Variant::from(true))]),
        ),
    );
    assert_eq!(code, 0);
    assert!(results.contains_key("uri"));
    let (code, results) = call(
        &conn,
        SS,
        "PickColor",
        &(handle.clone(), "", "", opts(vec![])),
    );
    assert_eq!(code, 0);
    assert!(format!("{:?}", results.get("color").map(|v| &**v)).contains("0.24"));
    let choices = vec![(
        "remember".to_owned(),
        "Remember".to_owned(),
        Vec::<(String, String)>::new(),
        "false".to_owned(),
    )];
    let (code, results) = call(
        &conn,
        "org.freedesktop.impl.portal.Access",
        "AccessDialog",
        &(
            handle.clone(),
            "org.example.App",
            "",
            "Allow camera?",
            "The app wants the camera",
            "Body",
            opts(vec![
                ("grant_label", Variant::from("Allow")),
                ("choices", Variant::from(choices)),
            ]),
        ),
    );
    assert_eq!(code, 0);
    assert!(results.contains_key("choices"));
    let (code, results) = call(
        &conn,
        "org.freedesktop.impl.portal.Account",
        "GetUserInformation",
        &(
            handle,
            "org.example.App",
            "",
            opts(vec![("reason", Variant::from("greeting"))]),
        ),
    );
    assert_eq!(code, 0);
    assert!(results.contains_key("id") && results.contains_key("name"));
    let fe = s.frontend.as_ref().unwrap_or_else(|| panic!("frontend"));
    let seen = fe.seen.lock().unwrap_or_else(|e| e.into_inner());
    let kinds: Vec<&str> = seen
        .requests
        .iter()
        .map(|r| match r {
            DialogRequest::Screenshot {
                interactive: true, ..
            } => "screenshot",
            DialogRequest::PickColor { .. } => "color",
            DialogRequest::Access { grant_label, .. }
                if grant_label.as_deref() == Some("Allow") =>
            {
                "access"
            }
            DialogRequest::Account { reason, .. } if reason.as_deref() == Some("greeting") => {
                "account"
            }
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["screenshot", "color", "access", "account"]);
}

#[test]
fn a_window_is_shared_until_the_session_ends() {
    let Some(s) = setup(true) else {
        eprintln!("dbus-daemon not found, skipped");
        return;
    };
    let conn = connect(&s.bus.address);
    let iface = "org.freedesktop.impl.portal.ScreenCast";
    zbus::block_on(conn.request_name("org.freedesktop.portal.Desktop"))
        .unwrap_or_else(|e| panic!("{e}"));
    let other = connect(&s.bus.address);
    let path = |p: &str| ObjectPath::try_from(p.to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let request = path("/org/freedesktop/portal/desktop/request/t/1");
    let session = path("/org/freedesktop/portal/desktop/session/t/s");
    let none = opts(Vec::new());
    let app = "org.example.Meeting";

    let source_types: u32 = zbus::block_on(async {
        let proxy = zbus::Proxy::new(&conn, BUS_NAME, PATH, iface)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        proxy
            .get_property("AvailableSourceTypes")
            .await
            .unwrap_or_else(|e| panic!("{e}"))
    });
    assert_eq!(source_types, 3);

    // Without a session nothing is shared.
    let (code, _) = call(&conn, iface, "Start", &(&request, &session, app, "", &none));
    assert_eq!(code, 2);

    let (code, _) = call(
        &conn,
        iface,
        "CreateSession",
        &(&request, &session, app, &none),
    );
    assert_eq!(code, 0);
    assert_eq!(
        call(
            &conn,
            iface,
            "CreateSession",
            &(&request, &session, app, &none)
        )
        .0,
        2
    );
    assert_eq!(
        call(&conn, iface, "Start", &(&request, &session, app, "", &none)).0,
        2
    );
    assert_eq!(
        call(
            &other,
            iface,
            "SelectSources",
            &(&request, &session, app, &none)
        )
        .0,
        2
    );
    assert_eq!(
        call(
            &conn,
            iface,
            "SelectSources",
            &(&request, &session, "org.example.Other", &none)
        )
        .0,
        2
    );
    let wish = opts(vec![
        ("types", Variant::from(3u32)),
        ("cursor_mode", Variant::from(2u32)),
    ]);
    let (code, _) = call(
        &conn,
        iface,
        "SelectSources",
        &(&request, &session, app, &wish),
    );
    assert_eq!(code, 0);
    assert_eq!(
        call(
            &other,
            iface,
            "Start",
            &(&request, &session, app, "", &none)
        )
        .0,
        2
    );
    assert_eq!(
        call(
            &conn,
            iface,
            "Start",
            &(&request, &session, "org.example.Other", "", &none)
        )
        .0,
        2
    );
    let (code, results) = call(&conn, iface, "Start", &(&request, &session, app, "", &none));
    assert_eq!(code, 0);
    let streams = results
        .get("streams")
        .and_then(|v| Vec::<(u32, Results)>::try_from(v.clone()).ok())
        .unwrap_or_else(|| panic!("{results:?}"));
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0].0, 42);
    assert!(streams[0].1.contains_key("size") && streams[0].1.contains_key("source_type"));
    assert_eq!(
        *s.casts.started.lock().unwrap_or_else(|e| e.into_inner()),
        [(ShareTarget::Window(7), true)]
    );
    assert_eq!(
        call(&conn, iface, "Start", &(&request, &session, app, "", &none)).0,
        2
    );
    zbus::block_on(other.call_method(
        Some(BUS_NAME),
        session.as_str(),
        Some("org.freedesktop.impl.portal.Session"),
        "Close",
        &(),
    ))
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(!s.casts.dropped.load(Ordering::SeqCst));

    zbus::block_on(async {
        conn.call_method(
            Some(BUS_NAME),
            session.as_str(),
            Some("org.freedesktop.impl.portal.Session"),
            "Close",
            &(),
        )
        .await
        .unwrap_or_else(|e| panic!("Close: {e}"));
    });
    assert!(s.casts.dropped.load(Ordering::SeqCst), "stream still runs");
}

#[test]
fn sharing_stops_when_the_portal_disconnects() {
    let Some(s) = setup(true) else { return };
    let conn = connect(&s.bus.address);
    let iface = "org.freedesktop.impl.portal.ScreenCast";
    let request = ObjectPath::try_from("/org/freedesktop/portal/desktop/request/t/1")
        .unwrap_or_else(|e| panic!("{e}"));
    let session = ObjectPath::try_from("/org/freedesktop/portal/desktop/session/t/s")
        .unwrap_or_else(|e| panic!("{e}"));
    let app = "org.example.Meeting";
    let options = opts(vec![("types", Variant::from(3u32))]);
    let args = (&request, &session, app, &options);
    assert_eq!(call(&conn, iface, "CreateSession", &args).0, 2);
    zbus::block_on(conn.request_name("org.freedesktop.portal.Desktop"))
        .unwrap_or_else(|e| panic!("{e}"));
    for method in ["CreateSession", "SelectSources"] {
        assert_eq!(call(&conn, iface, method, &args).0, 0);
    }
    assert_eq!(
        call(
            &conn,
            iface,
            "Start",
            &(&request, &session, app, "", &options)
        )
        .0,
        0
    );
    assert!(!s.casts.dropped.load(Ordering::SeqCst));
    drop(conn);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !s.casts.dropped.load(Ordering::SeqCst) {
        assert!(std::time::Instant::now() < deadline, "stream still runs");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn secret_rejects_self_asserted_app_id() {
    let Some(s) = setup(false) else { return };
    let conn = connect(&s.bus.address);
    let handle = ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_1/key")
        .unwrap_or_else(|e| panic!("{e}"));
    let (a, b) = std::os::unix::net::UnixStream::pair().unwrap_or_else(|e| panic!("{e}"));
    let fd = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(a));
    let (code, results) = call(
        &conn,
        "org.freedesktop.impl.portal.Secret",
        "RetrieveSecret",
        &(handle, "org.example.App", fd, opts(vec![])),
    );
    assert_eq!(code, 2);
    assert!(results.is_empty());
    b.set_nonblocking(true).unwrap_or_else(|e| panic!("{e}"));
    assert!(!matches!(
        std::io::Read::read(&mut &b, &mut [0u8; 1]),
        Ok(1)
    ));
}
