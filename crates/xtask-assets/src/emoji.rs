// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Packs the emoji of Unicode with their German and English names for
//! `orbit-emoji`.
//!
//! The sources are `emoji-test.txt` from
//! <https://unicode.org/Public/emoji/> and the annotations of CLDR
//! (`common/annotations` and `common/annotationsDerived`, each for `de`
//! and `en`, here named `de.xml`, `de-derived.xml`, `en.xml` and
//! `en-derived.xml`); both under the Unicode License v3, see `CREDITS.md`.
//! The format is described in `orbit-emoji/src/table.rs`.

use std::collections::HashMap;
use std::path::Path;

use crate::{Context, Error, Result};

const OUT: &str = "crates/orbit-emoji/data/emoji.tsv";
/// The group of parts of emoji, which nobody types alone.
const COMPONENT: &str = "Component";
const TONES: std::ops::RangeInclusive<u32> = 0x1F3FB..=0x1F3FF;
const LIGHT: u32 = 0x1F3FB;
/// The sign that asks for the coloured form; CLDR names emoji without it.
const COLOURED: char = '\u{FE0F}';

/// First lines of the table; lines with `#` are no entries.
const NOTICE: &str = "\
# Made from emoji-test.txt (Unicode Emoji 16.0) and the annotations of CLDR 47,
# cut down to sign, group, names and words. Copyright © 1991-2025 Unicode, Inc.
# Unicode License v3, https://www.unicode.org/license.txt; its text is in
# THIRD-PARTY-LICENSES.
";

/// Name and words of one emoji in one language.
#[derive(Default, Clone)]
struct Words {
    name: String,
    words: String,
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The annotations of one file of CLDR, by the emoji without [`COLOURED`].
fn annotations(text: &str, into: &mut HashMap<String, Words>) {
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("<annotation cp=\"") else {
            continue;
        };
        let Some((cp, rest)) = rest.split_once('"') else {
            continue;
        };
        let Some((attrs, rest)) = rest.split_once('>') else {
            continue;
        };
        let Some((content, _)) = rest.split_once("</annotation>") else {
            continue;
        };
        let key: String = unescape(cp).chars().filter(|c| *c != COLOURED).collect();
        let entry = into.entry(key).or_default();
        if attrs.contains("type=\"tts\"") {
            entry.name = unescape(content).trim().to_owned();
        } else {
            entry.words = unescape(content)
                .split('|')
                .map(str::trim)
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join("|");
        }
    }
}

struct Entry {
    group: usize,
    emoji: String,
    name: String,
}

/// The emoji of `emoji-test.txt` in their order, and for those that come
/// in skin tones the form with the light tone, by the emoji without tone.
fn listed(text: &str) -> Result<(Vec<Entry>, HashMap<String, String>)> {
    let mut entries = Vec::new();
    let mut toned = HashMap::new();
    let mut groups: Vec<&str> = Vec::new();
    let mut skip = false;
    for (n, line) in text.lines().enumerate() {
        if let Some(group) = line.strip_prefix("# group: ") {
            skip = group == COMPONENT;
            if !skip {
                groups.push(group);
            }
            continue;
        }
        if skip || line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let bad = || Error::new(format!("emoji-test.txt line {}: not understood", n + 1));
        let (codes, rest) = line.split_once(';').ok_or_else(bad)?;
        let (status, comment) = rest.split_once('#').ok_or_else(bad)?;
        if status.trim() != "fully-qualified" {
            continue;
        }
        let codes: Vec<u32> = codes
            .split_whitespace()
            .map(|c| u32::from_str_radix(c, 16))
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| bad())?;
        let emoji: String = codes.iter().filter_map(|c| char::from_u32(*c)).collect();
        if codes.iter().any(|c| TONES.contains(c)) {
            // Only the form in which every tone is the light one stands for
            // the others: the picker swaps that tone for the chosen one.
            if codes.iter().all(|c| !TONES.contains(c) || *c == LIGHT) {
                let plain: String = codes
                    .iter()
                    .filter(|c| !TONES.contains(c))
                    .filter_map(|c| char::from_u32(*c))
                    .filter(|c| *c != COLOURED)
                    .collect();
                toned.entry(plain).or_insert(emoji);
            }
            continue;
        }
        // After the sign: the emoji, its version, its name.
        let name = comment
            .trim()
            .splitn(3, ' ')
            .nth(2)
            .ok_or_else(bad)?
            .to_owned();
        entries.push(Entry {
            group: groups.len().checked_sub(1).ok_or_else(bad)?,
            emoji,
            name,
        });
    }
    Ok((entries, toned))
}

