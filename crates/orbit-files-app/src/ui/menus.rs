// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The menus of the main window and the context menus, built from a
//! snapshot of the window state so entries are enabled and checked
//! exactly when they apply.

use crate::text;
use orbit_files::listing::{SortKey, SortSpec};
use orbit_kit::widgets::{MenuBar, MenuItem};
use orbit_obex::devices::Device;

use crate::launch::AppChoice;
use crate::state::ViewMode;

/// What the menus depend on.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MenuState {
    pub can_back: bool,
    pub can_forward: bool,
    pub can_up: bool,
    /// Selected entries.
    pub selected: usize,
    /// One selected entry, and it is a folder.
    pub folder_selected: bool,
    pub in_trash: bool,
    /// The trash has items.
    pub trash_full: bool,
    /// The clipboard holds files.
    pub can_paste: bool,
    /// The current folder can be written to.
    pub writable: bool,
    pub undo: Option<&'static str>,
    pub redo: Option<&'static str>,
    pub show_hidden: bool,
    pub mode: ViewMode,
    pub sort: SortSpec,
    pub tabs: usize,
    pub searching: bool,
    pub bookmarked: bool,
}

fn act(label: &str, cmd: &str) -> MenuItem {
    MenuItem::action(label, cmd)
}

/// Adds or removes a bookmark, whichever makes sense.
fn bookmark(exists: bool, add: &str, remove: &str) -> MenuItem {
    if exists {
        act(text::m_bookmark_remove(), remove).icon("edit-delete")
    } else {
        act(text::m_bookmark_add(), add).icon("bookmark-new")
    }
}

fn sort_menu(s: &MenuState) -> MenuItem {
    let key = |label: &str, cmd: &str, k: SortKey| MenuItem::radio(label, cmd, s.sort.key == k);
    MenuItem::submenu(
        text::m_sort(),
        vec![
            key(text::m_sort_name(), "sort-name", SortKey::Name),
            key(text::m_sort_size(), "sort-size", SortKey::Size),
            key(text::m_sort_type(), "sort-type", SortKey::Type),
            key(text::m_sort_modified(), "sort-modified", SortKey::Modified),
            MenuItem::separator(),
            MenuItem::check(
                text::m_sort_descending(),
                "sort-descending",
                s.sort.descending,
            ),
            MenuItem::check(
                text::m_sort_dirs_first(),
                "sort-dirs-first",
                s.sort.dirs_first,
            ),
        ],
    )
}

