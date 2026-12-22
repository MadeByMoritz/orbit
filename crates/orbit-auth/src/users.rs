// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! User accounts for the login screen and the settings: AccountsService on
//! the system bus, with a fallback to the password database (`getpwent`)
//! limited to the UID range from `/etc/login.defs`.

use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

/// Names (file stems) of the bundled avatars in `assets/icons/avatars`, in
/// the order the settings show them: the portraits first, then the signs
/// of the first version.
pub const AVATARS: [&str; 20] = [
    "astronaut",
    "bear",
    "dog",
    "fox",
    "frog",
    "koala",
    "lion",
    "owl",
    "panda",
    "penguin",
    "rabbit",
    "tiger",
    "cat",
    "flower",
    "heart",
    "lightning",
    "planet",
    "rocket",
    "star",
    "wave",
];

/// How many of [`AVATARS`], counted from the front, are handed out as the
/// default picture of an account. Their order is part of the stable
/// mapping from user names to default avatars and must not change.
pub const DEFAULT_AVATARS: usize = 12;

/// Where the packaged avatars (256 px PNGs) are installed.
pub const AVATAR_DIR: &str = "/usr/share/pinkstaros/avatars";

/// Index into [`AVATARS`] for a user name: FNV-1a (32 bit) of the UTF-8
/// bytes modulo [`DEFAULT_AVATARS`]. Deterministic across runs, machines
/// and Rust versions, unlike `std::hash`.
pub fn default_avatar_index(user_name: &str) -> usize {
    let mut h: u32 = 0x811c_9dc5;
    for b in user_name.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    (h as usize) % DEFAULT_AVATARS
}

/// Avatar name for a user name.
pub fn default_avatar(user_name: &str) -> &'static str {
    AVATARS[default_avatar_index(user_name)]
}

/// Path of the default avatar PNG in `dir`.
pub fn default_avatar_path(dir: &Path, user_name: &str) -> PathBuf {
    dir.join(format!("{}.png", default_avatar(user_name)))
}

/// The picture a user put into the home directory, the fallback every
/// desktop reads when AccountsService has none.
pub const FACE_FILE: &str = ".face";

/// `~/.face` of `home`, if it is a file.
pub fn face_file(home: &Path) -> Option<PathBuf> {
    let path = home.join(FACE_FILE);
    (!home.as_os_str().is_empty() && path.is_file()).then_some(path)
}

/// The profile picture of a user: the one AccountsService names, then
/// `~/.face`. `None` means the default avatar.
pub fn avatar_file(account_icon: Option<&Path>, home: &Path) -> Option<PathBuf> {
    account_icon
        .filter(|p| p.is_file())
        .map(Path::to_path_buf)
        .or_else(|| face_file(home))
}

/// A user that may log in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAccount {
    /// Login name.
    pub name: String,
    /// Numeric user ID.
    pub uid: u32,
    /// Full name; empty when unknown.
    pub real_name: String,
    /// Profile picture chosen by the user, if it exists.
    pub icon_file: Option<PathBuf>,
    /// Password login is locked.
    pub locked: bool,
    /// System account (hidden on the login screen).
    pub system_account: bool,
    /// Home directory.
    pub home: PathBuf,
    /// Login shell.
    pub shell: PathBuf,
}

impl UserAccount {
    /// Real name, or the login name when no real name is set.
    pub fn display_name(&self) -> &str {
        if self.real_name.trim().is_empty() {
            &self.name
        } else {
            &self.real_name
        }
    }

    /// Default avatar name for this user.
    pub fn default_avatar(&self) -> &'static str {
        default_avatar(&self.name)
    }

    /// Shown on the login screen: no system accounts, no locked accounts.
    pub fn is_listed(&self) -> bool {
        !self.system_account && !self.locked
    }
}

/// Where a user list came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserSource {
    /// AccountsService on the system bus.
    AccountsService,
    /// The password database (`getpwent`), AccountsService was unavailable.
    Passwd,
}

