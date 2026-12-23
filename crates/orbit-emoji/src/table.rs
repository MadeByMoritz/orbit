// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The signs the chooser offers.
//!
//! Two tables are built in, both as lines of seven columns with tabs
//! between them: the group, the sign, its form with the light skin tone
//! (empty when it has none), then name and words for the search in German,
//! then both in English; words are divided by `|`.
//!
//! `data/emoji.tsv` holds the emoji in the order of Unicode and is made by
//! `xtask-assets emoji` from `emoji-test.txt` and the annotations of CLDR
//! (Unicode License v3; the file says so in its first lines, which begin
//! with `#` and are no entries).
//! `data/signs.tsv` holds the special characters and is written by hand.

use std::sync::OnceLock;

use orbit_i18n::{mark, Language};

const EMOJI: &str = include_str!("../data/emoji.tsv");
const SIGNS: &str = include_str!("../data/signs.tsv");

/// The skin tone the tables carry; the chosen one takes its place.
const LIGHT: char = '\u{1F3FB}';
/// The five skin tones of Unicode, from light to dark.
const TONES: [char; 5] = [
    '\u{1F3FB}',
    '\u{1F3FC}',
    '\u{1F3FD}',
    '\u{1F3FE}',
    '\u{1F3FF}',
];
/// Tones to choose from: none (the yellow of the font) and the five.
pub const TONE_COUNT: u8 = 6;

/// A group of signs: a tab of the chooser.
pub struct Group {
    /// What the tab shows.
    pub icon: &'static str,
    pub name: &'static str,
    /// Drawn as emoji in colour; the others are text in the font of the
    /// desktop.
    pub emoji: bool,
}

pub const GROUPS: [Group; 14] = [
    Group {
        icon: "\u{1F600}",
        name: mark("Smileys und Gefühle"),
        emoji: true,
    },
    Group {
        icon: "\u{1F44B}",
        name: mark("Menschen und Körper"),
        emoji: true,
    },
    Group {
        icon: "\u{1F43B}",
        name: mark("Tiere und Natur"),
        emoji: true,
    },
    Group {
        icon: "\u{1F354}",
        name: mark("Essen und Trinken"),
        emoji: true,
    },
    Group {
        icon: "\u{1F697}",
        name: mark("Reisen und Orte"),
        emoji: true,
    },
    Group {
        icon: "\u{26BD}",
        name: mark("Aktivitäten"),
        emoji: true,
    },
    Group {
        icon: "\u{1F4A1}",
        name: mark("Gegenstände"),
        emoji: true,
    },
    Group {
        icon: "\u{2764}\u{FE0F}",
        name: mark("Symbole"),
        emoji: true,
    },
    Group {
        icon: "\u{1F3C1}",
        name: mark("Flaggen"),
        emoji: true,
    },
    Group {
        icon: "\u{201E}\u{201C}",
        name: mark("Satzzeichen und Typografie"),
        emoji: false,
    },
    Group {
        icon: "\u{2192}",
        name: mark("Pfeile und Formen"),
        emoji: false,
    },
    Group {
        icon: "\u{2211}",
        name: mark("Mathematik"),
        emoji: false,
    },
    Group {
        icon: "\u{20AC}",
        name: mark("Währungen und Einheiten"),
        emoji: false,
    },
    Group {
        icon: "\u{03A9}",
        name: mark("Buchstaben"),
        emoji: false,
    },
];

/// One emoji or special character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sign {
    pub group: u8,
    /// The sign itself, as it is typed without a skin tone.
    pub text: &'static str,
    /// The sign with the light skin tone, empty when it has no tones.
    toned: &'static str,
    /// Names in German and English.
    names: [&'static str; 2],
    /// Words to find it by, in German and English, divided by `|`.
    words: [&'static str; 2],
}

fn index(language: Language) -> usize {
    match language {
        Language::German => 0,
        Language::English => 1,
    }
}

impl Sign {
    pub fn name(&self, language: Language) -> &'static str {
        self.names[index(language)]
    }

    pub fn words(&self, language: Language) -> impl Iterator<Item = &'static str> {
        self.words[index(language)]
            .split('|')
            .filter(|w| !w.is_empty())
    }

    pub fn is_emoji(&self) -> bool {
        GROUPS.get(usize::from(self.group)).is_some_and(|g| g.emoji)
    }

    pub fn has_tones(&self) -> bool {
        !self.toned.is_empty()
    }

    /// The sign in skin tone `tone`: 0 is none, 1 to 5 from light to dark.
    pub fn with_tone(&self, tone: u8) -> String {
        match TONES.get(usize::from(tone).wrapping_sub(1)) {
            Some(t) if self.has_tones() => self.toned.replace(LIGHT, &t.to_string()),
            _ => self.text.to_owned(),
        }
    }
}

