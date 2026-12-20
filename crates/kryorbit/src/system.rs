// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Only collection metadata. Password prompts belong to the service.
use futures_util::StreamExt;
use zbus::{OwnedObjectPath as Path, OwnedVariant as OwnedValue, Proxy};
const BUS: &str = "org.freedesktop.secrets";
pub struct Ring {
    pub name: String,
    pub locked: bool,
    pub path: Path,
}
pub fn run(action: Option<(Path, bool)>) -> zbus::Result<Vec<Ring>> {
    zbus::block_on(async {
        let c = zbus::Connection::session().await?;
        let service = Proxy::new(
            &c,
            BUS,
            "/org/freedesktop/secrets",
            "org.freedesktop.Secret.Service",
        )
        .await?;
        if let Some((path, locked)) = action {
            let (_, prompt): (Vec<Path>, Path) = service
                .call(if locked { "Unlock" } else { "Lock" }, &(vec![path],))
                .await?;
            if prompt.as_str() != "/" {
                let p = Proxy::new(&c, BUS, prompt, "org.freedesktop.Secret.Prompt").await?;
                let mut signals = p.receive_signal("Completed").await?;
                let _: () = p.call("Prompt", &("",)).await?;
                let msg = signals
                    .next()
                    .await
                    .ok_or(zbus::Error::Failure(String::new()))?;
                let (cancel, _): (bool, OwnedValue) = msg.body().deserialize()?;
                if cancel {
                    return Err(zbus::Error::Failure(String::new()));
                }
            }
        }
        let paths: Vec<Path> = service.get_property("Collections").await?;
        let mut out = vec![];
        for path in paths {
            let obj =
                Proxy::new(&c, BUS, path.clone(), "org.freedesktop.Secret.Collection").await?;
            out.push(Ring {
                name: obj.get_property("Label").await?,
                locked: obj.get_property("Locked").await?,
                path,
            });
        }
        Ok(out)
    })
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
    let result = run(Some((login.path.clone(), false))).unwrap();
    assert!(result.iter().any(|r| r.path == login.path && r.locked));
}