/// UID limits for regular users from `/etc/login.defs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginDefs {
    /// `UID_MIN`.
    pub uid_min: u32,
    /// `UID_MAX`.
    pub uid_max: u32,
}

impl Default for LoginDefs {
    /// The shadow-utils defaults.
    fn default() -> Self {
        Self {
            uid_min: 1000,
            uid_max: 60000,
        }
    }
}

impl LoginDefs {
    /// Parses the `KEY value` format of login.defs; unknown or broken lines
    /// are ignored, missing keys keep their defaults.
    pub fn parse(text: &str) -> Self {
        let mut defs = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            let (Some(key), Some(value)) = (parts.next(), parts.next()) else {
                continue;
            };
            let Ok(n) = value.parse::<u32>() else {
                continue;
            };
            match key {
                "UID_MIN" => defs.uid_min = n,
                "UID_MAX" => defs.uid_max = n,
                _ => {}
            }
        }
        if defs.uid_min > defs.uid_max {
            return Self::default();
        }
        defs
    }

    /// Reads `/etc/login.defs`; defaults when it is missing.
    pub fn load() -> Self {
        Self::load_from(Path::new("/etc/login.defs"))
    }

    /// Reads the given file; defaults when it is missing.
    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    /// True for a regular (human) UID.
    pub fn is_regular(&self, uid: u32) -> bool {
        (self.uid_min..=self.uid_max).contains(&uid)
    }
}

/// An entry of the password database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passwd {
    /// Login name.
    pub name: String,
    /// User ID.
    pub uid: u32,
    /// Primary group ID.
    pub gid: u32,
    /// GECOS field.
    pub gecos: String,
    /// Home directory.
    pub home: PathBuf,
    /// Login shell.
    pub shell: PathBuf,
}

impl Passwd {
    /// The full name: first comma separated GECOS field.
    pub fn real_name(&self) -> &str {
        self.gecos.split(',').next().unwrap_or_default()
    }

    /// True when the shell refuses interactive logins.
    pub fn has_nologin_shell(&self) -> bool {
        let shell = self.shell.to_string_lossy();
        shell.is_empty() || shell.ends_with("/nologin") || shell.ends_with("/false")
    }

