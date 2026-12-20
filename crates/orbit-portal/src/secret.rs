// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Only the desktop portal may assert a sandbox ID. Pin the destination
//! before passing the client's descriptor, never activate another keyring.
use crate::values::{Options, Results};
use std::os::unix::fs::MetadataExt;
use zbus::{message::Header, Connection, OwnedFd, OwnedObjectPath, Proxy};
pub(crate) struct Secret;

async fn trusted(bus: &Proxy<'_>, name: &str, path: &str) -> Option<String> {
    let owner: String = bus.call("GetNameOwner", &(name,)).await.ok()?;
    let pid: u32 = bus
        .call("GetConnectionUnixProcessID", &(owner.as_str(),))
        .await
        .ok()?;
    let exe = std::fs::metadata(format!("/proc/{pid}/exe")).ok()?;
    let expected = std::fs::metadata(path).ok()?;
    (expected.uid() == 0
        && expected.mode() & 0o022 == 0
        && exe.dev() == expected.dev()
        && exe.ino() == expected.ino())
    .then_some(owner)
}

async fn forward(c: &Connection, h: Header<'_>, app: &str, fd: OwnedFd) -> Option<()> {
    let bus = Proxy::new(
        c,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await
    .ok()?;
    let front = trusted(
        &bus,
        "org.freedesktop.portal.Desktop",
        "/usr/libexec/xdg-desktop-portal",
    )
    .await?;
    if h.sender()?.as_str() != front || app.is_empty() {
        return None;
    }
    let owner = trusted(&bus, "org.freedesktop.secrets", "/usr/bin/kryorbit").await?;
    let service = Proxy::new(
        c,
        owner.as_str(),
        "/org/freedesktop/secrets",
        "org.pinkstaros.Kryorbit.Portal",
    )
    .await
    .ok()?;
    service.call("Deliver", &(app, fd)).await.ok()
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Secret")]
impl Secret {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }
    async fn retrieve_secret(
        &self,
        _handle: OwnedObjectPath,
        app_id: &str,
        fd: OwnedFd,
        _options: Options,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> (u32, Results) {
        let ok = forward(c, h, app_id, fd).await.is_some();
        (if ok { 0 } else { 2 }, Results::new())
    }
}
