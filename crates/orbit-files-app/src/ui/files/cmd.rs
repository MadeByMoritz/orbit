// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Actions of a main window and the commands of menus, keys and buttons.

use crate::text;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use orbit_files::jobs::{create_dir, create_file, rename, unique_name};
use orbit_files::listing::SortKey;
use orbit_files::props::common_mime;
use orbit_files::trash::TrashItem;
use orbit_kit::geom::Point;
use orbit_kit::wayland::{Runtime, Window};
use orbit_kit::widgets::Menu;
use orbit_kit::{Action, ActionKind, Placement, WidgetId};

use super::{Ctx, Files};
use crate::clipboard::{encode_text, resolve, ClipFiles, Op as ClipOp};
use crate::loader;
use crate::location::{self, Location};
use crate::ops::Kind;
use crate::state::{ViewMode, ICON_SIZES};
use crate::text::errors;
use crate::ui::address::AddressField;
use crate::ui::crumbs::Crumbs;
use crate::ui::menus::{tab_menu, view_menu, Target};
use crate::ui::tabstrip::{parse_command, TabCommand};
use crate::undo::{Op, Origin};

/// A selected entry, with what the commands need of it.
#[derive(Debug, Clone)]
pub struct Picked {
    pub path: PathBuf,
    pub name: OsString,
    pub mime: String,
    pub dir_like: bool,
    pub trash: Option<TrashItem>,
}

/// Reads `side-eject:3` and the like.
fn index_arg(cmd: &str, prefix: &str) -> Option<usize> {
    cmd.strip_prefix(prefix)?.parse().ok()
}

/// The window of StarSync, which also sends files to the phone.
const STARSYNC: &str = "/usr/bin/starsync";