/// The menu bar of the main window.
pub fn menu_bar(s: &MenuState) -> MenuBar {
    let sel = s.selected > 0;
    let edit_here = s.writable && !s.in_trash;
    let undo = match s.undo {
        Some(l) => text::undo_of(l),
        None => text::m_undo().to_owned(),
    };
    let redo = match s.redo {
        Some(l) => text::redo_of(l),
        None => text::m_redo().to_owned(),
    };
    MenuBar::new()
        .menu(
            text::menu_file(),
            vec![
                act(text::m_new_window(), "new-window").shortcut(text::key_ctrl_n()),
                act(text::m_new_tab(), "new-tab")
                    .icon("tab-new")
                    .shortcut(text::key_ctrl_t()),
                MenuItem::separator(),
                act(text::m_new_folder(), "new-folder")
                    .icon("folder-new")
                    .shortcut(text::key_ctrl_shift_n())
                    .enabled(edit_here),
                act(text::m_new_file(), "new-file")
                    .icon("document-new")
                    .enabled(edit_here),
                MenuItem::separator(),
                act(text::m_open(), "open").enabled(sel),
                act(text::m_open_terminal(), "terminal")
                    .icon("utilities-terminal")
                    .enabled(!s.in_trash),
                MenuItem::separator(),
                act(text::m_properties(), "properties")
                    .icon("document-properties")
                    .shortcut(text::key_alt_enter()),
                MenuItem::separator(),
                act(text::m_close_tab(), "close-tab")
                    .shortcut(text::key_ctrl_w())
                    .enabled(s.tabs > 1),
                act(text::m_quit(), "quit").shortcut(text::key_ctrl_q()),
            ],
        )
        .menu(
            text::menu_edit(),
            vec![
                act(&undo, "undo")
                    .icon("edit-undo")
                    .shortcut(text::key_ctrl_z())
                    .enabled(s.undo.is_some()),
                act(&redo, "redo")
                    .icon("edit-redo")
                    .shortcut(text::key_ctrl_shift_z())
                    .enabled(s.redo.is_some()),
                MenuItem::separator(),
                act(text::m_cut(), "cut")
                    .icon("edit-cut")
                    .shortcut(text::key_ctrl_x())
                    .enabled(sel && !s.in_trash),
                act(text::m_copy(), "copy")
                    .icon("edit-copy")
                    .shortcut(text::key_ctrl_c())
                    .enabled(sel && !s.in_trash),
                act(text::m_paste(), "paste")
                    .icon("edit-paste")
                    .shortcut(text::key_ctrl_v())
                    .enabled(s.can_paste && edit_here),
                MenuItem::separator(),
                act(text::m_rename(), "rename")
                    .icon("edit-rename")
                    .shortcut("F2")
                    .enabled(s.selected == 1 && !s.in_trash),
                act(text::m_trash(), "trash")
                    .icon("user-trash")
                    .shortcut(text::key_delete())
                    .enabled(sel && !s.in_trash),
                act(text::m_delete(), "delete")
                    .icon("edit-delete")
                    .shortcut(text::key_shift_delete())
                    .enabled(sel),
                MenuItem::separator(),
                act(text::m_select_all(), "select-all")
                    .icon("edit-select-all")
                    .shortcut(text::key_ctrl_a()),
                act(text::m_invert(), "invert-selection").shortcut(text::key_ctrl_shift_i()),
                MenuItem::separator(),
                act(text::m_search(), "search")
                    .icon("edit-find")
                    .shortcut(text::key_ctrl_f())
                    .enabled(!s.in_trash),
            ],
        )
        .menu(
            text::menu_view(),
            vec![
                MenuItem::radio(text::m_details(), "details", s.mode == ViewMode::Details)
                    .shortcut(text::key_ctrl_1()),
                MenuItem::radio(text::m_icons(), "icons", s.mode == ViewMode::Icons)
                    .shortcut(text::key_ctrl_2()),
                MenuItem::separator(),
                sort_menu(s),
                MenuItem::check(text::m_hidden(), "hidden", s.show_hidden)
                    .shortcut(text::key_ctrl_h()),
                MenuItem::separator(),
                act(text::m_zoom_in(), "zoom-in").shortcut(text::key_ctrl_plus()),
                act(text::m_zoom_out(), "zoom-out").shortcut(text::key_ctrl_minus()),
                act(text::m_zoom_reset(), "zoom-reset").shortcut(text::key_ctrl_0()),
                MenuItem::separator(),
                act(text::m_reload(), "reload")
                    .icon("view-refresh")
                    .shortcut("F5"),
            ],
        )
        .menu(
            text::menu_go(),
            vec![
                act(text::m_back(), "back")
                    .icon("go-previous")
                    .shortcut(text::key_alt_left())
                    .enabled(s.can_back),
                act(text::m_forward(), "forward")
                    .icon("go-next")
                    .shortcut(text::key_alt_right())
                    .enabled(s.can_forward),
                act(text::m_up(), "up")
                    .icon("go-up")
                    .shortcut(text::key_alt_up())
                    .enabled(s.can_up),
                MenuItem::separator(),
                act(text::m_home(), "home")
                    .icon("user-home")
                    .shortcut(text::key_alt_home()),
                act(text::m_go_trash(), "go-trash").icon("user-trash"),
                act(text::m_location(), "location").shortcut(text::key_ctrl_l()),
                MenuItem::separator(),
                bookmark(s.bookmarked, "bookmark-add", "bookmark-remove")
                    .shortcut(text::key_ctrl_d())
                    .enabled(!s.in_trash),
            ],
        )
        .menu(
            text::menu_help(),
            vec![
                act(text::m_shortcuts(), "shortcuts").shortcut("F1"),
                act(text::m_about(), "about"),
            ],
        )
}

/// What a context menu was opened on.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// Selected entries of the view.
    Items {
        count: usize,
        /// One folder (or link to one).
        folder: bool,
        /// Every one of them has a bookmark.
        bookmarked: bool,
        /// Applications for "open with", the default first.
        apps: Vec<AppChoice>,
        /// Bluetooth devices the files can be sent to.
        devices: Vec<Device>,
        /// StarSync is installed and only files are picked: they can go to
        /// the phone.
        phone: bool,
    },
    /// Free space of the view.
    Background,
}

