// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Permissions of applications. Every change needs the open vault, and each
//! step leaves files from which the next start can go on.
use crate::{
    crypto,
    identity::Identity,
    vault::{self, AppBox, Application, Entry, Error, Guard, Key, Policy, Result, Store, Vault},
};
use orbit_auth::Secret;

/// Opens the vault and finishes what a crash or a full disk left half done.
/// `code` is checked if given; the caller knows whether it needs one.
pub fn authenticate(
    store: &Store,
    g: &Guard,
    password: &Secret,
    code: Option<&Secret>,
) -> Result<(Vault, Key)> {
    let (mut v, key) = store.unlock(g, password)?;
    if let (true, Some(code)) = (v.two(), code) {
        v.verify(code, vault::step()?)?;
        store.save(g, &v, &key)?;
    }
    // Reading has to work on a full disk as well.
    if let Err(e) = recover(store, g, &mut v, &key) {
        tracing::warn!(error = ?e, "an earlier change is still unfinished");
    }
    Ok((v, key))
}
fn recover(store: &Store, g: &Guard, v: &mut Vault, key: &Key) -> Result<()> {
    let apps: Vec<_> = v.apps.iter().map(|a| a.id.clone()).collect();
    for app in apps {
        settle(store, g, v, key, &app)?;
    }
    store.refresh(g, v)
}
/// After an interrupted key change the box may still have the old key, which
/// is nowhere else. It gets the new one before anything else happens.
pub fn settle(store: &Store, g: &Guard, v: &mut Vault, key: &Key, app: &str) -> Result<()> {
    let a = find(v, app)?;
    if a.previous.is_empty() {
        return Ok(());
    }
    let b = store.app_box(g, a)?;
    store.save_app_box(g, a, &b)?;
    a.previous.clear();
    store.save(g, v, key)
}
fn find<'a>(v: &'a mut Vault, app: &str) -> Result<&'a mut Application> {
    v.apps
        .iter_mut()
        .find(|a| a.id == app)
        .ok_or(Error::Changed)
}
/// A new application without any key.
pub fn add(
    store: &Store,
    g: &Guard,
    v: &mut Vault,
    key: &Key,
    name: &str,
    identity: Identity,
    policy: Policy,
) -> Result<String> {
    if policy == Policy::Always && !identity.may_skip_password() {
        return Err(Error::Invalid);
    }
    if v.apps.iter().any(|a| a.identity == identity) {
        return Err(Error::Changed);
    }
    if v.apps.len() >= 512 {
        return Err(Error::Full);
    }
    // Launch permissions of older versions would hand out an old copy.
    for e in &mut v.entries {
        let same = e.program.as_ref().map(|p| std::path::Path::new(&p.path)) == identity.path();
        if e.service.is_some() && same {
            if let Some(id) = e.automatic.take() {
                crate::grant::revoke(&store.dir, &id)?;
            }
        }
    }
    let app = Application::new(name, identity, policy)?;
    let id = app.id.clone();
    store.save_app_box(g, &app, &AppBox::default())?;
    if policy == Policy::Always {
        store.write_grant(g, &app)?;
    }
    v.apps.push(app);
    store.save(g, v, key)?;
    Ok(id)
}
/// Puts copies of collected keys into the box of an application.
pub fn share(store: &Store, g: &Guard, v: &Vault, app: &str, ids: &[String]) -> Result<()> {
    let a = v.app(app).ok_or(Error::Changed)?;
    let mut b = store.app_box(g, a)?;
    for e in v.entries.iter().filter(|e| ids.contains(&e.id)) {
        if b.items.iter().any(|i| i.id == e.id) {
            continue;
        }
        // The program made one of its own meanwhile. It stays recoverable.
        // Two collected keys with the same attributes stay side by side.
        let own = |i: &Entry| i.attrs() == e.attrs() && !ids.contains(&i.id);
        while let Some(i) = b.items.iter().position(own) {
            let own = b.items.remove(i);
            if !own.value.ct_eq(e.value.expose()) {
                b.retire(own);
            }
        }
        b.items.push(e.copy());
    }
    store.save_app_box(g, a, &b)?;
    store.reindex(g, v)
}
/// These keys are not for this application; it gets its own.
pub fn hide(
    store: &Store,
    g: &Guard,
    v: &mut Vault,
    key: &Key,
    app: &str,
    ids: &[String],
) -> Result<()> {
    let a = find(v, app)?;
    for id in ids {
        if !a.hidden.contains(id) {
            a.hidden.push(id.clone());
        }
    }
    store.save(g, v, key)
}
/// Whoever kept the old key cannot open the box any more.
fn rotate(store: &Store, g: &Guard, v: &mut Vault, key: &Key, app: &str) -> Result<()> {
    settle(store, g, v, key, app)?;
    let b = store.app_box(g, find(v, app)?)?;
    let fresh = Secret::from_bytes(&crypto::random::<32>()?[..]);
    let a = find(v, app)?;
    a.previous = std::mem::replace(&mut a.key, fresh);
    store.save(g, v, key)?;
    store.save_app_box(g, find(v, app)?, &b)?;
    find(v, app)?.previous.clear();
    store.save(g, v, key)
}
pub fn set_policy(
    store: &Store,
    g: &Guard,
    v: &mut Vault,
    key: &Key,
    app: &str,
    policy: Policy,
) -> Result<()> {
    settle(store, g, v, key, app)?;
    let a = find(v, app)?;
    let was = a.policy;
    if policy == Policy::Always {
        if !a.identity.may_skip_password() {
            return Err(Error::Invalid);
        }
        store.write_grant(g, a)?;
        a.policy = policy;
        return store.save(g, v, key);
    }
    store.drop_grant(g, app)?;
    a.policy = policy;
    if was == Policy::Always {
        rotate(store, g, v, key, app)
    } else {
        store.save(g, v, key)
    }
}
/// The program was updated or moved and the user confirmed it. What was
/// allowed without a question has to be allowed again at a new place.
pub fn set_identity(
    store: &Store,
    g: &Guard,
    v: &mut Vault,
    key: &Key,
    app: &str,
    identity: Identity,
) -> Result<()> {
    let a = find(v, app)?;
    if a.policy == Policy::Always && ends(&a.identity, &identity) {
        set_policy(store, g, v, key, app, Policy::Password)?;
    }
    find(v, app)?.identity = identity;
    store.save(g, v, key)
}
/// Whether permanent access ends when `old` becomes `new`.
pub fn ends(old: &Identity, new: &Identity) -> bool {
    old.path() != new.path() || !new.may_skip_password()
}
/// Takes the permission away. Keys only this application had move to the
/// collected ones, replaced values included.
pub fn remove(store: &Store, g: &Guard, v: &mut Vault, key: &Key, app: &str) -> Result<()> {
    let b = store.app_box(g, find(v, app)?)?;
    let i = v
        .apps
        .iter()
        .position(|a| a.id == app)
        .ok_or(Error::Changed)?;
    let a = v.apps.remove(i);
    let all = b
        .items
        .into_iter()
        .chain(b.old.into_iter().map(|o| o.entry));
    for mut e in all {
        let same = |x: &Entry| x.attrs() == e.attrs() && x.value.ct_eq(e.value.expose());
        if v.entries.iter().any(same) {
            continue;
        }
        if v.entries.iter().any(|x| x.id == e.id) {
            e.id = crypto::id()?;
        }
        if let Some(m) = &mut e.service {
            m.origin.clone_from(&a.name);
        }
        v.entries.push(e);
    }
    store.save(g, v, key)?;
    store.remove_box(g, app)
}
/// Makes a replaced or deleted value the current one again.
pub fn restore(store: &Store, g: &Guard, v: &Vault, app: &str, old: usize) -> Result<()> {
    let a = v.app(app).ok_or(Error::Changed)?;
    let mut b = store.app_box(g, a)?;
    if old >= b.old.len() {
        return Err(Error::Changed);
    }
    let entry = b.old.remove(old).entry;
    if let Some(i) = b.items.iter().position(|i| i.attrs() == entry.attrs()) {
        let current = b.items.remove(i);
        b.retire(current);
    }
    b.items.push(entry);
    store.save_app_box(g, a, &b)?;
    store.reindex(g, v)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::vault::tests::{entry, store};
    fn system(p: &str) -> Identity {
        Identity::System(p.into())
    }
    #[test]
    fn a_life_of_an_application() {
        let (_d, s) = store();
        let g = s.guard().unwrap();
        let pw = Secret::from("fixture master password");
        let mut v = Vault::default();
        v.entries.push(entry("A", &[("n", "a")], b"original"));
        v.entries.push(entry("B", &[("n", "b")], b"other"));
        let ids: Vec<_> = v.entries.iter().map(|e| e.id.clone()).collect();
        let key = s.create(&g, &v, &pw).unwrap();
        let app = add(
            &s,
            &g,
            &mut v,
            &key,
            "One",
            system("/usr/bin/true"),
            Policy::Password,
        )
        .unwrap();
        assert!(add(
            &s,
            &g,
            &mut v,
            &key,
            "Two",
            system("/usr/bin/true"),
            Policy::Password
        )
        .is_err());
        assert!(add(
            &s,
            &g,
            &mut v,
            &key,
            "Py",
            system("/usr/bin/python3"),
            Policy::Always
        )
        .is_err());
        share(&s, &g, &v, &app, &ids[..1]).unwrap();
        // The program replaces its key. The collected one stays as it was.
        let k = v.app(&app).unwrap().key().unwrap();
        let mut b = s.read_box(&g, &app, &k).unwrap();
        assert_eq!(b.items.len(), 1);
        let old = std::mem::replace(&mut b.items[0], entry("A", &[("n", "a")], b"wrong"));
        b.retire(old);
        s.write_box(&g, &app, &k, &b).unwrap();
        assert!(v.entries[0].value.ct_eq(b"original"));
        restore(&s, &g, &v, &app, 0).unwrap();
        let b = s.read_box(&g, &app, &k).unwrap();
        assert!(b.items[0].value.ct_eq(b"original") && b.old[0].entry.value.ct_eq(b"wrong"));
        remove(&s, &g, &mut v, &key, &app).unwrap();
        assert!(!s.dir.join("apps").join(&app).exists());
        let v = s.load(&g, &key).unwrap();
        assert!(v.apps.is_empty());
        let values: Vec<_> = v
            .entries
            .iter()
            .map(|e| e.value.expose().to_vec())
            .collect();
        assert_eq!(values, [&b"original"[..], b"other", b"wrong"]);
    }
    fn own(p: &str) -> Identity {
        Identity::Own {
            path: p.into(),
            digest: vec![1; 32],
        }
    }
    #[test]
    fn keys_with_the_same_attributes_stay_side_by_side() {
        let (_d, s) = store();
        let g = s.guard().unwrap();
        let mut v = Vault::default();
        for (value, time) in [(b"new", 2), (b"old", 1)] {
            let mut e = entry("Same", &[("n", "a")], value);
            e.service.as_mut().unwrap().modified = time;
            v.entries.push(e);
        }
        let ids: Vec<_> = v.entries.iter().map(|e| e.id.clone()).collect();
        let pw = Secret::from("fixture master password");
        let key = s.create(&g, &v, &pw).unwrap();
        let at = system("/usr/bin/true");
        let app = add(&s, &g, &mut v, &key, "One", at, Policy::Password).unwrap();
        // One the program made itself gives way, but is kept.
        let mut b = AppBox::default();
        b.items.push(entry("Own", &[("n", "a")], b"own"));
        s.save_app_box(&g, &v.apps[0], &b).unwrap();
        share(&s, &g, &v, &app, &ids).unwrap();
        let b = s.app_box(&g, &v.apps[0]).unwrap();
        assert_eq!((b.items.len(), b.old.len()), (2, 1));
        assert!(b.old[0].entry.value.ct_eq(b"own"));
        // The newest is the first one a program gets to see.
        let query = std::collections::HashMap::from([("n".to_owned(), "a".to_owned())]);
        assert_eq!(s.index().unwrap().find(Some(&app), &query), ids);
    }
    #[test]
    fn an_interrupted_change_is_finished_with_the_next_password() {
        let (_d, s) = store();
        let g = s.guard().unwrap();
        let mut v = Vault::default();
        let pw = Secret::from("fixture master password");
        let key = s.create(&g, &v, &pw).unwrap();
        let at = system("/usr/bin/true");
        let app = add(&s, &g, &mut v, &key, "One", at, Policy::Password).unwrap();
        let mut b = AppBox::default();
        b.items.push(entry("K", &[("n", "a")], b"kept"));
        s.save_app_box(&g, &v.apps[0], &b).unwrap();
        s.reindex(&g, &v).unwrap();
        let before = std::fs::read(s.dir.join("index")).unwrap();
        // The vault has the new key, the box was not written any more, and
        // the index knows nothing of a key that was just imported.
        let a = &mut v.apps[0];
        let fresh = Secret::from_bytes(&crypto::random::<32>().unwrap()[..]);
        a.previous = std::mem::replace(&mut a.key, fresh);
        v.entries.push(entry("Imported", &[("n", "b")], b"value"));
        s.save(&g, &v, &key).unwrap();
        std::fs::write(s.dir.join("index"), before).unwrap();
        let (v, key) = authenticate(&s, &g, &pw, None).unwrap();
        assert!(v.apps[0].previous.is_empty());
        let now = v.apps[0].key().unwrap();
        assert!(s.read_box(&g, &app, &now).unwrap().items[0]
            .value
            .ct_eq(b"kept"));
        assert!(s.index().unwrap().has(None, &v.entries[0].id));
        assert!(s.load(&g, &key).unwrap().apps[0].previous.is_empty());
        // Nothing left to do, so nothing is written.
        let stamp = s.stamp();
        authenticate(&s, &g, &pw, None).unwrap();
        assert_eq!(s.stamp(), stamp);
    }
    #[test]
    fn permanent_access_does_not_move_along() {
        let (d, s) = store();
        let g = s.guard().unwrap();
        let mut v = Vault::default();
        let pw = Secret::from("fixture master password");
        let key = s.create(&g, &v, &pw).unwrap();
        let old = system("/opt/kryorbit-test-1/app");
        let app = add(&s, &g, &mut v, &key, "One", old, Policy::Password).unwrap();
        v.apps[0].policy = Policy::Always;
        let sealed = Secret::from_bytes(v.apps[0].key.expose());
        let new = system("/opt/kryorbit-test-2/app");
        set_identity(&s, &g, &mut v, &key, &app, new.clone()).unwrap();
        assert_eq!(
            (v.apps[0].policy, &v.apps[0].identity),
            (Policy::Password, &new)
        );
        assert!(!v.apps[0].key.ct_eq(sealed.expose()));
        // An update at the same place keeps it.
        v.apps[0].policy = Policy::Always;
        set_identity(&s, &g, &mut v, &key, &app, new.clone()).unwrap();
        assert_eq!(v.apps[0].policy, Policy::Always);
        // Only a program of the same name can follow, never one that is
        // still there, and nobody follows an AppImage that is not running.
        let mut b = AppBox::default();
        b.items.push(entry("K", &[("n", "a")], b"value"));
        s.save_app_box(&g, &v.apps[0], &b).unwrap();
        let ids = [b.items[0].id.clone()];
        let there = d.path().join("app");
        std::fs::write(&there, b"x").unwrap();
        for (at, follows) in [
            (new, true),
            (own(there.to_str().unwrap()), false),
            (own("/tmp/.mount_Kryorb/app"), false),
        ] {
            v.apps[0].identity = at;
            s.reindex(&g, &v).unwrap();
            let index = s.index().unwrap();
            assert_eq!(index.successor(&own("/x/app"), &ids).is_some(), follows);
            assert!(index.successor(&own("/x/other"), &ids).is_none());
            assert!(index.successor(&own("/x/app"), &[]).is_none());
        }
    }
    #[test]
    #[ignore = "uses the user systemd credential service and a disposable key"]
    fn taking_back_permanent_access_changes_the_key() {
        let (_d, s) = store();
        let g = s.guard().unwrap();
        let mut v = Vault::default();
        v.entries.push(entry("A", &[("n", "a")], b"value"));
        let id = v.entries[0].id.clone();
        let key = s
            .create(&g, &v, &Secret::from("fixture master password"))
            .unwrap();
        let app = add(
            &s,
            &g,
            &mut v,
            &key,
            "One",
            system("/usr/bin/true"),
            Policy::Always,
        )
        .unwrap();
        share(&s, &g, &v, &app, &[id]).unwrap();
        let k = s.read_grant(&app).unwrap();
        assert!(s.read_box(&g, &app, &k).unwrap().items[0]
            .value
            .ct_eq(b"value"));
        set_policy(&s, &g, &mut v, &key, &app, Policy::Password).unwrap();
        assert!(s.read_grant(&app).is_err());
        assert!(matches!(s.read_box(&g, &app, &k), Err(Error::Auth)));
        let b = s.app_box(&g, v.app(&app).unwrap()).unwrap();
        assert!(b.items[0].value.ct_eq(b"value"));
        assert!(!s.index().unwrap().apps[0].broken);
    }
}