impl Files {
    pub(crate) fn picked(&self, rt: &mut Runtime, wi: usize) -> Vec<Picked> {
        let dir = self.path_of_tab(wi);
        self.view(rt, wi, |v, _| {
            v.model()
                .selected_entries()
                .into_iter()
                .filter_map(|e| {
                    let path = match (&e.path, &dir) {
                        (Some(p), _) => p.to_path_buf(),
                        (None, Some(d)) => e.path_in(d),
                        (None, None) => return None,
                    };
                    Some(Picked {
                        path,
                        name: e.os_name_owned(),
                        mime: e.mime.to_string(),
                        dir_like: e.dir_like,
                        trash: e.trash.as_ref().map(|t| t.item.clone()),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
    }

    pub(crate) fn main_action(&mut self, rt: &mut Runtime, win: Window, action: Action) {
        let Some(wi) = self.win_index(win) else {
            return;
        };
        tracing::debug!(?action, "main window");
        let ids = self.wins[wi].ids;
        let src = action.source;
        match action.kind {
            ActionKind::Clicked => {
                let cmd = [
                    (ids.back, "back"),
                    (ids.forward, "forward"),
                    (ids.up, "up"),
                    (ids.reload, "reload"),
                    (ids.details, "details"),
                    (ids.icons, "icons"),
                    (ids.new_folder, "new-folder"),
                    (ids.search_toggle, "search"),
                    (ids.search_close, "close-search"),
                ]
                .into_iter()
                .find(|(id, _)| *id == src)
                .map(|(_, c)| c);
                if let Some(c) = cmd {
                    self.command(rt, wi, c);
                }
            }
            ActionKind::Toggled(_) => {
                if src == ids.details {
                    self.command(rt, wi, "details");
                } else if src == ids.icons {
                    self.command(rt, wi, "icons");
                } else if src == ids.search_toggle {
                    self.command(rt, wi, "search");
                }
            }
            ActionKind::Menu(cmd) => self.menu_command(rt, wi, src, &cmd),
            ActionKind::Selected(sel) if src == ids.view => {
                let _ = sel;
                self.update_status(rt, wi);
            }
            ActionKind::Selected(Some(i)) if src == ids.sidebar => {
                self.side_activate(rt, wi, i, false);
            }
            ActionKind::Selected(Some(i)) if src == ids.tabstrip => self.switch_tab(rt, wi, i),
            ActionKind::Activated(_) if src == ids.view => self.open_selected(rt, wi, false),
            ActionKind::Activated(i) if src == ids.crumbs => {
                let loc = rt
                    .ui(win)
                    .and_then(|app| app.widget::<Crumbs>(ids.crumbs))
                    .and_then(|c| c.location(i).cloned());
                if let Some(loc) = loc {
                    self.navigate(rt, wi, loc);
                }
            }
            ActionKind::Sorted { column, ascending } if src == ids.view => {
                let _ = (column, ascending);
                let sort = self.view(rt, wi, |v, _| v.model().sort());
                if let Some(s) = sort {
                    self.state.set_sort(s);
                    self.apply_sort_everywhere(rt);
                }
            }
            ActionKind::ContextMenu { pos, row } => {
                if src == ids.view {
                    self.view_context(rt, wi, pos, row.is_some());
                } else if src == ids.sidebar {
                    self.side_context(rt, wi, pos, row);
                } else if src == ids.tabstrip {
                    self.wins[wi].ctx = Some(Ctx::Tab(row.unwrap_or(self.wins[wi].tabs.active())));
                    let n = self.wins[wi].tabs.len();
                    if let Some(app) = rt.ui(win) {
                        app.open_popup(Menu::new(tab_menu(n)), Placement::At(pos));
                    }
                }
            }
            ActionKind::Submitted(text) => {
                if src == ids.view {
                    self.finish_rename(rt, wi);
                } else if src == ids.address {
                    self.address_submitted(rt, wi, &text);
                } else if src == ids.search_field {
                    self.start_search(rt, wi, &text);
                }
            }
            ActionKind::TextChanged(text) if src == ids.search_field => {
                self.start_search(rt, wi, &text);
            }
            ActionKind::Cancelled if src == ids.address => self.edit_address(rt, wi, false),
            ActionKind::Cancelled if src == ids.view => {
                if let Some(app) = rt.ui(win) {
                    app.set_focus(Some(ids.view));
                }
            }
            ActionKind::Resized(w) if src == ids.split => self.state.window.sidebar = w.round(),
            ActionKind::Dropped(payload, target) => self.dropped(rt, wi, src, &payload, target),
            _ => {}
        }
    }

    fn menu_command(&mut self, rt: &mut Runtime, wi: usize, src: WidgetId, cmd: &str) {
        let ids = self.wins[wi].ids;
        // Commands of an application menu refer to what it was opened on.
        let ctx = if src != ids.menubar && src != ids.root {
            self.wins[wi].ctx.take()
        } else {
            None
        };
        if let Some(t) = parse_command(cmd) {
            match t {
                TabCommand::Close(i) => self.close_tab(rt, wi, i),
                TabCommand::Move(a, b) => self.move_tab(rt, wi, a, b),
            }
            return;
        }
        if let Some(i) = index_arg(cmd, "side-eject:") {
            self.side_command(rt, wi, i, "side-eject");
            return;
        }
        if let Some(i) = index_arg(cmd, "side-tab:") {
            self.side_activate(rt, wi, i, true);
            return;
        }
        if let Some(i) = index_arg(cmd, "crumb-tab:") {
            let w = &self.wins[wi];
            let loc = rt
                .ui(w.win)
                .and_then(|app| app.widget::<Crumbs>(ids.crumbs))
                .and_then(|c| c.location(i).cloned());
            if let Some(loc) = loc {
                self.open_tab(rt, wi, loc, false);
            }
            return;
        }
        match ctx {
            Some(Ctx::Side(i)) if cmd.starts_with("side-") => {
                self.side_command(rt, wi, i, cmd);
                return;
            }
            Some(Ctx::Tab(i)) if cmd == "close-tab" => {
                self.close_tab(rt, wi, i);
                return;
            }
            Some(Ctx::Tab(i)) if cmd == "close-other-tabs" => {
                let keep = self.wins[wi].tabs.get(i).map(|t| t.id);
                while self.wins[wi].tabs.len() > 1 {
                    let Some(victim) = self.wins[wi].tabs.iter().position(|t| Some(t.id) != keep)
                    else {
                        break;
                    };
                    self.close_tab(rt, wi, victim);
                }
                return;
            }
            _ => {}
        }
        if let Some(app_id) = cmd.strip_prefix("open-with:") {
            let files: Vec<PathBuf> = self.picked(rt, wi).into_iter().map(|p| p.path).collect();
            if let Err(e) = self.launcher.open_with(app_id, &files) {
                self.message(rt, "dialog-error", text::err_open(), &e);
            }
            return;
        }
        if let Some(address) = cmd.strip_prefix("bluetooth-send:") {
            let files = self
                .picked(rt, wi)
                .into_iter()
                .map(|p| p.path.into_os_string());
            let sent = std::process::Command::new("orbit-obex")
                .args(["send", address])
                .args(files)
                .stdin(std::process::Stdio::null())
                .spawn();
            match sent {
                // It tells how it went in a notification of its own.
                Ok(mut child) => {
                    let _ = rt.spawn(move || child.wait(), |_, _| {});
                }
                Err(e) => self.message(rt, "dialog-error", text::err_bluetooth(), &e.to_string()),
            }
            return;
        }
        if cmd == "phone-send" {
            let files = self
                .picked(rt, wi)
                .into_iter()
                .map(|p| p.path.into_os_string());
            // StarSync says in a notification how each file fared, and
            // opens its window when no phone is connected.
            let sent = std::process::Command::new(STARSYNC)
                .arg("--send")
                .args(files)
                .stdin(std::process::Stdio::null())
                .spawn();
            match sent {
                Ok(mut child) => {
                    let _ = rt.spawn(move || child.wait(), |_, _| {});
                }
                Err(e) => self.message(rt, "dialog-error", text::err_phone(), &e.to_string()),
            }
            return;
        }
        self.command(rt, wi, cmd);
    }

    /// Asks for the Bluetooth devices, for the next context menu.
    pub(crate) fn look_for_receivers(&self, rt: &mut Runtime) {
        let _ = rt.spawn(orbit_obex::devices::receivers, |_, found| {
            super::with_current(|f| f.receivers = found);
        });
    }

    pub(crate) fn command(&mut self, rt: &mut Runtime, wi: usize, cmd: &str) {
        if wi >= self.wins.len() {
            return;
        }
        let ids = self.wins[wi].ids;
        let win = self.wins[wi].win;
        match cmd {
            "back" => self.go_back(rt, wi, false),
            "forward" => self.go_back(rt, wi, true),
            "up" => self.go_up(rt, wi),
            "home" => {
                let home = Location::Dir(self.home.clone());
                self.navigate(rt, wi, home);
            }
            "go-trash" => self.navigate(rt, wi, Location::Trash),
            "reload" => {
                let ti = self.wins[wi].tabs.active();
                if self.wins[wi].tabs.current().search.is_some() {
                    let q = self.wins[wi]
                        .tabs
                        .current()
                        .search
                        .as_ref()
                        .map(|s| s.query.clone())
                        .unwrap_or_default();
                    self.start_search(rt, wi, &q);
                } else {
                    self.load_tab(rt, wi, ti);
                }
            }
            "location" => self.edit_address(rt, wi, true),
            "escape" => {
                if self.wins[wi].editing_address {
                    self.edit_address(rt, wi, false);
                } else if self.wins[wi].search_open {
                    self.toggle_search(rt, wi);
                } else {
                    self.view(rt, wi, |v, cx| {
                        v.model_mut().clear_selection();
                        v.refresh(cx);
                    });
                    self.update_status(rt, wi);
                }
            }
            "new-window" => {
                let loc = self.wins[wi].tabs.current().location.clone();
                self.open_main(rt, vec![(loc, Vec::new())]);
            }
            "new-tab" => {
                let loc = self.wins[wi].tabs.current().location.clone();
                self.open_tab(rt, wi, loc, true);
            }
            "close-tab" => {
                let ti = self.wins[wi].tabs.active();
                self.close_tab(rt, wi, ti);
            }
            "next-tab" => {
                let ti = self.wins[wi].tabs.next_index();
                self.switch_tab(rt, wi, ti);
            }
            "prev-tab" => {
                let ti = self.wins[wi].tabs.prev_index();
                self.switch_tab(rt, wi, ti);
            }
            "quit" => {
                self.save_state(rt);
                while !self.wins.is_empty() {
                    self.close_main(rt, self.wins.len() - 1);
                }
            }
            "next-pane" | "prev-pane" => self.cycle_pane(rt, wi, cmd == "next-pane"),
            "new-folder" => self.create_new(rt, wi, true),
            "new-file" => self.create_new(rt, wi, false),
            "open" => self.open_selected(rt, wi, false),
            "open-in-tab" => self.open_selected(rt, wi, true),
            "open-with-other" => {
                let picked = self.picked(rt, wi);
                if let Some(first) = picked.first() {
                    let mime = first.mime.clone();
                    let files = picked.into_iter().map(|p| p.path).collect();
                    self.choose_app(rt, mime, files);
                }
            }
            "terminal" | "terminal-here" => {
                let dir = if cmd == "terminal-here" {
                    self.picked(rt, wi)
                        .into_iter()
                        .find(|p| p.dir_like)
                        .map(|p| p.path)
                } else {
                    self.path_of_tab(wi)
                };
                if let Some(d) = dir {
                    if let Err(e) = self.launcher.open_terminal(&d) {
                        self.message(rt, "dialog-error", text::err_terminal(), &e);
                    }
                }
            }
            "properties" => {
                let mut paths: Vec<PathBuf> =
                    self.picked(rt, wi).into_iter().map(|p| p.path).collect();
                if paths.is_empty() {
                    if let Some(d) = self.path_of_tab(wi) {
                        paths.push(d);
                    }
                }
                if !paths.is_empty() {
                    self.open_properties(rt, paths);
                }
            }
            "undo" => {
                if let Some(op) = self.undo.take_undo() {
                    self.spawn_job(rt, Kind::Undo(op));
                }
            }
            "redo" => {
                if let Some(op) = self.undo.take_redo() {
                    self.spawn_job(rt, Kind::Redo(op));
                }
            }
            "copy" | "cut" => self.copy_selected(rt, wi, cmd == "cut"),
            "paste" => {
                if let Some(d) = self.path_of_tab(wi) {
                    self.paste_into(rt, wi, d);
                }
            }
            "paste-into" => {
                if let Some(d) = self.picked(rt, wi).into_iter().find(|p| p.dir_like) {
                    self.paste_into(rt, wi, d.path);
                }
            }
            "rename" => {
                if self.wins[wi].tabs.current().location.is_trash() {
                    return;
                }
                self.view(rt, wi, |v, cx| {
                    let m = v.model();
                    if m.selection_info().count == 1 {
                        if let Some(p) = m.selected_positions().first().copied() {
                            v.start_rename(cx, p);
                        }
                    }
                });
            }
            "trash" => {
                if self.wins[wi].tabs.current().location.is_trash() {
                    self.command(rt, wi, "delete");
                    return;
                }
                let paths: Vec<PathBuf> = self.picked(rt, wi).into_iter().map(|p| p.path).collect();
                if !paths.is_empty() {
                    self.spawn_job(rt, Kind::Trash(paths));
                }
            }
            "delete" => {
                let picked = self.picked(rt, wi);
                if !picked.is_empty() {
                    self.confirm_delete(rt, picked);
                }
            }
            "restore" => {
                let items: Vec<TrashItem> = self
                    .picked(rt, wi)
                    .into_iter()
                    .filter_map(|p| p.trash)
                    .collect();
                if !items.is_empty() {
                    self.spawn_job(rt, Kind::Restore(items));
                }
            }
            "empty-trash" => self.confirm_empty_trash(rt),
            "select-all" => {
                self.view(rt, wi, |v, cx| {
                    v.model_mut().select_all();
                    v.refresh(cx);
                });
                self.update_status(rt, wi);
            }
            "invert-selection" => {
                self.view(rt, wi, |v, cx| {
                    v.model_mut().invert_selection();
                    v.refresh(cx);
                });
                self.update_status(rt, wi);
            }
            "search" | "filter" => self.toggle_search(rt, wi),
            "close-search" => {
                self.close_search_bar(rt, wi);
                if let Some(app) = rt.ui(win) {
                    app.set_focus(Some(ids.view));
                }
            }
            "details" | "icons" => {
                let mode = if cmd == "icons" {
                    ViewMode::Icons
                } else {
                    ViewMode::Details
                };
                let kind = self.kind_of(&self.wins[wi].tabs.current().location);
                self.state.set_mode_for(&kind, mode);
                self.view(rt, wi, |v, cx| v.set_mode(cx, mode));
                self.wins[wi].menus = None;
                self.update_menus(rt, wi);
            }
            "hidden" => {
                let show = !self.state.view.show_hidden;
                self.state.view.show_hidden = show;
                for i in 0..self.wins.len() {
                    self.view(rt, i, |v, cx| {
                        v.model_mut().set_show_hidden(show);
                        v.refresh(cx);
                    });
                    for t in self.wins[i].tabs.iter_mut() {
                        if let Some(m) = &mut t.stash {
                            m.set_show_hidden(show);
                        }
                    }
                    self.update_status(rt, i);
                }
            }
            "zoom-in" | "zoom-out" | "zoom-reset" => self.zoom(rt, wi, cmd),
            "sort-name" | "sort-size" | "sort-type" | "sort-modified" | "sort-descending"
            | "sort-dirs-first" => {
                let mut s = self.state.sort();
                match cmd {
                    "sort-name" => s.key = SortKey::Name,
                    "sort-size" => s.key = SortKey::Size,
                    "sort-type" => s.key = SortKey::Type,
                    "sort-modified" => s.key = SortKey::Modified,
                    "sort-descending" => s.descending = !s.descending,
                    _ => s.dirs_first = !s.dirs_first,
                }
                self.state.set_sort(s);
                self.apply_sort_everywhere(rt);
            }
            "bookmark-add" => {
                if let Some(d) = self.path_of_tab(wi) {
                    self.add_bookmarks(rt, &[d]);
                }
            }
            "bookmark-remove" => {
                if let Some(d) = self.path_of_tab(wi) {
                    self.remove_bookmarks(rt, &[d]);
                }
            }
            "bookmark-items" | "unbookmark-items" => {
                let paths: Vec<PathBuf> = self.picked(rt, wi).into_iter().map(|p| p.path).collect();
                if cmd == "bookmark-items" {
                    self.add_bookmarks(rt, &paths);
                } else {
                    self.remove_bookmarks(rt, &paths);
                }
            }
            "shortcuts" => self.show_shortcuts(rt),
            "about" => self.show_about(rt),
            _ => tracing::debug!("unknown command {cmd}"),
        }
    }

    fn apply_sort_everywhere(&mut self, rt: &mut Runtime) {
        let sort = self.state.sort();
        for wi in 0..self.wins.len() {
            self.view(rt, wi, |v, cx| {
                v.model_mut().set_sort(sort);
                v.refresh(cx);
            });
            for t in self.wins[wi].tabs.iter_mut() {
                if let Some(m) = &mut t.stash {
                    m.set_sort(sort);
                }
            }
            self.wins[wi].menus = None;
            self.update_menus(rt, wi);
        }
    }

    fn zoom(&mut self, rt: &mut Runtime, wi: usize, cmd: &str) {
        let (mode, size) = self
            .view(rt, wi, |v, _| (v.mode(), v.icon_size()))
            .unwrap_or((ViewMode::Details, 64));
        if mode == ViewMode::Details {
            // Larger rows of the list would only waste room; growing goes
            // over to the icons.
            if cmd == "zoom-in" {
                self.command(rt, wi, "icons");
            }
            return;
        }
        let i = ICON_SIZES.iter().position(|&s| s >= size).unwrap_or(2);
        let next = match cmd {
            "zoom-in" => ICON_SIZES[(i + 1).min(ICON_SIZES.len() - 1)],
            "zoom-out" => ICON_SIZES[i.saturating_sub(1)],
            _ => 64,
        };
        self.state.view.icon_size = next;
        for w in 0..self.wins.len() {
            self.view(rt, w, |v, cx| v.set_icon_size(cx, next));
        }
    }

    fn cycle_pane(&mut self, rt: &mut Runtime, wi: usize, forward: bool) {
        let w = &self.wins[wi];
        let ids = w.ids;
        let address = if w.editing_address {
            ids.address
        } else {
            ids.crumbs
        };
        let panes = [ids.sidebar, ids.view, address];
        let Some(app) = rt.ui(w.win) else {
            return;
        };
        let now = app.focus();
        let i = panes.iter().position(|p| Some(*p) == now).unwrap_or(1);
        let next = if forward { (i + 1) % 3 } else { (i + 2) % 3 };
        if panes[next] == ids.crumbs {
            self.edit_address(rt, wi, true);
        } else {
            if self.wins[wi].editing_address {
                self.edit_address(rt, wi, false);
            }
            if let Some(app) = rt.ui(self.wins[wi].win) {
                app.set_focus(Some(panes[next]));
            }
        }
    }

    fn address_submitted(&mut self, rt: &mut Runtime, wi: usize, text: &str) {
        let cwd = self.path_of_tab(wi).unwrap_or_else(|| self.home.clone());
        match location::parse(text, &cwd, &self.home) {
            Some(Location::Dir(p)) if p.is_file() => {
                // A file: show its folder with it selected.
                let (Some(parent), Some(name)) = (p.parent(), p.file_name()) else {
                    return;
                };
                let name = name.to_os_string();
                self.navigate(rt, wi, Location::Dir(parent.to_path_buf()));
                self.wins[wi].tabs.current_mut().select = vec![name];
            }
            Some(Location::Dir(p)) if !p.is_dir() => {
                self.message(
                    rt,
                    "dialog-error",
                    text::err_no_place(),
                    &text::not_found(p.display()),
                );
            }
            Some(loc) => {
                self.wins[wi].editing_address = false;
                self.navigate(rt, wi, loc);
                self.edit_address(rt, wi, false);
            }
            None => self.message(
                rt,
                "dialog-error",
                text::err_address(),
                text::err_address_hint(),
            ),
        }
        let ids = self.wins[wi].ids;
        if !self.wins[wi].editing_address {
            if let Some(app) = rt.ui(self.wins[wi].win) {
                app.with_widget::<AddressField, _>(ids.address, |a, cx| a.reset(cx));
            }
        }
    }

    /// Open the selection: one folder here, several in tabs, files with
    /// their applications.
    pub(crate) fn open_selected(&mut self, rt: &mut Runtime, wi: usize, in_tabs: bool) {
        let picked = self.picked(rt, wi);
        if picked.is_empty() || self.wins[wi].tabs.current().location.is_trash() {
            return;
        }
        let (dirs, files): (Vec<Picked>, Vec<Picked>) =
            picked.into_iter().partition(|p| p.dir_like);
        if dirs.len() == 1 && files.is_empty() && !in_tabs {
            let d = dirs[0].path.clone();
            self.navigate(rt, wi, Location::Dir(d));
            return;
        }
        for d in dirs {
            self.open_tab(rt, wi, Location::Dir(d.path), false);
        }
        if files.is_empty() {
            return;
        }
        self.open_files(rt, files.into_iter().map(|p| (p.path, p.mime)).collect());
    }

    /// Open files with their programs and tell what did not work.
    pub(crate) fn open_files(&mut self, rt: &mut Runtime, list: Vec<(PathBuf, String)>) {
        let opened = self.launcher.open(&list);
        if let Some((mime, paths)) = opened.unhandled.into_iter().next() {
            self.choose_app(rt, mime, paths);
        }
        if !opened.errors.is_empty() {
            let text = opened.errors.join("\n");
            self.message(rt, "dialog-error", text::err_open_some(), &text);
        }
    }

    fn view_context(&mut self, rt: &mut Runtime, wi: usize, pos: Point, on_item: bool) {
        let picked = self.picked(rt, wi);
        let target = if on_item && !picked.is_empty() {
            let folder = picked.len() == 1 && picked[0].dir_like;
            let mut apps = if picked.iter().all(|p| !p.dir_like) {
                common_mime(picked.iter().map(|p| p.mime.as_str()))
                    .map(|m| self.launcher.candidates(m))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            // The same program often ships under two desktop ids; one
            // entry per name is enough in a menu.
            let mut seen = HashSet::new();
            apps.retain(|a| seen.insert(a.name.clone()));
            Target::Items {
                count: picked.len(),
                folder,
                bookmarked: picked.iter().all(|p| self.is_bookmarked(&p.path)),
                apps,
                // A folder cannot be pushed.
                devices: if picked.iter().any(|p| p.dir_like) {
                    Vec::new()
                } else {
                    self.receivers.clone()
                },
                phone: picked.iter().all(|p| !p.dir_like)
                    && std::path::Path::new(STARSYNC).exists(),
            }
        } else {
            Target::Background
        };
        let state = self.menu_state(rt, wi);
        let items = view_menu(&state, &target);
        self.wins[wi].ctx = Some(Ctx::View(target));
        if !self.mock_drives {
            self.look_for_receivers(rt);
        }
        if let Some(app) = rt.ui(self.wins[wi].win) {
            app.open_popup(Menu::new(items), Placement::At(pos));
        }
    }

    fn copy_selected(&mut self, rt: &mut Runtime, wi: usize, cut: bool) {
        if self.wins[wi].tabs.current().location.is_trash() {
            return;
        }
        let paths: Vec<PathBuf> = self.picked(rt, wi).into_iter().map(|p| p.path).collect();
        if paths.is_empty() {
            return;
        }
        let op = if cut { ClipOp::Cut } else { ClipOp::Copy };
        let copied = self.clipboard.set(op, paths);
        self.view(rt, wi, |_, cx| cx.set_clipboard_data(copied));
        for i in 0..self.wins.len() {
            self.mark_cut(rt, i);
            self.wins[i].menus = None;
            self.update_menus(rt, i);
        }
    }

    /// Draw the entries that wait to be moved faded.
    pub(crate) fn mark_cut(&mut self, rt: &mut Runtime, wi: usize) {
        let dir = self.path_of_tab(wi);
        let clipboard = &self.clipboard;
        let names: HashSet<OsString> = match &dir {
            Some(d) => self
                .view(rt, wi, |v, _| {
                    v.model()
                        .iter()
                        .filter(|e| clipboard.is_cut(&e.path_in(d)))
                        .map(|e| e.os_name_owned())
                        .collect()
                })
                .unwrap_or_default(),
            None => HashSet::new(),
        };
        self.view(rt, wi, |v, cx| v.set_cut(cx, names));
    }

    /// The files a paste in this window would take.
    pub(crate) fn files_to_paste(&self, rt: &mut Runtime, wi: usize) -> Option<ClipFiles> {
        let (files, text) = self.view(rt, wi, |_, cx| (cx.clipboard_files(), cx.clipboard()))?;
        resolve(files.as_deref(), text.as_deref())
    }

    fn paste_into(&mut self, rt: &mut Runtime, wi: usize, dest: PathBuf) {
        let Some(files) = self.files_to_paste(rt, wi) else {
            return;
        };
        let kind = match files.op {
            ClipOp::Cut => {
                self.clipboard.finish_cut();
                // The files leave their old place, so a second paste here or
                // in another program must not try to move them again: only
                // their names stay on the clipboard.
                let names = encode_text(&files.paths);
                self.view(rt, wi, |_, cx| cx.set_clipboard(names));
                Kind::Move {
                    sources: files.paths,
                    dest,
                }
            }
            ClipOp::Copy => Kind::Copy {
                sources: files.paths,
                dest,
            },
        };
        self.spawn_job(rt, kind);
        for i in 0..self.wins.len() {
            self.mark_cut(rt, i);
        }
    }

    /// Bring single entries of `dir` up to date at once, without waiting
    /// for the folder watcher.
    pub(crate) fn touch(&mut self, rt: &mut Runtime, dir: &Path, names: Vec<OsString>) {
        let r = loader::refresh(dir, names, &self.sources);
        let (entries, removed) = (r.entries, r.removed);
        self.edit_models(rt, dir, move |m| {
            m.upsert(entries.clone());
            if !removed.is_empty() {
                m.remove_names(&removed);
            }
        });
    }

    fn create_new(&mut self, rt: &mut Runtime, wi: usize, folder: bool) {
        let Some(dir) = self.path_of_tab(wi) else {
            return;
        };
        if self.wins[wi].tabs.current().search.is_some() {
            return;
        }
        let base = if folder {
            text::new_folder_name()
        } else {
            text::new_file_name()
        };
        let target = unique_name(&dir, OsStr::new(base), folder);
        let Some(name) = target.file_name().map(OsStr::to_os_string) else {
            return;
        };
        let made = if folder {
            create_dir(&dir, &name)
        } else {
            create_file(&dir, &name)
        };
        match made {
            Ok(path) => {
                self.undo.record(Op::Created {
                    paths: vec![path],
                    origin: Origin::New,
                });
                self.touch(rt, &dir, vec![name.clone()]);
                // Name it right away.
                self.view(rt, wi, |v, cx| {
                    if let Some(p) = v.model_mut().select_names(&[name]) {
                        v.refresh(cx);
                        v.start_rename(cx, p);
                    }
                });
                self.update_status(rt, wi);
            }
            Err(e) => self.message(
                rt,
                "dialog-error",
                if folder {
                    text::err_new_folder()
                } else {
                    text::err_new_file()
                },
                &errors::io_text(&e),
            ),
        }
    }

    fn finish_rename(&mut self, rt: &mut Runtime, wi: usize) {
        let Some((old, new)) = self.view(rt, wi, |v, _| v.take_renamed()).flatten() else {
            return;
        };
        let Some(dir) = self.path_of_tab(wi) else {
            return;
        };
        if old == OsStr::new(&new) {
            return;
        }
        let from = dir.join(&old);
        match rename(&from, OsStr::new(&new)) {
            Ok(to) => {
                self.undo.record(Op::Renamed {
                    from,
                    to: to.clone(),
                });
                let new_name = OsString::from(&new);
                self.wins[wi].tabs.current_mut().select = vec![new_name.clone()];
                self.touch(rt, &dir, vec![old, new_name]);
                self.wins[wi].menus = None;
                self.update_menus(rt, wi);
            }
            Err(e) => {
                let text = if e.kind() == io::ErrorKind::AlreadyExists {
                    text::exists_here(&new)
                } else {
                    errors::io_text(&e)
                };
                self.message(rt, "dialog-error", text::err_rename(), &text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_index_arguments() {
        assert_eq!(index_arg("side-eject:4", "side-eject:"), Some(4));
        assert_eq!(index_arg("side-eject:x", "side-eject:"), None);
        assert_eq!(index_arg("copy", "side-eject:"), None);
    }
}