/// The context menu of the folder view.
pub fn view_menu(s: &MenuState, t: &Target) -> Vec<MenuItem> {
    let edit_here = s.writable && !s.in_trash;
    match (t, s.in_trash) {
        (Target::Items { count, .. }, true) => vec![
            act(text::m_restore(), "restore").icon("edit-undo"),
            act(text::m_delete(), "delete").icon("edit-delete"),
            MenuItem::separator(),
            act(text::m_properties(), "properties")
                .icon("document-properties")
                .enabled(*count > 0),
        ],
        (Target::Background, true) => vec![
            act(text::m_empty_trash(), "empty-trash")
                .icon("user-trash")
                .enabled(s.trash_full),
            MenuItem::separator(),
            act(text::m_select_all(), "select-all"),
        ],
        (
            Target::Items {
                count,
                folder,
                bookmarked,
                apps,
                devices,
                phone,
            },
            false,
        ) => {
            let mut items = Vec::new();
            let open = match (folder, apps.first()) {
                (true, _) => text::m_open().to_owned(),
                (false, Some(a)) => text::open_with_app(a.name.replace('&', "&&")),
                (false, None) => text::m_open().to_owned(),
            };
            items.push(act(&open, "open"));
            if !folder {
                let mut with: Vec<MenuItem> = apps
                    .iter()
                    .map(|a| {
                        let mut m = act(&a.name.replace('&', "&&"), &format!("open-with:{}", a.id));
                        if let Some(icon) = &a.icon {
                            m = m.icon(icon);
                        }
                        m
                    })
                    .collect();
                if !with.is_empty() {
                    with.push(MenuItem::separator());
                }
                with.push(act(text::m_other_app(), "open-with-other"));
                items.push(MenuItem::submenu(text::m_open_with(), with));
            }
            if !devices.is_empty() {
                let to = devices
                    .iter()
                    .map(|d| {
                        let label = d.name.replace('&', "&&");
                        act(&label, &format!("bluetooth-send:{}", d.address))
                            .icon(d.icon.as_deref().unwrap_or("bluetooth"))
                    })
                    .collect();
                items.push(MenuItem::submenu(text::m_bluetooth_send(), to));
            }
            if *phone {
                items.push(act(text::m_phone_send(), "phone-send").icon("phone"));
            }
            if *folder {
                items.push(act(text::m_open_in_tab(), "open-in-tab").icon("tab-new"));
                items
                    .push(act(text::m_open_terminal(), "terminal-here").icon("utilities-terminal"));
            }
            items.extend([
                MenuItem::separator(),
                act(text::m_cut(), "cut")
                    .icon("edit-cut")
                    .shortcut(text::key_ctrl_x()),
                act(text::m_copy(), "copy")
                    .icon("edit-copy")
                    .shortcut(text::key_ctrl_c()),
            ]);
            if *folder && s.can_paste {
                items.push(act(text::m_paste_into(), "paste-into").icon("edit-paste"));
            }
            items.extend([
                MenuItem::separator(),
                act(text::m_rename(), "rename")
                    .icon("edit-rename")
                    .shortcut("F2")
                    .enabled(*count == 1),
                act(text::m_trash(), "trash")
                    .icon("user-trash")
                    .shortcut(text::key_delete()),
                MenuItem::separator(),
                bookmark(*bookmarked, "bookmark-items", "unbookmark-items"),
                MenuItem::separator(),
                act(text::m_properties(), "properties")
                    .icon("document-properties")
                    .shortcut(text::key_alt_enter()),
            ]);
            items
        }
        (Target::Background, false) => vec![
            act(text::m_new_folder(), "new-folder")
                .icon("folder-new")
                .enabled(edit_here),
            act(text::m_new_file(), "new-file")
                .icon("document-new")
                .enabled(edit_here),
            MenuItem::separator(),
            act(text::m_paste(), "paste")
                .icon("edit-paste")
                .shortcut(text::key_ctrl_v())
                .enabled(s.can_paste && edit_here),
            act(text::m_select_all(), "select-all").shortcut(text::key_ctrl_a()),
            MenuItem::separator(),
            sort_menu(s),
            MenuItem::check(text::m_hidden(), "hidden", s.show_hidden),
            MenuItem::separator(),
            act(text::m_open_terminal(), "terminal").icon("utilities-terminal"),
            bookmark(s.bookmarked, "bookmark-add", "bookmark-remove"),
            act(text::m_properties(), "properties").icon("document-properties"),
        ],
    }
}

/// Kinds of sidebar rows, for their context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideKind {
    Place,
    Trash,
    Bookmark,
    Drive { mounted: bool, ejectable: bool },
}

