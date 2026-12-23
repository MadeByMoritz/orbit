// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! What the chooser remembers between two uses: the signs taken last and
//! the skin tone.

use std::path::{Path, PathBuf};

use orbit_xdg::BaseDirs;
use serde::{Deserialize, Serialize};

use crate::table::{self, TONE_COUNT};

/// Signs remembered: four rows of the chooser.
pub const REMEMBERED: usize = 44;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The signs taken last, the newest first, without skin tone.
    pub recent: Vec<String>,
    /// 0 for none, 1 to 5 from light to dark.
    pub tone: u8,
}

pub fn path(base: &BaseDirs) -> PathBuf {
    base.state_dir().join("emoji.toml")
}

impl State {
    /// What `text` holds, without what the table no longer knows.
    pub fn parse(text: &str) -> Self {
        let mut state: State = toml::from_str(text).unwrap_or_default();
        state.recent.retain(|s| table::find(s).is_some());
        state.recent.truncate(REMEMBERED);
        if state.tone >= TONE_COUNT {
            state.tone = 0;
        }
        state
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        orbit_settings::atomic::write_atomic(path, text.as_bytes())
    }

    /// `signs` were taken, in this order.
    pub fn took<'a>(&mut self, signs: impl IntoIterator<Item = &'a str>) {
        for sign in signs {
            self.recent.retain(|s| s != sign);
            self.recent.insert(0, sign.to_owned());
        }
        self.recent.truncate(REMEMBERED);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_sign_comes_first_and_none_twice() {
        let mut state = State::default();
        state.took(["\u{1F600}", "\u{2192}"]);
        state.took(["\u{1F600}"]);
        assert_eq!(state.recent, ["\u{1F600}", "\u{2192}"]);
        let all: Vec<&str> = table::all().iter().map(|s| s.text).take(60).collect();
        state.took(all.iter().copied());
        assert_eq!(state.recent.len(), REMEMBERED);
        assert_eq!(state.recent[0], all[59]);
    }

    #[test]
    fn what_was_saved_is_read_again_and_nonsense_is_dropped() {
        let mut state = State {
            tone: 3,
            ..State::default()
        };
        state.took(["\u{1F44B}"]);
        let text = toml::to_string(&state).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(State::parse(&text), state);
        let odd = State::parse("recent = [\"x\", \"\u{1F600}\"]\ntone = 77\n");
        assert_eq!(odd.recent, ["\u{1F600}"]);
        assert_eq!(odd.tone, 0);
        assert_eq!(State::parse("not toml at all ["), State::default());
    }
}