    /// # Safety
    /// `pw` must point to a valid `struct passwd` whose strings stay alive
    /// for the duration of the call.
    unsafe fn from_raw(pw: *const libc::passwd) -> Option<Self> {
        // SAFETY: caller contract; all string fields are NUL-terminated C
        // strings or null.
        unsafe {
            let pw = &*pw;
            let s = |p: *const libc::c_char| {
                if p.is_null() {
                    String::new()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            let name = s(pw.pw_name);
            if name.is_empty() {
                return None;
            }
            Some(Self {
                name,
                uid: pw.pw_uid,
                gid: pw.pw_gid,
                gecos: s(pw.pw_gecos),
                home: PathBuf::from(s(pw.pw_dir)),
                shell: PathBuf::from(s(pw.pw_shell)),
            })
        }
    }
}

/// `getpwent` iterates with hidden global state; one iteration at a time.
static PWENT_LOCK: Mutex<()> = Mutex::new(());

/// All entries of the password database (local files and NSS sources).
pub fn all_passwd() -> Vec<Passwd> {
    let _guard = PWENT_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut out = Vec::new();
    // SAFETY: setpwent/getpwent/endpwent are used under PWENT_LOCK, so no
    // other thread of this library iterates at the same time; each entry is
    // copied before the next getpwent call overwrites the static buffer.
    unsafe {
        libc::setpwent();
        loop {
            let pw = libc::getpwent();
            if pw.is_null() {
                break;
            }
            if let Some(p) = Passwd::from_raw(pw) {
                out.push(p);
            }
        }
        libc::endpwent();
    }
    out
}

/// Looks up one user by name (thread safe `getpwnam_r`).
pub fn lookup_user(name: &str) -> Option<Passwd> {
    let cname = CString::new(name).ok()?;
    let mut buf = vec![0u8; 4096];
    loop {
        // SAFETY: zeroed passwd is a valid out-parameter value; the buffer
        // is valid for its length; `result` is checked before use and the
        // entry is copied while `buf` is alive.
        unsafe {
            let mut pwd: libc::passwd = std::mem::zeroed();
            let mut result: *mut libc::passwd = std::ptr::null_mut();
            let rc = libc::getpwnam_r(
                cname.as_ptr(),
                &mut pwd,
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &mut result,
            );
            if rc == libc::ERANGE && buf.len() < (1 << 20) {
                buf.resize(buf.len() * 2, 0);
                continue;
            }
            if rc != 0 || result.is_null() {
                return None;
            }
            return Passwd::from_raw(result);
        }
    }
}

/// Group IDs of a user (primary plus supplementary, `getgrouplist`).
pub fn group_list(name: &str, primary_gid: u32) -> Vec<u32> {
    let Ok(cname) = CString::new(name) else {
        return vec![primary_gid];
    };
    let mut n: libc::c_int = 64;
    loop {
        let mut groups = vec![0 as libc::gid_t; n as usize];
        let mut count = n;
        // SAFETY: `groups` holds `count` elements; getgrouplist writes at
        // most that many and updates `count` with the real number.
        let rc = unsafe {
            libc::getgrouplist(cname.as_ptr(), primary_gid, groups.as_mut_ptr(), &mut count)
        };
        if rc >= 0 {
            groups.truncate(count.max(0) as usize);
            return groups;
        }
        if count <= n || n >= 65536 {
            return vec![primary_gid];
        }
        n = count;
    }
}

/// Regular users from the password database.
pub fn passwd_users(defs: &LoginDefs) -> Vec<UserAccount> {
    let mut users: Vec<UserAccount> = all_passwd()
        .into_iter()
        .filter(|p| defs.is_regular(p.uid) && !p.has_nologin_shell())
        .map(|p| UserAccount {
            real_name: p.real_name().to_owned(),
            name: p.name,
            uid: p.uid,
            // Without AccountsService the picture is `~/.face`. Other
            // users' homes may be closed; then it is the default avatar.
            icon_file: face_file(&p.home),
            // The shadow database is not readable without privileges; PAM
            // still refuses locked accounts at login.
            locked: false,
            system_account: false,
            home: p.home,
            shell: p.shell,
        })
        .collect();
    users.sort_by(|a, b| a.name.cmp(&b.name));
    users.dedup_by(|a, b| a.name == b.name);
    users
}

/// Users for the login screen: AccountsService when it answers, otherwise
/// the password database. System and locked accounts are left out.
#[cfg(feature = "accounts")]
pub fn login_users() -> (Vec<UserAccount>, UserSource) {
    match accounts::AccountsService::connect().and_then(|a| a.list_cached_users()) {
        Ok(mut users) => {
            users.retain(UserAccount::is_listed);
            users.sort_by(|a, b| a.name.cmp(&b.name));
            (users, UserSource::AccountsService)
        }
        Err(e) => {
            tracing::debug!(error = %e, "AccountsService not available, reading passwd");
            (passwd_users(&LoginDefs::load()), UserSource::Passwd)
        }
    }
}

/// Raw AccountsService user properties, decoupled from D-Bus types.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserProperties {
    /// `UserName`.
    pub user_name: String,
    /// `Uid`.
    pub uid: u64,
    /// `RealName`.
    pub real_name: String,
    /// `IconFile`.
    pub icon_file: String,
    /// `Locked`.
    pub locked: bool,
    /// `SystemAccount`.
    pub system_account: bool,
    /// `HomeDirectory`.
    pub home_directory: String,
    /// `Shell`.
    pub shell: String,
}

impl UserProperties {
    /// Converts to an account. AccountsService reports an icon path even
    /// when the file does not exist; `icon_exists` decides whether it is
    /// kept. Returns `None` for unusable records (empty name, UID overflow).
    pub fn into_account(self, icon_exists: impl Fn(&Path) -> bool) -> Option<UserAccount> {
        if self.user_name.is_empty() {
            return None;
        }
        let uid = u32::try_from(self.uid).ok()?;
        let icon = PathBuf::from(&self.icon_file);
        let home = PathBuf::from(&self.home_directory);
        let icon_file = (!self.icon_file.is_empty() && icon.is_absolute() && icon_exists(&icon))
            .then_some(icon)
            .or_else(|| face_file(&home));
        Some(UserAccount {
            name: self.user_name,
            uid,
            real_name: self.real_name,
            icon_file,
            locked: self.locked,
            system_account: self.system_account,
            home: PathBuf::from(self.home_directory),
            shell: PathBuf::from(self.shell),
        })
    }
}

/// AccountsService client (`org.freedesktop.Accounts`).
#[cfg(feature = "accounts")]
pub mod accounts {
    use std::collections::HashMap;
    use std::fmt;
    use std::path::Path;