fn pack(test: &str, german: &[&str], english: &[&str]) -> Result<String> {
    let (entries, toned) = listed(test)?;
    let (mut de, mut en) = (HashMap::new(), HashMap::new());
    for text in german {
        annotations(text, &mut de);
    }
    for text in english {
        annotations(text, &mut en);
    }
    // The notice the Unicode License asks for in a file made from its data.
    let mut out = String::from(NOTICE);
    for entry in &entries {
        let plain: String = entry.emoji.chars().filter(|c| *c != COLOURED).collect();
        let english = en.get(&plain).cloned().unwrap_or_default();
        let german = de.get(&plain).cloned().unwrap_or_default();
        let en_name = if english.name.is_empty() {
            entry.name.clone()
        } else {
            english.name
        };
        let mut german = german;
        if german.name.is_empty() {
            // A flag newer than the German names of CLDR is still a flag.
            match en_name.strip_prefix("flag: ") {
                Some(land) => {
                    german.name = format!("Flagge: {land}");
                    german.words = "Flagge".to_owned();
                }
                None => german.name = en_name.clone(),
            }
        }
        let de_name = german.name;
        let columns = [
            entry.group.to_string(),
            entry.emoji.clone(),
            toned.get(&plain).cloned().unwrap_or_default(),
            de_name,
            german.words,
            en_name,
            english.words,
        ];
        if columns.iter().any(|c| c.contains(['\t', '\n'])) {
            return Err(Error::new(format!("{}: a name holds a tab", entry.emoji)));
        }
        out.push_str(&columns.join("\t"));
        out.push('\n');
    }
    Ok(out)
}

pub fn build(root: &Path, from: &Path) -> Result<()> {
    let read = |name: &str| {
        let path = from.join(name);
        std::fs::read_to_string(&path).context(|| format!("reading {}", path.display()))
    };
    let test = read("emoji-test.txt")?;
    let german = [read("de.xml")?, read("de-derived.xml")?];
    let english = [read("en.xml")?, read("en-derived.xml")?];
    let table = pack(
        &test,
        &[&german[0], &german[1]],
        &[&english[0], &english[1]],
    )?;
    let out = root.join(OUT);
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(&out, &table).context(|| format!("writing {}", out.display()))?;
    let count = table.lines().filter(|l| !l.starts_with('#')).count();
    println!("{}: {count} emoji", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST: &str = "\
# group: Smileys & Emotion
# subgroup: face-smiling
1F600 ; fully-qualified # \u{1F600} E1.0 grinning face
263A FE0F ; fully-qualified # \u{263A}\u{FE0F} E0.6 smiling face
263A ; unqualified # \u{263A} E0.6 smiling face
# group: People & Body
1F44B ; fully-qualified # \u{1F44B} E0.6 waving hand
1F44B 1F3FB ; fully-qualified # \u{1F44B}\u{1F3FB} E1.0 waving hand: light skin tone
1F44B 1F3FC ; fully-qualified # \u{1F44B}\u{1F3FC} E1.0 waving hand: medium-light skin tone
# group: Flags
1F1E8 1F1F6 ; fully-qualified # \u{1F1E8}\u{1F1F6} E16.0 flag: Sark
# group: Component
1F3FB ; component # \u{1F3FB} E1.0 light skin tone
";

    const GERMAN: &str = "\
<annotation cp=\"\u{1F600}\">froh | lachen &amp; lol</annotation>
<annotation cp=\"\u{1F600}\" type=\"tts\">grinsendes Gesicht</annotation>
<annotation cp=\"\u{263A}\" type=\"tts\">lächelndes Gesicht</annotation>
";

    #[test]
    fn the_table_has_a_line_for_each_whole_emoji_with_its_names() {
        let table = pack(TEST, &[GERMAN], &[]).unwrap_or_else(|e| panic!("{e}"));
        assert!(table.starts_with("# Made from emoji-test.txt"));
        let lines: Vec<Vec<&str>> = table
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split('\t').collect())
            .collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[3][3..5], ["Flagge: Sark", "Flagge"]);
        assert_eq!(
            lines[0],
            [
                "0",
                "\u{1F600}",
                "",
                "grinsendes Gesicht",
                "froh|lachen & lol",
                "grinning face",
                ""
            ]
        );
        // CLDR names the emoji without the sign for colour.
        assert_eq!(lines[1][1], "\u{263A}\u{FE0F}");
        assert_eq!(lines[1][3], "lächelndes Gesicht");
        // The hand comes in tones and has no German name here.
        assert_eq!(lines[2][0], "1");
        assert_eq!(lines[2][2], "\u{1F44B}\u{1F3FB}");
        assert_eq!(lines[2][3], "waving hand");
    }
}
