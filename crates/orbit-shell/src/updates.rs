// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Whether there is something to upgrade. PinkPkg is asked, without root
//! and without the network (`pinkpkg pending --json` reads the lists a
//! timer of its package fetches): a while after the start, every half hour,
//! and at once when something says that the answer has changed.

use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

const PINKPKG: &str = "/usr/bin/pinkpkg";
/// The first look waits until the session has settled.
const FIRST: Duration = Duration::from_secs(45);
const AGAIN: Duration = Duration::from_secs(30 * 60);

/// What an upgrade would bring.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pending {
    /// Projects of PinkStarOS: name, the version they go to, packages.
    pub projects: Vec<(String, String, usize)>,
    /// Packages of Debian.
    pub debian: usize,
}

impl Pending {
    pub fn count(&self) -> usize {
        self.debian + self.projects.iter().map(|p| p.2).sum::<usize>()
    }
}

/// Reads the answer of `pinkpkg pending --json`.
pub fn parse(text: &str) -> Option<Pending> {
    let line = text.lines().rev().find(|l| l.starts_with('{'))?;
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    if v.get("schema")?.as_str()? != "pinkpkg-pending-v1" {
        return None;
    }
    let mut pending = Pending {
        debian: v.get("debian")?.as_array()?.len(),
        ..Pending::default()
    };
    for item in v.get("pinkstaros")?.as_array()? {
        let project = item.get("project")?.as_str()?;
        let version = item.get("available")?.as_str()?;
        match pending.projects.iter_mut().find(|p| p.0 == project) {
            Some(found) => found.2 += 1,
            None => pending
                .projects
                .push((project.to_owned(), version.to_owned(), 1)),
        }
    }
    Some(pending)
}

fn ask() -> Option<Pending> {
    let out = Command::new(PINKPKG)
        .args(["pending", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse(&String::from_utf8_lossy(&out.stdout))
}

type Tell = Box<dyn Fn(Pending) -> bool + Send>;

/// Takes the answers, from the thread that looks.
#[derive(Clone, Default)]
pub struct UpdatesListener(Arc<Mutex<Option<Tell>>>);

impl UpdatesListener {
    /// `tell` gets every answer; returning false ends the looking.
    pub fn set(&self, tell: impl Fn(Pending) -> bool + Send + 'static) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(tell));
    }
}

/// The thread that looks for updates. Without PinkPkg it never tells
/// anything.
pub struct Watch {
    listener: UpdatesListener,
    kick: Sender<()>,
}

impl Watch {
    pub fn start() -> Watch {
        let listener = UpdatesListener::default();
        let (kick, kicked) = mpsc::channel::<()>();
        let to = listener.clone();
        let spawned = std::thread::Builder::new()
            .name("orbit-updates".into())
            .spawn(move || {
                let mut wait = FIRST;
                loop {
                    match kicked.recv_timeout(wait) {
                        Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    wait = AGAIN;
                    if !std::path::Path::new(PINKPKG).exists() {
                        continue;
                    }
                    let Some(pending) = ask() else {
                        continue;
                    };
                    let guard = to.0.lock().unwrap_or_else(PoisonError::into_inner);
                    if guard.as_ref().is_some_and(|tell| !tell(pending)) {
                        return;
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "updates are not looked for");
        }
        Watch { listener, kick }
    }

    pub fn listener(&self) -> UpdatesListener {
        self.listener.clone()
    }

    /// Asks again at once.
    pub fn look_now(&self) {
        let _ = self.kick.send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_of_pinkpkg_is_counted_by_project() {
        let text = r#"{"checked":1797000000,"debian":[{"available":"1.0-2","installed":"1.0-1","package":"libfoo"}],"pinkstaros":[{"available":"1.4.0","installed":"1.3.1","package":"orbit-shell","project":"orbit"},{"available":"1.4.0","installed":"1.3.1","package":"orbit-komet","project":"orbit"},{"available":"1.3.5","installed":"1.3.4","package":"zenit","project":"zenit"}],"schema":"pinkpkg-pending-v1"}"#;
        let Some(p) = parse(text) else {
            panic!("not read");
        };
        assert_eq!(p.count(), 4);
        assert_eq!(p.debian, 1);
        assert_eq!(
            p.projects,
            vec![
                ("orbit".to_owned(), "1.4.0".to_owned(), 2),
                ("zenit".to_owned(), "1.3.5".to_owned(), 1)
            ]
        );
        let none = r#"{"checked":null,"debian":[],"pinkstaros":[],"schema":"pinkpkg-pending-v1"}"#;
        assert_eq!(parse(none).map(|p| p.count()), Some(0));
        // An older PinkPkg prints its help, another program anything.
        assert_eq!(parse("Usage: pinkpkg"), None);
        assert_eq!(
            parse(r#"{"schema":"something-else","debian":[],"pinkstaros":[]}"#),
            None
        );
    }
}
