// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Invented keys of the kinds real programs keep. For tests on a private bus.
#![allow(clippy::unwrap_used)]
use crate::{
    source::{Source, ROOT},
    vault::tests::entry,
};
type Key = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [u8],
);
const CHROME: &str = "chrome_libsecret_os_crypt_password_v2";
const PORTAL: &str = crate::provider::PORTAL_SCHEMA;
const BINARY: &[u8] = &[
    0, 255, 10, 13, 34, 92, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
    21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44,
    45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58,
];
pub const KEYS: &[Key] = &[
    (
        "Chrome Safe Storage",
        &[("application", "chrome"), ("xdg:schema", CHROME)],
        b"chrome-sample",
    ),
    (
        "Chromium Safe Storage",
        &[("application", "chromium"), ("xdg:schema", CHROME)],
        b"chromium-sample",
    ),
    (
        "Claude Safe Storage",
        &[("application", "Claude"), ("xdg:schema", CHROME)],
        b"claude-sample",
    ),
    (
        "Chrome Safe Storage Control",
        &[
            (
                "explanation",
                "Because of quirks in the gnome libsecret API",
            ),
            ("xdg:schema", "_chrome_dummy_schema_for_unlocking"),
        ],
        b"The meaning of life",
    ),
    (
        "Application key for com.google.Chrome",
        &[("app_id", "com.google.Chrome"), ("xdg:schema", PORTAL)],
        BINARY,
    ),
    (
        "Application key for org.chromium.Chromium",
        &[("app_id", "org.chromium.Chromium"), ("xdg:schema", PORTAL)],
        BINARY,
    ),
    (
        "Application key for com.anthropic.Claude",
        &[("app_id", "com.anthropic.Claude"), ("xdg:schema", PORTAL)],
        BINARY,
    ),
];
/// Refuses anything but the bus that dev/kryorbit/isolated.sh made.
pub fn assert_private() {
    let marker = std::env::var("KRYORBIT_DISPOSABLE_BUS").unwrap();
    assert_eq!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), marker);
}
pub fn fill_gnome_keyring() {
    assert_private();
    let source = Source::connect().unwrap();
    let rings = source.rings().unwrap();
    for (label, attrs, value) in KEYS {
        source
            .put_back(&rings, &entry(label, attrs, value))
            .unwrap();
    }
}

/// Has the running service make or find the portal key of a program.
pub fn portal_key(app: &str) -> Option<Vec<u8>> {
    assert_private();
    let (mut r, w) = std::os::unix::net::UnixStream::pair().unwrap();
    let code = zbus::block_on(async {
        let c = Connection::session().await.unwrap();
        let p = Proxy::new(
            &c,
            crate::source::BUS,
            crate::service::PORTAL,
            "org.freedesktop.impl.portal.Secret",
        )
        .await
        .unwrap();
        let handle = Path::try_from("/org/freedesktop/portal/desktop/request/1_1/t").unwrap();
        let fd = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(w));
        let options = HashMap::<&str, Variant<'_>>::new();
        let (code, _): (u32, HashMap<String, OwnedVariant>) = p
            .call("RetrieveSecret", &(handle, app, fd, options))
            .await
            .unwrap();
        code
    });
    let mut value = vec![];
    std::io::Read::read_to_end(&mut r, &mut value).unwrap();
    (code == 0).then_some(value)
}

use crate::{
    session::{Half, Wire, DH},
    source::Payload,
};
use futures_util::StreamExt;
use std::collections::HashMap;
use zbus::{Connection, OwnedObjectPath as Path, OwnedVariant, Proxy, Variant};

