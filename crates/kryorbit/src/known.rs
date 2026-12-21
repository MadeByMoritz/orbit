// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Names and icons for programs, and which collected keys belong to the
//! programs that say so only in their own way.
use crate::{identity::Identity, vault::Entry};
use orbit_xdg::{AppIndex, BaseDirs, Env};
use std::path::Path;

/// A program whose keys can be recognised.
pub struct Known {
    pub name: &'static str,
    pub path: &'static str,
    icon: &'static str,
    /// `application` of its Secret Service items.
    application: &'static str,
    /// The ID portals file its key under.
    pub portal: &'static str,
}
/// ChatGPT is built on Chromium and uses Chromium's names for its keys.
pub const KNOWN: &[Known] = &[
    Known {
        name: "Google Chrome",
        path: "/opt/google/chrome/chrome",
        icon: "google-chrome",
        application: "chrome",
        portal: "com.google.Chrome",
    },
    Known {
        name: "Chromium",
        path: "/usr/lib/chromium/chromium",
        icon: "chromium",
        application: "chromium",
        portal: "org.chromium.Chromium",
    },
    Known {
        name: "ChatGPT",
        path: "/usr/lib/chatgpt/ChatGPT",
        icon: "chatgpt",
        application: "chromium",
        portal: "org.chromium.Chromium",
    },
    Known {
        name: "Claude",
        path: "/usr/lib/claude-desktop/claude-desktop",
        icon: "claude-desktop",
        application: "Claude",
        portal: "com.anthropic.Claude",
    },
];
impl Known {
    pub fn installed(&self) -> bool {
        Path::new(self.path).is_file()
    }
    pub fn owns(&self, e: &Entry) -> bool {
        e.attrs().is_some_and(|a| {
            let is = |k: &str, v: &str| a.get(k).is_some_and(|x| x == v);
            is("application", self.application) || is("app_id", self.portal)
        })
    }
}
/// A collected key that names this program as its owner.
pub fn belongs(identity: &Identity, e: &Entry) -> bool {
    match identity {
        Identity::Flatpak(id) => e
            .attrs()
            .is_some_and(|a| a.get("app_id").is_some_and(|x| x == id)),
        _ => KNOWN
            .iter()
            .any(|k| identity.path() == Some(Path::new(k.path)) && k.owns(e)),
    }
}
/// How a program is shown to the user.
pub struct Shown {
    pub name: String,
    pub icon: String,
}
/// The path below always stays visible as well, a menu entry could lie.
pub fn describe(identity: &Identity) -> Shown {
    if let Some(k) = KNOWN
        .iter()
        .find(|k| identity.path() == Some(Path::new(k.path)))
    {
        return Shown {
            name: k.name.into(),
            icon: k.icon.into(),
        };
    }
    let index = AppIndex::load(&BaseDirs::from_process(), &Env::from_process());
    let found = match identity {
        Identity::Flatpak(id) => index.get(&format!("{id}.desktop")),
        _ => index.all().iter().find(|e| {
            let program = e.exec.as_deref().and_then(|x| x.split_whitespace().next());
            let real = program.and_then(|p| {
                if p.starts_with('/') {
                    Path::new(p).canonicalize().ok()
                } else {
                    Path::new("/usr/bin").join(p).canonicalize().ok()
                }
            });
            real.is_some() && real.as_deref() == identity.path()
        }),
    };
    Shown {
        name: found.map_or_else(|| identity.fallback_name(), |e| e.name.clone()),
        icon: found
            .and_then(|e| e.icon.clone())
            .unwrap_or_else(|| "application-x-executable".into()),
    }
}
