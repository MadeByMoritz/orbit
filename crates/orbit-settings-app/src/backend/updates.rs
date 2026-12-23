// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Updates of the system through PinkPkg: what an upgrade would bring
//! (`pinkpkg pending --json`), fetching the lists, and the upgrade itself,
//! which runs in a terminal where apt can ask its questions.

use std::process::{Command, Stdio};

use orbit_i18n::tr;
use serde::Deserialize;

const PINKPKG: &str = "/usr/bin/pinkpkg";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// Ask what an upgrade would bring.
    Look,
    /// Fetch the lists (asks for the password), then look.
    Refresh,
    /// Upgrade in a terminal window, then look.
    Upgrade,
}

/// One package an upgrade would bring.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Item {
    /// The project of PinkStarOS it belongs to; empty for Debian.
    #[serde(default)]
    pub project: String,
    pub package: String,
    #[serde(default)]
    pub installed: String,
    pub available: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Report {
    #[serde(default)]
    schema: String,
    /// When the lists were fetched, seconds since 1970; none without lists.
    #[serde(default)]
    pub checked: Option<u64>,
    #[serde(default)]
    pub pinkstaros: Vec<Item>,
    #[serde(default)]
    pub debian: Vec<Item>,
    /// Sanctuary keeps a restore point before apt changes anything.
    #[serde(skip)]
    pub restore_points: bool,
    /// The desktop itself was upgraded just now.
    #[serde(skip)]
    pub desktop_changed: bool,
}

impl Report {
    pub fn count(&self) -> usize {
        self.pinkstaros.len() + self.debian.len()
    }

    /// The projects of PinkStarOS with something new, each with the
    /// version it goes to and the number of its packages.
    pub fn projects(&self) -> Vec<(String, String, usize)> {
        let mut out: Vec<(String, String, usize)> = Vec::new();
        for item in &self.pinkstaros {
            match out.iter_mut().find(|(name, _, _)| *name == item.project) {
                Some(found) => found.2 += 1,
                None => out.push((item.project.clone(), item.available.clone(), 1)),
            }
        }
        out
    }
}

pub fn decode(bytes: &[u8]) -> Result<Report, String> {
    let line = String::from_utf8_lossy(bytes);
    let json = line.lines().rev().find(|l| l.starts_with('{'));
    let report: Report = json
        .and_then(|l| serde_json::from_str(l).ok())
        .ok_or_else(|| tr("PinkPkg 1.2 oder neuer wird benötigt.").to_owned())?;
    if report.schema != "pinkpkg-pending-v1" {
        return Err(tr("PinkPkg 1.2 oder neuer wird benötigt.").into());
    }
    Ok(report)
}

fn look() -> Result<Report, String> {
    let out = Command::new(PINKPKG)
        .args(["pending", "--json"])
        .stdin(Stdio::null())
        .output()
        .map_err(|_| tr("PinkPkg ist nicht installiert.").to_owned())?;
    let mut report = decode(&out.stdout)?;
    report.restore_points = std::path::Path::new("/etc/apt/apt.conf.d/85sanctuary").exists();
    Ok(report)
}

/// The command the terminal runs for the upgrade: fetch the lists, upgrade,
/// and stay open until a key so that the result can be read.
pub fn upgrade_script(done: &str) -> String {
    format!(
        "sudo {PINKPKG} update && sudo {PINKPKG} upgrade; echo; printf '%s ' \"{done}\"; read -r _"
    )
}