/// A program that uses the Secret Service the way libsecret does.
pub struct Client {
    c: Connection,
    session: Path,
    wire: Wire,
}
impl Client {
    pub async fn new() -> Self {
        let c = Connection::session().await.unwrap();
        let half = Half::new().unwrap();
        let service = Proxy::new(
            &c,
            crate::source::BUS,
            ROOT,
            "org.freedesktop.Secret.Service",
        )
        .await
        .unwrap();
        let (public, session): (OwnedVariant, Path) = service
            .call("OpenSession", &(DH, Variant::from(half.public.clone())))
            .await
            .unwrap();
        let wire = half.finish(&Vec::<u8>::try_from(public).unwrap()).unwrap();
        Self { c, session, wire }
    }
    async fn at(&self, path: &str, interface: &'static str) -> Proxy<'_> {
        Proxy::new(&self.c, crate::source::BUS, path.to_owned(), interface)
            .await
            .unwrap()
    }
    async fn unlock(&self, objects: Vec<Path>) -> Vec<Path> {
        let service = self.at(ROOT, "org.freedesktop.Secret.Service").await;
        let (mut open, prompt): (Vec<Path>, Path) =
            service.call("Unlock", &(objects,)).await.unwrap();
        if prompt.as_str() != "/" {
            let p = self
                .at(prompt.as_str(), "org.freedesktop.Secret.Prompt")
                .await;
            let mut done = p.receive_signal("Completed").await.unwrap();
            let _: () = p.call("Prompt", &("",)).await.unwrap();
            let msg = done.next().await.unwrap();
            let (dismissed, more): (bool, OwnedVariant) = msg.body().deserialize().unwrap();
            let more = Vec::<Path>::try_from(more).unwrap();
            assert!(!dismissed || more.is_empty());
            open.extend(more);
        }
        open
    }
    pub async fn lookup(&self, attrs: &HashMap<String, String>) -> String {
        let service = self.at(ROOT, "org.freedesktop.Secret.Service").await;
        let (mut open, shut): (Vec<Path>, Vec<Path>) =
            service.call("SearchItems", &(attrs,)).await.unwrap();
        if open.is_empty() && !shut.is_empty() {
            open = self.unlock(shut).await;
            if open.is_empty() {
                return "refused".into();
            }
        }
        let Some(item) = open.first() else {
            return "none".into();
        };
        let p = self.at(item.as_str(), "org.freedesktop.Secret.Item").await;
        let stored: HashMap<String, String> = p.get_property("Attributes").await.unwrap();
        assert!(attrs.iter().all(|(k, v)| stored.get(k) == Some(v)));
        let (_, iv, data, _): Payload = p.call("GetSecret", &(&self.session,)).await.unwrap();
        String::from_utf8(self.wire.open(&iv, data).unwrap().to_vec()).unwrap()
    }
    pub async fn store(&self, attrs: &HashMap<String, String>, value: &str) -> String {
        let service = self.at(ROOT, "org.freedesktop.Secret.Service").await;
        let ring: Path = service.call("ReadAlias", &("default",)).await.unwrap();
        let p = self
            .at(ring.as_str(), "org.freedesktop.Secret.Collection")
            .await;
        for _ in 0..2 {
            let props = HashMap::from([
                ("org.freedesktop.Secret.Item.Label", Variant::from("Stored")),
                (
                    "org.freedesktop.Secret.Item.Attributes",
                    Variant::from(attrs.clone()),
                ),
            ]);
            let (iv, data) = self.wire.seal(value.as_bytes()).unwrap();
            let secret = (&self.session, iv, data, "text/plain");
            let result: zbus::Result<(Path, Path)> =
                p.call("CreateItem", &(props, secret, true)).await;
            match result {
                Ok(_) => return "stored".into(),
                Err(e) => assert!(e.to_string().contains("IsLocked"), "{e}"),
            }
            if self.unlock(vec![ring.clone()]).await.is_empty() {
                break;
            }
        }
        "refused".into()
    }
    pub async fn count(&self) -> String {
        let ring = "/org/freedesktop/secrets/aliases/default";
        let p = self.at(ring, "org.freedesktop.Secret.Collection").await;
        p.get_property::<Vec<Path>>("Items")
            .await
            .unwrap()
            .len()
            .to_string()
    }
    pub async fn delete(&self, attrs: &HashMap<String, String>) -> String {
        let service = self.at(ROOT, "org.freedesktop.Secret.Service").await;
        let (open, _): (Vec<Path>, Vec<Path>) =
            service.call("SearchItems", &(attrs,)).await.unwrap();
        for i in &open {
            let p = self.at(i.as_str(), "org.freedesktop.Secret.Item").await;
            let _: Path = p.call("Delete", &()).await.unwrap();
        }
        open.len().to_string()
    }
}
/// `lookup n=a`, `store n=a value`, `count`, `delete n=a`.
pub async fn command(text: &str) -> String {
    let words: Vec<_> = text.split(' ').collect();
    let attrs = words.get(1).and_then(|w| w.split_once('=')).into_iter();
    let attrs = attrs.map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let c = Client::new().await;
    match words[0] {
        "lookup" => c.lookup(&attrs).await,
        "store" => c.store(&attrs, words[2]).await,
        "delete" => c.delete(&attrs).await,
        _ => c.count().await,
    }
}

/// For looking at the window with something to import.
#[test]
#[ignore = "fills a disposable keyring, see dev/kryorbit/isolated.sh"]
fn fill() {
    fill_gnome_keyring();
}