fn parse(text: &'static str) -> impl Iterator<Item = Sign> {
    text.lines().filter_map(|line| {
        let columns: Vec<&str> = line.split('\t').collect();
        let [group, text, toned, german, german_words, english, english_words] = columns[..] else {
            return None;
        };
        let group: u8 = group.parse().ok()?;
        (usize::from(group) < GROUPS.len() && !text.is_empty()).then_some(Sign {
            group,
            text,
            toned,
            names: [german, english],
            words: [german_words, english_words],
        })
    })
}

/// All signs, group after group.
pub fn all() -> &'static [Sign] {
    static ALL: OnceLock<Vec<Sign>> = OnceLock::new();
    ALL.get_or_init(|| parse(EMOJI).chain(parse(SIGNS)).collect())
}

/// The sign that is typed as `text`.
pub fn find(text: &str) -> Option<usize> {
    all().iter().position(|s| s.text == text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_of_the_tables_is_a_sign_and_every_group_has_some() {
        // Lines with `#` carry the notice of where the data comes from.
        let entries = |text: &str| text.lines().filter(|l| !l.starts_with('#')).count();
        let lines = entries(EMOJI) + entries(SIGNS);
        assert!(EMOJI.starts_with("# Made from emoji-test.txt"));
        assert_eq!(all().len(), lines);
        for (i, group) in GROUPS.iter().enumerate() {
            let count = all().iter().filter(|s| usize::from(s.group) == i).count();
            assert!(count >= 20, "{}: {count}", group.name);
        }
        // Groups follow each other, so a tab is a run of the table.
        assert!(all().windows(2).all(|w| w[0].group <= w[1].group));
        for sign in all() {
            for language in [Language::German, Language::English] {
                assert!(!sign.name(language).is_empty(), "{}", sign.text);
            }
        }
    }

    #[test]
    fn signs_are_named_in_both_languages() {
        let grin = all()[find("\u{1F600}").unwrap_or_else(|| panic!("no grin"))];
        assert_eq!(grin.name(Language::German), "grinsendes Gesicht");
        assert_eq!(grin.name(Language::English), "grinning face");
        assert!(grin.words(Language::German).any(|w| w == "lachen"));
        assert!(grin.is_emoji() && !grin.has_tones());
        let dash = all()[find("\u{2013}").unwrap_or_else(|| panic!("no dash"))];
        assert_eq!(dash.name(Language::German), "Halbgeviertstrich");
        assert!(!dash.is_emoji());
    }

    #[test]
    fn a_skin_tone_goes_where_the_emoji_wants_it() {
        let wave = all()[find("\u{1F44B}").unwrap_or_else(|| panic!("no hand"))];
        assert_eq!(wave.with_tone(0), "\u{1F44B}");
        assert_eq!(wave.with_tone(1), "\u{1F44B}\u{1F3FB}");
        assert_eq!(wave.with_tone(5), "\u{1F44B}\u{1F3FF}");
        // Two people holding hands: both get the tone.
        let pair = "\u{1F9D1}\u{200D}\u{1F91D}\u{200D}\u{1F9D1}";
        let pair = all()[find(pair).unwrap_or_else(|| panic!("no pair"))];
        assert_eq!(
            pair.with_tone(3),
            "\u{1F9D1}\u{1F3FD}\u{200D}\u{1F91D}\u{200D}\u{1F9D1}\u{1F3FD}"
        );
        // What has no tones stays as it is, whatever is chosen.
        let grin = all()[find("\u{1F600}").unwrap_or_else(|| panic!("no grin"))];
        assert_eq!(grin.with_tone(4), "\u{1F600}");
        assert_eq!(wave.with_tone(9), "\u{1F44B}");
    }
}