    use zbus::{Connection, OwnedObjectPath, OwnedVariant, Proxy};

    use super::{UserAccount, UserProperties};

    const DEST: &str = "org.freedesktop.Accounts";
    const PATH: &str = "/org/freedesktop/Accounts";
    const IFACE: &str = "org.freedesktop.Accounts";
    const USER_IFACE: &str = "org.freedesktop.Accounts.User";
    const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

    /// Errors of the AccountsService client.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum AccountsError {
        /// No system bus or no AccountsService on it.
        Unavailable(String),
        /// A call failed (unknown user, permission denied ...).
        Call(String),
    }

    impl fmt::Display for AccountsError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::Unavailable(m) => write!(f, "AccountsService not available: {m}"),
                Self::Call(m) => write!(f, "AccountsService call failed: {m}"),
            }
        }
    }

    impl std::error::Error for AccountsError {}

    fn classify(e: zbus::Error) -> AccountsError {
        let text = e.to_string();
        let unavailable = matches!(e, zbus::Error::InputOutput(_) | zbus::Error::Address(_))
            || text.contains("ServiceUnknown")
            || text.contains("NameHasNoOwner");
        if unavailable {
            AccountsError::Unavailable(text)
        } else {
            AccountsError::Call(text)
        }
    }

    /// A connection to AccountsService on the system bus.
    #[derive(Debug, Clone)]
    pub struct AccountsService {
        conn: Connection,
    }

    fn prop_str(props: &HashMap<String, OwnedVariant>, key: &str) -> String {
        props
            .get(key)
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or_default()
            .to_owned()
    }

    fn prop_bool(props: &HashMap<String, OwnedVariant>, key: &str) -> bool {
        props
            .get(key)
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false)
    }

    impl AccountsService {
        /// Connects to the system bus and checks that AccountsService
        /// answers (it is D-Bus activated, so this may start it).
        pub fn connect() -> Result<Self, AccountsError> {
            zbus::block_on(async {
                let conn = Connection::system()
                    .await
                    .map_err(|e| AccountsError::Unavailable(e.to_string()))?;
                let proxy = Proxy::new(&conn, DEST, PATH, PROPS_IFACE)
                    .await
                    .map_err(classify)?;
                // A cheap call that fails fast when the service is missing.
                let _: OwnedVariant = proxy
                    .call("Get", &(IFACE, "DaemonVersion"))
                    .await
                    .map_err(classify)?;
                Ok(Self { conn })
            })
        }

        async fn user_at(&self, path: &OwnedObjectPath) -> Result<UserAccount, AccountsError> {
            let proxy = Proxy::new(&self.conn, DEST, path.as_str(), PROPS_IFACE)
                .await
                .map_err(classify)?;
            let props: HashMap<String, OwnedVariant> = proxy
                .call("GetAll", &(USER_IFACE,))
                .await
                .map_err(classify)?;
            let raw = UserProperties {
                user_name: prop_str(&props, "UserName"),
                uid: props
                    .get("Uid")
                    .and_then(|v| u64::try_from(v).ok())
                    .unwrap_or(u64::MAX),
                real_name: prop_str(&props, "RealName"),
                icon_file: prop_str(&props, "IconFile"),
                locked: prop_bool(&props, "Locked"),
                system_account: prop_bool(&props, "SystemAccount"),
                home_directory: prop_str(&props, "HomeDirectory"),
                shell: prop_str(&props, "Shell"),
            };
            raw.into_account(Path::is_file)
                .ok_or_else(|| AccountsError::Call(format!("unusable user record at {path}")))
        }

        async fn find_path(&self, name: &str) -> Result<OwnedObjectPath, AccountsError> {
            let proxy = Proxy::new(&self.conn, DEST, PATH, IFACE)
                .await
                .map_err(classify)?;
            proxy
                .call("FindUserByName", &(name,))
                .await
                .map_err(classify)
        }

        /// `ListCachedUsers`: the users AccountsService shows on login
        /// screens (regular users that have logged in or exist locally).
        pub fn list_cached_users(&self) -> Result<Vec<UserAccount>, AccountsError> {
            zbus::block_on(async {
                let proxy = Proxy::new(&self.conn, DEST, PATH, IFACE)
                    .await
                    .map_err(classify)?;
                let paths: Vec<OwnedObjectPath> =
                    proxy.call("ListCachedUsers", &()).await.map_err(classify)?;
                let mut users = Vec::with_capacity(paths.len());
                for path in &paths {
                    match self.user_at(path).await {
                        Ok(u) => users.push(u),
                        Err(e) => tracing::debug!(error = %e, "skipping user"),
                    }
                }
                Ok(users)
            })
        }

        /// One user by login name (`FindUserByName`).
        pub fn find_user(&self, name: &str) -> Result<UserAccount, AccountsError> {
            zbus::block_on(async {
                let path = self.find_path(name).await?;
                self.user_at(&path).await
            })
        }

        /// `SetIconFile`: sets the profile picture. AccountsService copies
        /// the image; polkit decides whether the caller may change it (a
        /// user may change their own picture).
        pub fn set_icon_file(&self, name: &str, image: &Path) -> Result<(), AccountsError> {
            let image = image
                .to_str()
                .ok_or_else(|| AccountsError::Call("image path is not UTF-8".into()))?;
            zbus::block_on(async {
                let path = self.find_path(name).await?;
                let proxy = Proxy::new(&self.conn, DEST, path.as_str(), USER_IFACE)
                    .await
                    .map_err(classify)?;
                let () = proxy
                    .call("SetIconFile", &(image,))
                    .await
                    .map_err(classify)?;
                Ok(())
            })
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn avatar_mapping_is_stable() {
        // Fixed expectations: changing the hash would change everybody's
        // default picture.
        assert_eq!(default_avatar_index(""), 0x811c_9dc5 % 12);
        let a = default_avatar_index("moritz");
        assert_eq!(a, default_avatar_index("moritz"));
        assert!(a < DEFAULT_AVATARS && DEFAULT_AVATARS <= AVATARS.len());
        let spread: std::collections::HashSet<usize> =
            ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]
                .iter()
                .map(|n| default_avatar_index(n))
                .collect();
        assert!(spread.len() > 3);
        assert_eq!(
            default_avatar_path(Path::new("/x"), "moritz"),
            PathBuf::from(format!("/x/{}.png", default_avatar("moritz")))
        );
    }

    #[test]
    fn avatar_names_match_assets() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icons/avatars");
        let mut found: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| {
                let p = e.ok()?.path();
                (p.extension()? == "svg").then(|| p.file_stem()?.to_str().map(str::to_owned))?
            })
            .collect();
        found.sort();
        let mut listed = AVATARS.to_vec();
        listed.sort_unstable();
        assert_eq!(found, listed);
    }

    #[test]
    fn login_defs_parse() {
        let d = LoginDefs::parse("# c\nUID_MIN\t\t 500\nUID_MAX 2000\nFOO bar\nUID_MIN\n");
        assert_eq!(
            d,
            LoginDefs {
                uid_min: 500,
                uid_max: 2000
            }
        );
        assert!(d.is_regular(500) && d.is_regular(2000) && !d.is_regular(2001));
        assert_eq!(
            LoginDefs::parse("UID_MIN 9\nUID_MAX 3"),
            LoginDefs::default()
        );
        assert_eq!(
            LoginDefs::load_from(Path::new("/nonexistent/login.defs")),
            LoginDefs::default()
        );
    }

    #[test]
    fn display_name_falls_back() {
        let mut u = UserAccount {
            name: "x".into(),
            uid: 1000,
            real_name: " ".into(),
            icon_file: None,
            locked: false,
            system_account: false,
            home: "/home/x".into(),
            shell: "/bin/sh".into(),
        };
        assert_eq!(u.display_name(), "x");
        u.real_name = "Xaver".into();
        assert_eq!(u.display_name(), "Xaver");
        assert!(u.is_listed());
        u.system_account = true;
        assert!(!u.is_listed());
    }

    #[test]
    fn properties_convert() {
        let p = UserProperties {
            user_name: "anna".into(),
            uid: 1001,
            real_name: "Anna".into(),
            icon_file: "/var/lib/AccountsService/icons/anna".into(),
            ..Default::default()
        };
        let a = p.clone().into_account(|_| true).unwrap();
        assert_eq!(a.uid, 1001);
        assert!(a.icon_file.is_some());
        assert!(p
            .clone()
            .into_account(|_| false)
            .unwrap()
            .icon_file
            .is_none());
        // Without a picture at AccountsService, `~/.face` is the picture.
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(FACE_FILE), b"png").unwrap();
        let with_home = UserProperties {
            home_directory: home.path().to_string_lossy().into_owned(),
            ..p.clone()
        };
        assert_eq!(
            with_home.into_account(|_| false).unwrap().icon_file,
            Some(home.path().join(FACE_FILE))
        );
        assert_eq!(
            avatar_file(Some(Path::new("/gibt/es/nicht")), home.path()),
            Some(home.path().join(FACE_FILE))
        );
        assert_eq!(face_file(Path::new("")), None);
        let bad = UserProperties {
            uid: u64::MAX,
            ..p.clone()
        };
        assert!(bad.into_account(|_| true).is_none());
        let unnamed = UserProperties {
            user_name: String::new(),
            ..p
        };
        assert!(unnamed.into_account(|_| true).is_none());
    }

    #[test]
    fn gecos_and_shells() {
        let p = Passwd {
            name: "u".into(),
            uid: 1000,
            gid: 1000,
            gecos: "Full Name,Room,,".into(),
            home: "/home/u".into(),
            shell: "/usr/sbin/nologin".into(),
        };
        assert_eq!(p.real_name(), "Full Name");
        assert!(p.has_nologin_shell());
    }

    #[cfg(feature = "accounts")]
    #[test]
    fn login_users_never_lists_system_accounts() {
        // Works with and without AccountsService on the test machine.
        let (users, _source) = login_users();
        assert!(users.iter().all(UserAccount::is_listed));
        assert!(users.iter().all(|u| u.uid != 0));
    }

    #[test]
    fn passwd_lookup_finds_root() {
        let root = lookup_user("root").unwrap();
        assert_eq!(root.uid, 0);
        assert!(lookup_user("no-such-user-orbit-test").is_none());
        assert!(all_passwd().iter().any(|p| p.uid == 0));
        assert!(group_list("root", 0).contains(&0));
        // root is never a regular user.
        assert!(passwd_users(&LoginDefs::default())
            .iter()
            .all(|u| u.uid != 0));
    }
}
