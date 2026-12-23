// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Updates: what is new for PinkStarOS and Debian, and one button that
//! brings it in.

use super::{Ctx, Page};
use crate::backend::{
    updates::{Operation, Report},
    Done, Job,
};
use crate::ui::form::Builder;
use orbit_i18n::tr;
use orbit_kit::widgets::Button;
use orbit_kit::{Action, ActionKind, App, WidgetId};

/// Packages of Debian that are listed by name before the rest is counted.
const SHOWN: usize = 8;

#[derive(Default)]
pub struct Updates {
    report: Option<Result<Report, String>>,
    busy: Option<Operation>,
    buttons: Vec<(WidgetId, Operation)>,
    details: Option<WidgetId>,
    expanded: bool,
}

impl Updates {
    fn start(&mut self, cx: &mut Ctx<'_>, op: Operation) {
        self.busy = Some(op);
        cx.out.jobs.push(Job::Updates(op));
    }

    fn button(&mut self, b: &mut Builder<'_>, parent: WidgetId, button: Button, op: Operation) {
        let id = b.add(parent, button);
        self.buttons.push((id, op));
    }
}

/// When the lists were fetched, in words.
fn checked_text(checked: Option<u64>) -> String {
    let Some(at) = checked else {
        return tr("Es wurde noch nie nach Updates gesucht.").into();
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let minutes = now.saturating_sub(at) / 60;
    match minutes {
        0..=1 => tr("Zuletzt gesucht: gerade eben").into(),
        2..=119 => tr!("Zuletzt gesucht: vor {n} Minuten", n = minutes),
        120..=2879 => tr!("Zuletzt gesucht: vor {n} Stunden", n = minutes / 60),
        _ => tr!("Zuletzt gesucht: vor {n} Tagen", n = minutes / 1440),
    }
}

impl Page for Updates {
    fn build(&mut self, b: &mut Builder<'_>, page: WidgetId, cx: &mut Ctx<'_>) {
        self.buttons.clear();
        self.details = None;
        let s = b.section(page, tr("Aktualisierung"));
        let row = b.row(s, "updates.state");
        if self.report.is_none() && self.busy.is_none() {
            self.start(cx, Operation::Look);
        }
        if let Some(op) = self.busy {
            b.text(
                row,
                match op {
                    Operation::Look => tr("Es wird nachgesehen …"),
                    Operation::Refresh => {
                        tr("Die Listen werden geholt. Dafür wird das Passwort gebraucht.")
                    }
                    Operation::Upgrade => {
                        tr("Im Komet-Fenster fortfahren. Danach das Fenster schließen.")
                    }
                },
            );
            return;
        }
        let Some(result) = self.report.clone() else {
            return;
        };
        let r = match result {
            Err(e) => {
                b.text(row, &e);
                self.button(b, row, Button::new(tr("Erneut versuchen")), Operation::Look);
                return;
            }
            Ok(r) => r,
        };
        if r.desktop_changed {
            b.text(
                row,
                tr("Der Desktop wurde aktualisiert. Nach dem nächsten Anmelden läuft die neue Version."),
            );
        }
        let n = r.count();
        b.text(
            row,
            &match n {
                0 => tr("PinkStarOS ist auf dem neuesten Stand.").to_owned(),
                1 => tr("Ein Update steht bereit.").to_owned(),
                _ => tr!("{n} Updates stehen bereit.", n = n),
            },
        );
        b.hint(row, &checked_text(r.checked));
        let line = b.line(row);
        if n > 0 {
            self.button(
                b,
                line,
                Button::new(tr("Jetzt aktualisieren"))
                    .kind(orbit_kit::widgets::ButtonKind::Default),
                Operation::Upgrade,
            );
        }
        self.button(
            b,
            line,
            Button::new(tr("Nach Updates suchen")),
            Operation::Refresh,
        );

        if n > 0 {
            let s = b.section(page, tr("Was neu ist"));
            let row = b.row(s, "updates.list");
            for (project, version, packages) in r.projects() {
                b.text(
                    row,
                    &match packages {
                        1 => tr!("{name} {version}", name = project, version = version),
                        _ => tr!(
                            "{name} {version} · {n} Pakete",
                            name = project,
                            version = version,
                            n = packages
                        ),
                    },
                );
            }
            if !r.debian.is_empty() {
                b.text(
                    row,
                    &match r.debian.len() {
                        1 => tr("Debian · ein Paket").to_owned(),
                        k => tr!("Debian · {n} Pakete", n = k),
                    },
                );
                let shown = if self.expanded {
                    r.debian.len()
                } else {
                    SHOWN.min(r.debian.len())
                };
                for chunk in r.debian[..shown].chunks(4) {
                    let names: Vec<&str> = chunk.iter().map(|i| i.package.as_str()).collect();
                    b.hint(row, &names.join("  ·  "));
                }
                if r.debian.len() > SHOWN {
                    self.details = Some(b.add(
                        row,
                        Button::new(if self.expanded {
                            tr("Weniger anzeigen")
                        } else {
                            tr("Alle Pakete anzeigen")
                        }),
                    ));
                }
            }
        }

        let s = b.section(page, tr("So läuft ein Update"));
        let row = b.row(s, "updates.how");
        b.hint(
            row,
            tr("Das Update läuft in einem Komet-Fenster: Dort wird das Passwort abgefragt, und dort stellt das System Rückfragen, falls es welche hat."),
        );
        b.hint(
            row,
            if r.restore_points {
                tr("Sanctuary legt vor der ersten Änderung des Tages einen Wiederherstellungspunkt an. Geht etwas schief, lässt sich das System dorthin zurücksetzen.")
            } else {
                tr("Mit Sanctuary lässt sich vor Updates ein Wiederherstellungspunkt anlegen: sudo pinkpkg install sanctuary")
            },
        );
        b.hint(
            row,
            tr("Im Terminal macht dasselbe: sudo pinkpkg update &&&& sudo pinkpkg upgrade"),
        );
    }

    fn action(&mut self, _app: &mut App, cx: &mut Ctx<'_>, a: &Action) -> bool {
        if a.kind != ActionKind::Clicked || self.busy.is_some() {
            return false;
        }
        if Some(a.source) == self.details {
            self.expanded = !self.expanded;
        } else if let Some(op) = self
            .buttons
            .iter()
            .find(|(id, _)| *id == a.source)
            .map(|p| p.1)
        {
            self.start(cx, op);
        } else {
            return false;
        }
        cx.out.rebuild = true;
        true
    }

    fn done(&mut self, _: &mut App, cx: &mut Ctx<'_>, done: &Done) {
        if let Done::Updates(r) = done {
            let op = self.busy.take();
            if let (Ok(report), Some(Operation::Upgrade)) = (r.as_ref(), op) {
                if report.count() == 0 {
                    cx.note(tr("Update abgeschlossen."));
                }
            }
            self.report = Some(r.as_ref().clone());
            cx.out.rebuild = true;
        }
    }
}
