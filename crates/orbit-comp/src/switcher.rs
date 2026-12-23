// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The window switcher (Alt+Tab).
//!
//! The first press of the shortcut lists the windows of the desktops that
//! are shown, the one used last first, and stands on the window used
//! before the focused one. Every further press goes one on, with Shift one
//! back. Letting go of the modifiers shows the window it stands on; Escape
//! leaves everything as it was. The windows themselves are not touched
//! until then, so the order of their last use stays what it was.
//!
//! The compositor keeps the list and decides; the shell is told through
//! [`orbit_ipc::Event::Switcher`] and shows it. Without a shell the
//! switcher still works, only unseen.

use orbit_ipc::Event;

use crate::state::{Comp, WinId};

/// The windows the switcher goes through and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switcher {
    pub windows: Vec<WinId>,
    pub at: usize,
}

impl Switcher {
    /// A switcher over `windows`, one step away from `focused`.
    pub fn start(windows: Vec<WinId>, focused: Option<WinId>, forward: bool) -> Option<Switcher> {
        if windows.is_empty() {
            return None;
        }
        let mut switcher = Switcher { windows, at: 0 };
        // The focused window is the first of the list: one step leaves it.
        // Without a focused window the first one is the nearest choice.
        if focused.is_some_and(|f| switcher.windows.first() == Some(&f)) {
            switcher.step(forward);
        } else if !forward {
            switcher.at = switcher.windows.len() - 1;
        }
        Some(switcher)
    }

    /// One window on, or back, around the ends.
    pub fn step(&mut self, forward: bool) {
        let n = self.windows.len();
        if n == 0 {
            return;
        }
        self.at = if forward {
            (self.at + 1) % n
        } else {
            (self.at + n - 1) % n
        };
    }

    pub fn chosen(&self) -> Option<WinId> {
        self.windows.get(self.at).copied()
    }

    /// Forgets windows that are gone and keeps standing on the same one,
    /// or on its neighbour when that one is gone. False when none is left.
    pub fn keep(&mut self, alive: impl Fn(WinId) -> bool) -> bool {
        let chosen = self.chosen();
        let before: Vec<WinId> = std::mem::take(&mut self.windows);
        self.windows = before.iter().copied().filter(|w| alive(*w)).collect();
        self.at = chosen
            .and_then(|c| self.windows.iter().position(|w| *w == c))
            .unwrap_or_else(|| self.at.min(self.windows.len().saturating_sub(1)));
        !self.windows.is_empty()
    }
}

impl Comp {
    /// The windows of the desktops that are shown, by last use: those of
    /// the active screen first.
    fn switcher_windows(&self) -> Vec<WinId> {
        let mut outputs: Vec<&String> = self.workspaces.keys().collect();
        outputs.sort();
        if let Some(active) = &self.active_output {
            outputs.sort_by_key(|o| *o != active);
        }
        outputs
            .into_iter()
            .filter_map(|o| self.workspaces.get(o))
            .flat_map(|ws| ws.active().recent())
            .filter(|id| self.windows.contains_key(id))
            .collect()
    }

    fn tell_switcher(&mut self) {
        let event = match &self.switcher {
            Some(s) => Event::Switcher {
                windows: s.windows.clone(),
                chosen: s.chosen(),
            },
            None => Event::Switcher {
                windows: Vec::new(),
                chosen: None,
            },
        };
        self.ipc_broadcast(event);
    }

    /// The shortcut of the switcher: opens it or goes one window on.
    pub fn switch_window(&mut self, forward: bool) {
        let alive: Vec<WinId> = self.windows.keys().copied().collect();
        match &mut self.switcher {
            Some(s) => {
                if s.keep(|w| alive.contains(&w)) {
                    s.step(forward);
                } else {
                    self.switcher = None;
                }
            }
            None => {
                self.switcher = Switcher::start(self.switcher_windows(), self.focused, forward);
            }
        }
        self.tell_switcher();
    }

    /// Whether the switcher is open.
    pub fn switching(&self) -> bool {
        self.switcher.is_some()
    }

    /// Closes the switcher; with `show` the window it stands on comes to
    /// the front, otherwise everything stays as it was.
    pub fn end_switching(&mut self, show: bool) {
        let Some(switcher) = self.switcher.take() else {
            return;
        };
        self.tell_switcher();
        if let (true, Some(id)) = (show, switcher.chosen()) {
            if self.windows.contains_key(&id) {
                self.activate(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_step_leaves_the_focused_window() {
        let s = Switcher::start(vec![7, 5, 3], Some(7), true);
        assert_eq!(s.as_ref().and_then(Switcher::chosen), Some(5));
        let s = Switcher::start(vec![7, 5, 3], Some(7), false);
        assert_eq!(s.as_ref().and_then(Switcher::chosen), Some(3));
        // Nothing has the focus (an empty desktop was clicked): the window
        // used last is the first choice.
        let s = Switcher::start(vec![7, 5, 3], None, true);
        assert_eq!(s.as_ref().and_then(Switcher::chosen), Some(7));
        assert_eq!(Switcher::start(Vec::new(), None, true), None);
        // One window alone is chosen again.
        let s = Switcher::start(vec![7], Some(7), true);
        assert_eq!(s.as_ref().and_then(Switcher::chosen), Some(7));
    }

    #[test]
    fn steps_go_around_both_ends() {
        let Some(mut s) = Switcher::start(vec![1, 2, 3], Some(1), true) else {
            panic!("no switcher");
        };
        assert_eq!(s.chosen(), Some(2));
        s.step(true);
        assert_eq!(s.chosen(), Some(3));
        s.step(true);
        assert_eq!(s.chosen(), Some(1));
        s.step(false);
        assert_eq!(s.chosen(), Some(3));
    }

    #[test]
    fn a_window_that_closes_meanwhile_is_dropped() {
        let Some(mut s) = Switcher::start(vec![1, 2, 3, 4], Some(1), true) else {
            panic!("no switcher");
        };
        s.step(true);
        assert_eq!(s.chosen(), Some(3));
        // Another one closes: the choice stays.
        assert!(s.keep(|w| w != 2));
        assert_eq!((s.windows.clone(), s.chosen()), (vec![1, 3, 4], Some(3)));
        // The chosen one closes: its place is taken by the next.
        assert!(s.keep(|w| w != 3));
        assert_eq!(s.chosen(), Some(4));
        assert!(!s.keep(|_| false));
    }
}
