// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The old service is contacted only from the system keyrings page.
//! Listings never load secret values. Resolve and recheck a single selection.
use crate::{
    provider::Metadata,
    vault::{Entry, Error, Result},
};
use futures_util::StreamExt;
use std::collections::HashMap;
use zbus::{Connection, OwnedObjectPath as Path, OwnedVariant, Proxy};
const BUS: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const ITEM: &str = "org.freedesktop.Secret.Item";
pub struct Ring {
    pub name: String,
    pub locked: bool,
    pub path: Path,
    pub items: Vec<Item>,
    pub missing: usize,
}
#[derive(Clone, PartialEq)]
pub struct Item {
    pub label: String,
    pub app: Option<String>,
    pub locked: bool,
    path: Path,
    owner: String,
    modified: u64,
    attrs: HashMap<String, String>,
}
fn changed() -> zbus::Error {
    zbus::Error::Failure("Object changed".into())
}
async fn prompt(c: &Connection, owner: &str, p: Path) -> zbus::Result<()> {
    if p.as_str() == "/" {
        return Ok(());
    }
    let proxy = Proxy::new(c, owner, p, "org.freedesktop.Secret.Prompt").await?;
    let mut signals = proxy.receive_signal("Completed").await?;
    let _: () = proxy.call("Prompt", &("",)).await?;
    let msg = signals.next().await.ok_or_else(changed)?;
    let (cancel, _): (bool, OwnedVariant) = msg.body().deserialize()?;
    if cancel {
        return Err(changed());
    }
    Ok(())
}
async fn owner(c: &Connection) -> zbus::Result<String> {
    let bus = Proxy::new(
        c,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await?;
    bus.call("GetNameOwner", &(BUS,)).await
}
async fn describe(c: &Connection, owner: &str, path: Path) -> zbus::Result<Item> {
    let p = Proxy::new(c, owner, path.clone(), ITEM).await?;
    let label = p.get_property("Label").await?;
    let locked = p.get_property("Locked").await?;
    let modified = p.get_property("Modified").await?;
    let attrs: HashMap<String, String> = p.get_property("Attributes").await?;
    let app = ["application", "app_id", "xdg:application"]
        .iter()
        .find_map(|k| attrs.get(*k).cloned());
    Ok(Item {
        label,
        locked,
        modified,
        attrs,
        app,
        path,
        owner: owner.to_owned(),
    })
}
pub fn run(action: Option<(Path, bool)>) -> zbus::Result<Vec<Ring>> {
    zbus::block_on(async {
        let c = Connection::session().await?;
        let service = Proxy::new(&c, BUS, ROOT, "org.freedesktop.Secret.Service").await?;
        let paths: Vec<Path> = service.get_property("Collections").await?;
        let owner = owner(&c).await?;
        if let Some((path, locked)) = action {
            if !paths.contains(&path) {
                return Err(changed());
            }
            let (_, p): (Vec<Path>, Path) = service
                .call(if locked { "Unlock" } else { "Lock" }, &(vec![path],))
                .await?;
            prompt(&c, &owner, p).await?;
        }
        let mut out = vec![];
        for path in paths {
            let p = Proxy::new(
                &c,
                owner.as_str(),
                path.clone(),
                "org.freedesktop.Secret.Collection",
            )
            .await?;
            let name = p.get_property("Label").await?;
            let locked = p.get_property("Locked").await?;
            let mut items = vec![];
            let mut missing = 0;
            match p.get_property::<Vec<Path>>("Items").await {
                Ok(list) => {
                    for id in list {
                        match describe(&c, &owner, id).await {
                            Ok(item) => items.push(item),
                            Err(_) => missing += 1,
                        }
                    }
                }
                Err(_) => missing = 1,
            }
            items.sort_by(|a, b| a.label.cmp(&b.label));
            out.push(Ring {
                name,
                locked,
                path,
                items,
                missing,
            });
        }
        Ok(out)
    })
}
/// Stage a complete snapshot before adding anything to the vault.
pub fn migrate(ring: &Ring, v: &mut crate::vault::Vault) -> Result<usize> {
    if ring.locked
        || ring.missing != 0
        || ring.items.is_empty()
        || ring.items.iter().any(|e| e.locked)
    {
        return Err(Error::Changed);
    }
    let mut staged = Vec::<Entry>::new();
    for item in &ring.items {
        let mut entry = selected(item, Action::Copy)?.ok_or(Error::Changed)?;
        if v.entries.iter().chain(&staged).any(|e| {
            e.service == entry.service
                && e.value.ct_eq(entry.value.expose())
                && (e.name == entry.name || e.name.starts_with(&format!("{} (", entry.name)))
        }) {
            continue;
        }
        if v.entries.len() + staged.len() >= crate::vault::MAX
            || entry.name.chars().any(char::is_control)
            || entry.name.trim().is_empty()
        {
            return Err(Error::Invalid);
        }
        let original = entry.name.clone();
        let mut n = 2;
        while v
            .entries
            .iter()
            .chain(&staged)
            .any(|e| e.name == entry.name)
        {
            entry.name = format!("{original} ({n})");
            n += 1;
        }
        if entry.name.chars().count() > 256 {
            return Err(Error::Invalid);
        }
        staged.push(entry);
    }
    let now = run(None).map_err(|_| Error::Changed)?;
    if !now
        .iter()
        .any(|r| r.path == ring.path && !r.locked && r.missing == 0 && r.items == ring.items)
    {
        return Err(Error::Changed);
    }
    let count = staged.len();
    v.entries.extend(staged);
    Ok(count)
}
pub enum Action<'a> {
    Copy,
    Replace(&'a orbit_auth::Secret),
    Rename(&'a str),
    Delete,
}
pub fn selected(item: &Item, action: Action<'_>) -> Result<Option<Entry>> {
    if item.locked {
        return Err(Error::Changed);
    }
    zbus::block_on(async {
        let c = Connection::session().await?;
        if owner(&c).await? != item.owner
            || &describe(&c, &item.owner, item.path.clone()).await? != item
        {
            return Err(changed());
        }
        let p = Proxy::new(&c, item.owner.as_str(), item.path.clone(), ITEM).await?;
        match action {
            Action::Replace(value) => {
                let old = read_value(item).ok_or_else(changed)?;
                let meta = old.service.ok_or_else(changed)?;
                if !meta.mime.starts_with("text/")
                    || old.value.expose_str().is_none()
                    || owner(&c).await? != item.owner
                {
                    return Err(changed());
                }
                replace(item, value, &meta.mime).ok_or_else(changed)?;
            }
            Action::Rename(name) => {
                p.set_property("Label", name).await.map_err(|_| changed())?;
            }
            Action::Delete => {
                let prompt_path: Path = p.call("Delete", &()).await?;
                prompt(&c, &item.owner, prompt_path).await?;
            }
            Action::Copy => {
                let entry = read_value(item).ok_or_else(changed)?;
                if owner(&c).await? != item.owner
                    || &describe(&c, &item.owner, item.path.clone()).await? != item
                {
                    return Err(changed());
                }
                return Ok(Some(entry));
            }
        }
        Ok(None)
    })
    .map_err(|_| Error::Changed)
}
use std::ffi::{c_void, CStr, CString};
type Ptr = *mut c_void;
#[link(name = "libsecret-1.so.0", kind = "dylib", modifiers = "+verbatim")]
unsafe extern "C" {
    fn secret_item_new_for_dbus_path_sync(
        service: Ptr,
        path: *const libc::c_char,
        flags: i32,
        cancel: Ptr,
        error: Ptr,
    ) -> Ptr;
    fn secret_item_set_secret_sync(item: Ptr, value: Ptr, cancel: Ptr, error: Ptr) -> i32;
    fn secret_value_new(bytes: *const u8, len: isize, mime: *const libc::c_char) -> Ptr;
    fn secret_service_get_sync(flags: i32, cancel: Ptr, error: Ptr) -> Ptr;
    fn secret_service_get_secret_for_dbus_path_sync(
        service: Ptr,
        path: *const libc::c_char,
        cancel: Ptr,
        error: Ptr,
    ) -> Ptr;
    fn secret_value_get(value: Ptr, len: *mut usize) -> *const u8;
    fn secret_value_get_content_type(value: Ptr) -> *const libc::c_char;
    fn secret_value_unref(value: Ptr);
}
#[link(name = "libgobject-2.0.so.0", kind = "dylib", modifiers = "+verbatim")]
unsafe extern "C" {
    fn g_object_unref(object: Ptr);
}
fn replace(item: &Item, value: &orbit_auth::Secret, mime: &str) -> Option<()> {
    let path = CString::new(item.path.as_str()).ok()?;
    let mime = CString::new(mime).ok()?;
    let null = std::ptr::null_mut();
    // SAFETY: strings and bytes remain live through these synchronous calls.
    // Each successfully allocated object is unreferenced once.
    unsafe {
        let service = secret_service_get_sync(0, null, null);
        if service.is_null() {
            return None;
        }
        let obj = secret_item_new_for_dbus_path_sync(service, path.as_ptr(), 0, null, null);
        g_object_unref(service);
        if obj.is_null() {
            return None;
        }
        let v = secret_value_new(value.expose().as_ptr(), value.len() as isize, mime.as_ptr());
        if v.is_null() {
            g_object_unref(obj);
            return None;
        }
        let ok = secret_item_set_secret_sync(obj, v, null, null);
        secret_value_unref(v);
        g_object_unref(obj);
        (ok != 0).then_some(())
    }
}
fn read_value(item: &Item) -> Option<Entry> {
    let path = CString::new(item.path.as_str()).ok()?;
    let null = std::ptr::null_mut();
    // SAFETY: libsecret owns both returned buffers up to secret_value_unref.
    // The NUL-terminated object path is live throughout the synchronous call.
    unsafe {
        let service = secret_service_get_sync(0, null, null);
        if service.is_null() {
            return None;
        }
        let v = secret_service_get_secret_for_dbus_path_sync(service, path.as_ptr(), null, null);
        g_object_unref(service);
        if v.is_null() {
            return None;
        }
        let mut n = 0;
        let ptr = secret_value_get(v, &mut n);
        let mime = secret_value_get_content_type(v);
        let result = if ptr.is_null()
            || mime.is_null()
            || n == 0
            || n > orbit_auth::secret::MAX_SECRET_LEN
        {
            None
        } else {
            Some(Entry {
                name: item.label.clone(),
                program: None,
                automatic: None,
                value: orbit_auth::Secret::from_bytes(std::slice::from_raw_parts(ptr, n)),
                service: Some(Metadata {
                    portal: None,
                    attrs: item.attrs.clone(),
                    mime: CStr::from_ptr(mime).to_string_lossy().into_owned(),
                }),
            })
        };
        secret_value_unref(v);
        result
    }
}
#[cfg(test)]
#[test]
#[ignore = "requires an isolated dbus-run-session with a disposable keyring"]
#[allow(clippy::unwrap_used)]
fn isolated_keyring() {
    // Refuse to operate on an ordinary session bus or non-test keyring.
    let marker = std::env::var("KRYORBIT_DISPOSABLE_BUS").unwrap();
    assert_eq!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), marker);
    let list = run(None).unwrap();
    let login = list
        .iter()
        .find(|r| r.path.as_str() == "/org/freedesktop/secrets/collection/login")
        .unwrap();
    assert!(!login.locked);
    zbus::block_on(async {
        use zbus::Variant;
        let c = Connection::session().await.unwrap();
        let svc = Proxy::new(&c, BUS, ROOT, "org.freedesktop.Secret.Service")
            .await
            .unwrap();
        let (_, session): (OwnedVariant, Path) = svc
            .call("OpenSession", &("plain", Variant::from("")))
            .await
            .unwrap();
        let collection = Proxy::new(
            &c,
            BUS,
            login.path.clone(),
            "org.freedesktop.Secret.Collection",
        )
        .await
        .unwrap();
        let attrs = HashMap::from([("application".to_string(), "sample".to_string())]);
        let props = HashMap::from([
            (
                "org.freedesktop.Secret.Item.Label",
                Variant::from("Fixture"),
            ),
            (
                "org.freedesktop.Secret.Item.Attributes",
                Variant::from(attrs),
            ),
        ]);
        let _: (Path, Path) = collection
            .call(
                "CreateItem",
                &(
                    props,
                    (
                        session,
                        Vec::<u8>::new(),
                        b"test-value".to_vec(),
                        "text/plain",
                    ),
                    false,
                ),
            )
            .await
            .unwrap();
    });
    let lookup = || {
        run(None)
            .unwrap()
            .into_iter()
            .flat_map(|r| r.items)
            .find(|i| i.app.as_deref() == Some("sample"))
    };
    let snapshot = run(None).unwrap();
    let source = snapshot.iter().find(|r| r.path == login.path).unwrap();
    let mut vault = crate::vault::Vault::default();
    assert_eq!(migrate(source, &mut vault).unwrap(), 1);
    assert_eq!(migrate(source, &mut vault).unwrap(), 0);
    assert!(vault.entries[0].program.is_none());
    assert!(vault.entries[0].value.ct_eq(b"test-value"));
    let item = lookup().unwrap();
    assert!(selected(&item, Action::Copy)
        .unwrap()
        .unwrap()
        .value
        .ct_eq(b"test-value"));
    selected(&item, Action::Rename("Changed")).unwrap();
    assert!(selected(&item, Action::Delete).is_err());
    let mut untouched = crate::vault::Vault::default();
    assert!(migrate(source, &mut untouched).is_err());
    assert!(untouched.entries.is_empty());
    let updated = lookup().unwrap();
    assert_eq!(updated.label, "Changed");
    selected(
        &updated,
        Action::Replace(&orbit_auth::Secret::from("updated")),
    )
    .unwrap();
    let updated = lookup().unwrap();
    assert!(selected(&updated, Action::Copy)
        .unwrap()
        .unwrap()
        .value
        .ct_eq(b"updated"));
    selected(&updated, Action::Delete).unwrap();
    assert!(lookup().is_none());
    let result = run(Some((login.path.clone(), false))).unwrap();
    assert!(result.iter().any(|r| r.path == login.path && r.locked));
}