pub fn run(op: Operation, demo: bool) -> Result<Report, String> {
    if demo {
        if op != Operation::Look {
            return Err(tr("In der Vorschau wird nichts geändert.").into());
        }
        return Ok(Report {
            schema: "pinkpkg-pending-v1".into(),
            checked: Some(1_797_000_000),
            pinkstaros: ["orbit-shell", "orbit-komet", "orbit-settings"]
                .iter()
                .map(|p| Item {
                    project: "orbit".into(),
                    package: (*p).into(),
                    installed: "1.3.1".into(),
                    available: "1.4.0".into(),
                })
                .collect(),
            debian: vec![Item {
                project: String::new(),
                package: "libc6".into(),
                installed: "2.41-12".into(),
                available: "2.41-13".into(),
            }],
            restore_points: true,
            desktop_changed: false,
        });
    }
    let before = match op {
        Operation::Look => None,
        Operation::Refresh => {
            let result = Command::new("/usr/bin/pkexec")
                .args([PINKPKG, "update"])
                .stdin(Stdio::null())
                .output()
                .map_err(|e| e.to_string())?;
            if !result.status.success() {
                if matches!(result.status.code(), Some(126 | 127)) {
                    return Err(tr("Keine Berechtigung oder Vorgang abgebrochen.").into());
                }
                tracing::warn!(
                    "pinkpkg update: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                return Err(tr("Die Listen ließen sich nicht holen. Netzwerk prüfen.").into());
            }
            None
        }
        Operation::Upgrade => {
            let before = look().ok();
            let lang = if orbit_i18n::language() == orbit_i18n::Language::German {
                "de_DE.UTF-8"
            } else {
                "en_US.UTF-8"
            };
            let script = upgrade_script(tr("Fertig. Die Eingabetaste schließt das Fenster."));
            let status = Command::new("/usr/bin/komet")
                .args([
                    "--title",
                    tr("PinkStarOS aktualisieren"),
                    "-e",
                    "/bin/sh",
                    "-c",
                    &script,
                ])
                .env("LANG", lang)
                .status()
                .map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(
                    tr("Das Terminal für das Update konnte nicht gestartet werden.").into(),
                );
            }
            before
        }
    };
    let mut report = look()?;
    // The desktop went to a new version: it runs after the next sign-in.
    report.desktop_changed = before.is_some_and(|b| {
        let had = |r: &Report| r.pinkstaros.iter().any(|i| i.project == "orbit");
        had(&b) && !had(&report)
    });
    if op == Operation::Upgrade {
        // The bar shows the number of updates; tell it to count again.
        let _ = Command::new("/usr/bin/orbitctl")
            .args(["action", "emit updates-changed"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_never_changes_the_host() {
        assert!(run(Operation::Look, true).is_ok());
        assert!(run(Operation::Refresh, true).is_err());
        assert!(run(Operation::Upgrade, true).is_err());
    }

    #[test]
    fn the_answer_of_pinkpkg_is_read() {
        let text = br#"some line before
{"checked":1797000000,"debian":[{"available":"1.0-2","installed":"1.0-1","package":"libfoo"}],"pinkstaros":[{"available":"1.4.0","installed":"1.3.1","package":"orbit-shell","project":"orbit"},{"available":"1.4.0","installed":"1.3.1","package":"orbit-komet","project":"orbit"},{"available":"1.3.5","installed":"1.3.4","package":"zenit","project":"zenit"}],"schema":"pinkpkg-pending-v1"}
"#;
        let Ok(r) = decode(text) else {
            panic!("not read");
        };
        assert_eq!(r.count(), 4);
        assert_eq!(r.checked, Some(1_797_000_000));
        assert_eq!(
            r.projects(),
            vec![
                ("orbit".to_owned(), "1.4.0".to_owned(), 2),
                ("zenit".to_owned(), "1.3.5".to_owned(), 1)
            ]
        );
        // An older PinkPkg answers with its help, or something else.
        assert!(decode(b"Usage: pinkpkg").is_err());
        assert!(decode(br#"{"schema":"other"}"#).is_err());
    }

    #[test]
    fn the_upgrade_runs_both_steps_and_waits() {
        let s = upgrade_script("Fertig.");
        assert!(s.starts_with("sudo /usr/bin/pinkpkg update && sudo /usr/bin/pinkpkg upgrade;"));
        assert!(s.ends_with("read -r _"));
    }
}