pub fn side_menu(kind: SideKind, trash_full: bool) -> Vec<MenuItem> {
    let open = vec![
        act(text::m_open(), "side-open"),
        act(text::m_open_in_tab(), "side-open-tab").icon("tab-new"),
    ];
    let mut items = open;
    match kind {
        SideKind::Place => {
            items.push(MenuItem::separator());
            items.push(act(text::m_properties(), "side-properties").icon("document-properties"));
        }
        SideKind::Trash => {
            items.push(MenuItem::separator());
            items.push(
                act(text::m_empty_trash(), "empty-trash")
                    .icon("user-trash")
                    .enabled(trash_full),
            );
        }
        SideKind::Bookmark => {
            items.push(MenuItem::separator());
            items.push(act(text::m_rename(), "side-rename").icon("edit-rename"));
            items.push(act(text::m_remove(), "side-remove").icon("edit-delete"));
        }
        SideKind::Drive { mounted, ejectable } => {
            items.push(MenuItem::separator());
            if mounted {
                items.push(act(text::m_unmount(), "side-unmount").icon("media-unmount"));
            } else {
                items.push(act(text::m_mount(), "side-mount").icon("media-mount"));
            }
            items.push(
                act(text::m_eject(), "side-eject")
                    .icon("media-eject")
                    .enabled(ejectable),
            );
        }
    }
    items
}

/// Context menu of a tab.
pub fn tab_menu(tabs: usize) -> Vec<MenuItem> {
    vec![
        act(text::m_new_tab(), "new-tab").icon("tab-new"),
        MenuItem::separator(),
        act(text::m_close_tab(), "close-tab").enabled(tabs > 1),
        act(text::m_close_other_tabs(), "close-other-tabs").enabled(tabs > 1),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(items: &[MenuItem]) -> Vec<String> {
        items
            .iter()
            .map(|i| i.command().to_owned())
            .filter(|c| !c.is_empty())
            .collect()
    }

    fn state() -> MenuState {
        MenuState {
            writable: true,
            tabs: 1,
            ..MenuState::default()
        }
    }

    #[test]
    fn bookmarks_are_added_or_removed() {
        let s = MenuState::default();
        let has = |bookmarked, cmd: &str| {
            let t = Target::Items {
                count: 2,
                folder: false,
                bookmarked,
                apps: Vec::new(),
                devices: Vec::new(),
                phone: false,
            };
            commands(&view_menu(&s, &t)).iter().any(|c| c == cmd)
        };
        assert!(has(false, "bookmark-items") && !has(false, "unbookmark-items"));
        assert!(has(true, "unbookmark-items") && !has(true, "bookmark-items"));
    }

    #[test]
    fn trash_items_offer_restore_and_delete_only() {
        let mut s = state();
        s.in_trash = true;
        let t = Target::Items {
            count: 2,
            folder: false,
            bookmarked: false,
            apps: Vec::new(),
            devices: Vec::new(),
            phone: false,
        };
        let c = commands(&view_menu(&s, &t));
        assert!(c.contains(&"restore".to_owned()));
        assert!(c.contains(&"delete".to_owned()));
        assert!(!c.contains(&"cut".to_owned()));
        let c = commands(&view_menu(&s, &Target::Background));
        assert!(c.contains(&"empty-trash".to_owned()));
    }

    #[test]
    fn files_get_open_with_and_folders_a_tab() {
        let s = state();
        let app = AppChoice {
            id: "org.example.Viewer".into(),
            name: "Bild & Ton".into(),
            icon: None,
        };
        let file = view_menu(
            &s,
            &Target::Items {
                count: 1,
                folder: false,
                bookmarked: false,
                apps: vec![app],
                devices: vec![Device {
                    address: "00:11".into(),
                    name: "Telefon & Co".into(),
                    icon: None,
                }],
                phone: true,
            },
        );
        assert_eq!(file[0].label(), "Öffnen mit Bild & Ton");
        assert!(commands(&file).iter().all(|c| c != "open-in-tab"));
        // With StarSync the files can go to the phone; a folder cannot.
        assert!(commands(&file).contains(&"phone-send".to_owned()));
        let sends = |items: &[MenuItem]| {
            items
                .iter()
                .any(|i| i.label() == text::m_bluetooth_send().replace('&', ""))
        };
        assert!(sends(&file));
        let folder = view_menu(
            &s,
            &Target::Items {
                count: 1,
                folder: true,
                bookmarked: false,
                apps: Vec::new(),
                devices: Vec::new(),
                phone: false,
            },
        );
        assert!(commands(&folder).contains(&"open-in-tab".to_owned()));
        assert!(!sends(&folder));
        assert!(!commands(&folder).contains(&"phone-send".to_owned()));
    }

    #[test]
    fn drives_offer_mount_or_unmount() {
        let c = commands(&side_menu(
            SideKind::Drive {
                mounted: false,
                ejectable: true,
            },
            false,
        ));
        assert!(c.contains(&"side-mount".to_owned()));
        let c = commands(&side_menu(
            SideKind::Drive {
                mounted: true,
                ejectable: false,
            },
            false,
        ));
        assert!(c.contains(&"side-unmount".to_owned()));
        assert!(commands(&side_menu(SideKind::Bookmark, false)).contains(&"side-remove".to_owned()));
    }
}
