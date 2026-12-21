// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Another Secret Service as a source of keys, normally GNOME Keyring. It is
//! only read. The one exception, `put_back`, adds copies when the user goes
//! back to it and never replaces or removes anything.
use crate::{
    known,
    provider::{Metadata, PORTAL_SCHEMA},
    session::{Half, Wire, DH, PLAIN},
    vault::{Entry, Error, Result},
};
use futures_util::StreamExt;
use orbit_auth::Secret;
use orbit_xdg::{AppIndex, BaseDirs, Env};
use std::{collections::HashMap, time::Duration};
use zbus::{Connection, OwnedObjectPath as Path, OwnedVariant, Proxy, Variant};

pub const BUS: &str = "org.freedesktop.secrets";
pub const GNOME: &str = "org.gnome.keyring";
/// Owned by the Kryorbit service, whatever else is running.
pub const OWN: &str = "org.pinkstaros.Kryorbit";
pub const ROOT: &str = "/org/freedesktop/secrets";
const VOLATILE: &str = "/org/freedesktop/secrets/collection/session";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
pub type Payload = (Path, Vec<u8>, Vec<u8>, String);

pub struct Ring {
    pub name: String,
    pub locked: bool,
    /// Only in memory, gone after the session.
    pub volatile: bool,
    pub path: Path,
    pub items: Vec<Item>,
}
pub struct Item {
    pub label: String,
    pub locked: bool,
    pub created: u64,
    pub modified: u64,
    pub attrs: HashMap<String, String>,
    path: Path,
    /// Its description could not be read.
    pub broken: bool,
    /// Has no object of its own, only the service hands it out.
    unseen: bool,
}
pub struct Source {
    c: Connection,
    owner: String,
    session: Path,
    wire: Wire,
}
fn err(e: zbus::Error) -> Error {
    // Names of errors only, a message could quote a label.
    let name = match &e {
        zbus::Error::MethodError(name, ..) => name.to_string(),
        _ => "no answer".into(),
    };
    tracing::warn!(%name, "the other keyring refused");
    Error::Source
}
fn portal_attrs(app: &str) -> HashMap<String, String> {
    [("app_id", app), ("xdg:schema", PORTAL_SCHEMA)]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into()
}
async fn owner(bus: &Proxy<'_>, name: &str) -> Option<String> {
    bus.call("GetNameOwner", &(name,)).await.ok()
}
impl Source {
    pub fn connect() -> Result<Self> {
        zbus::block_on(Self::open())
    }
    async fn open() -> Result<Self> {
        let c = zbus::conn::Builder::session()
            .method_timeout(Duration::from_secs(25))
            .build()
            .await
            .map_err(err)?;
        let bus = Proxy::new(
            &c,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .await
        .map_err(err)?;
        let own = owner(&bus, OWN).await;
        let mut found = owner(&bus, BUS).await.filter(|o| Some(o) != own.as_ref());
        if found.is_none() {
            found = owner(&bus, GNOME).await;
        }
        if found.is_none() {
            // Installed but not running. The plain name could start us.
            let started: zbus::Result<u32> = bus.call("StartServiceByName", &(GNOME, 0u32)).await;
            if started.is_ok() {
                found = owner(&bus, GNOME).await;
            }
        }
        let owner = found.ok_or(Error::Missing)?;
        let service = Proxy::new(&c, owner.as_str(), ROOT, SERVICE)
            .await
            .map_err(err)?;
        let half = Half::new()?;
        let offer = Variant::from(half.public.clone());
        let reply: zbus::Result<(OwnedVariant, Path)> =
            service.call("OpenSession", &(DH, offer)).await;
        let (session, wire) = match reply {
            Ok((public, session)) => {
                let public = Vec::<u8>::try_from(public).map_err(|_| Error::Changed)?;
                (session, half.finish(&public)?)
            }
            Err(_) => {
                let (_, session): (OwnedVariant, Path) = service
                    .call("OpenSession", &(PLAIN, Variant::from("")))
                    .await
                    .map_err(err)?;
                (session, Wire::Plain)
            }
        };
        Ok(Self {
            c,
            owner,
            session,
            wire,
        })
    }
    async fn proxy(&self, path: &Path, interface: &'static str) -> zbus::Result<Proxy<'_>> {
        zbus::proxy::Builder::new(&self.c)
            .destination(self.owner.clone())
            .path(path.clone())
            .interface(interface)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
    }
    async fn item(&self, path: Path) -> zbus::Result<Item> {
        let p = self.proxy(&path, ITEM).await?;
        Ok(Item {
            label: p.get_property("Label").await?,
            locked: p.get_property("Locked").await?,
            created: p.get_property("Created").await?,
            modified: p.get_property("Modified").await?,
            attrs: p.get_property("Attributes").await?,
            path,
            broken: false,
            unseen: false,
        })
    }
    /// GNOME Keyring lists keys it made for the portal since it started, but
    /// has no object for them. A search still finds them, so ask for every
    /// program there is.
    async fn portal_keys(&self, service: &Proxy<'_>) -> HashMap<Path, String> {
        let index = AppIndex::load(&BaseDirs::from_process(), &Env::from_process());
        let ids = index.all().iter().filter_map(|e| e.id.as_deref());
        let ids = ids.map(|i| i.strip_suffix(".desktop").unwrap_or(i));
        let mut found = HashMap::new();
        for id in ids.chain(known::KNOWN.iter().map(|k| k.portal)) {
            let hits: zbus::Result<(Vec<Path>, Vec<Path>)> =
                service.call("SearchItems", &(portal_attrs(id),)).await;
            let (open, locked) = hits.unwrap_or_default();
            found.extend(open.into_iter().chain(locked).map(|p| (p, id.to_owned())));
        }
        found
    }
    /// Everything there is, without any secret value.
    pub fn rings(&self) -> Result<Vec<Ring>> {
        zbus::block_on(async {
            let root = Path::try_from(ROOT).map_err(|_| Error::Invalid)?;
            let service = self.proxy(&root, SERVICE).await.map_err(err)?;
            let paths: Vec<Path> = service.get_property("Collections").await.map_err(err)?;
            let mut rings = vec![];
            let mut portal = None;
            for path in paths {
                let p = self.proxy(&path, COLLECTION).await.map_err(err)?;
                let list: Vec<Path> = p.get_property("Items").await.map_err(err)?;
                let mut items = vec![];
                for path in list {
                    if let Ok(item) = self.item(path.clone()).await {
                        items.push(item);
                        continue;
                    }
                    if portal.is_none() {
                        portal = Some(self.portal_keys(&service).await);
                    }
                    let app = portal.as_ref().and_then(|p| p.get(&path));
                    let attrs = app.map(|app| portal_attrs(app)).unwrap_or_default();
                    items.push(Item {
                        // As GNOME Keyring names them.
                        label: app
                            .map(|a| format!("Application key for {a}"))
                            .unwrap_or_default(),
                        locked: false,
                        created: 0,
                        modified: 0,
                        broken: attrs.is_empty(),
                        attrs,
                        path,
                        unseen: true,
                    });
                }
                items.sort_by(|a, b| a.label.cmp(&b.label));
                rings.push(Ring {
                    name: p.get_property("Label").await.map_err(err)?,
                    locked: p.get_property("Locked").await.map_err(err)?,
                    volatile: path.as_str() == VOLATILE,
                    path,
                    items,
                });
            }
            Ok(rings)
        })
    }
    /// The service asks for the password of the keyring itself.
    pub fn unlock(&self, ring: &Ring) -> Result<()> {
        zbus::block_on(async {
            let root = Path::try_from(ROOT).map_err(|_| Error::Invalid)?;
            let service = self.proxy(&root, SERVICE).await.map_err(err)?;
            let (_, prompt): (Vec<Path>, Path) = service
                .call("Unlock", &(vec![ring.path.clone()],))
                .await
                .map_err(err)?;
            if prompt.as_str() == "/" {
                return Ok(());
            }
            let p = self
                .proxy(&prompt, "org.freedesktop.Secret.Prompt")
                .await
                .map_err(err)?;
            let mut done = p.receive_signal("Completed").await.map_err(err)?;
            let _: () = p.call("Prompt", &("",)).await.map_err(err)?;
            let msg = done.next().await.ok_or(Error::Changed)?;
            let (dismissed, _): (bool, OwnedVariant) =
                msg.body().deserialize().map_err(|_| Error::Changed)?;
            if dismissed {
                return Err(Error::Cancelled);
            }
            Ok(())
        })
    }
    pub fn read(&self, ring: &Ring, item: &Item) -> Result<Entry> {
        zbus::block_on(async {
            let p = self.proxy(&item.path, ITEM).await.map_err(err)?;
            let (_, params, data, mime): Payload = if item.unseen {
                let root = Path::try_from(ROOT).map_err(|_| Error::Invalid)?;
                let service = self.proxy(&root, SERVICE).await.map_err(err)?;
                let mut all: HashMap<Path, Payload> = service
                    .call("GetSecrets", &(&[&item.path][..], &self.session))
                    .await
                    .map_err(err)?;
                all.remove(&item.path).ok_or(Error::Changed)?
            } else {
                p.call("GetSecret", &(&self.session,)).await.map_err(err)?
            };
            let value = self.wire.open(&params, data)?;
            Ok(Entry {
                id: crate::crypto::id()?,
                name: item.label.clone(),
                value: Secret::from_bytes(&value),
                program: None,
                service: Some(Metadata {
                    attrs: item.attrs.clone(),
                    mime,
                    created: item.created,
                    modified: item.modified,
                    origin: ring.name.clone(),
                    ..Default::default()
                }),
                automatic: None,
            })
        })
    }
    async fn default_ring(&self) -> Result<Path> {
        let root = Path::try_from(ROOT).map_err(|_| Error::Invalid)?;
        let service = self.proxy(&root, SERVICE).await.map_err(err)?;
        service.call("ReadAlias", &("default",)).await.map_err(err)
    }
    /// What is there, with the default keyring open for new keys.
    pub fn opened(&self) -> Result<Vec<Ring>> {
        let rings = self.rings()?;
        let path = zbus::block_on(self.default_ring())?;
        match rings.iter().find(|r| r.path == path) {
            Some(ring) if ring.locked => {
                self.unlock(ring)?;
                self.rings()
            }
            Some(_) => Ok(rings),
            None => Err(Error::Source),
        }
    }
    /// Adds a copy to the default keyring unless the same one is there.
    pub fn put_back(&self, rings: &[Ring], entry: &Entry) -> Result<bool> {
        let Some(meta) = &entry.service else {
            return Ok(false);
        };
        for ring in rings.iter().filter(|r| !r.volatile && !r.locked) {
            let same = |i: &&Item| !i.locked && Entry::alike(&i.attrs, &meta.attrs);
            for item in ring.items.iter().filter(same) {
                // A program changed it there later. An older value beside it
                // could be taken for the current one.
                if item.modified > meta.modified
                    || self.read(ring, item)?.value.ct_eq(entry.value.expose())
                {
                    return Ok(false);
                }
            }
        }
        zbus::block_on(async {
            let ring = self.default_ring().await?;
            let (params, data) = self.wire.seal(entry.value.expose())?;
            let props = HashMap::from([
                (
                    "org.freedesktop.Secret.Item.Label",
                    Variant::from(entry.name.as_str()),
                ),
                (
                    "org.freedesktop.Secret.Item.Attributes",
                    Variant::from(meta.attrs.clone()),
                ),
            ]);
            let payload = (&self.session, params, data, meta.mime.as_str());
            let (item, _): (Path, Path) = self
                .proxy(&ring, COLLECTION)
                .await
                .map_err(err)?
                .call("CreateItem", &(props, payload, false))
                .await
                .map_err(err)?;
            if item.as_str() == "/" {
                return Err(Error::Source);
            }
            Ok(true)
        })
    }
}
fn names<T>(ask: impl AsyncFnOnce(&Proxy<'_>) -> Option<T>) -> Option<T> {
    zbus::block_on(async {
        let c = Connection::session().await.ok()?;
        let name = "org.freedesktop.DBus";
        let bus = Proxy::new(&c, name, "/org/freedesktop/DBus", name)
            .await
            .ok()?;
        ask(&bus).await
    })
}
/// A Secret Service other than ours is running or installed.
pub fn available() -> bool {
    let other = async |bus: &Proxy<'_>| {
        let other = owner(bus, BUS).await?;
        (Some(other) != owner(bus, OWN).await).then_some(())
    };
    std::path::Path::new("/usr/bin/gnome-keyring-daemon").exists() || names(other).is_some()
}
/// GNOME Keyring is running, whoever answers programs.
pub fn running() -> bool {
    names(async |bus: &Proxy<'_>| owner(bus, GNOME).await).is_some()
}
