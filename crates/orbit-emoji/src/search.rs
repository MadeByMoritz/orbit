// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Finds signs by what the user types: part of a name or of a word that
//! belongs to it, in the language of the desktop first and in the other
//! one too, because "lol" and "heart" are typed everywhere.

use orbit_i18n::Language;

use crate::table::Sign;

/// Small letters without the marks that are often left out when typing.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            'ä' | 'á' | 'à' | 'â' | 'å' | 'ã' => out.push('a'),
            'ö' | 'ó' | 'ò' | 'ô' | 'õ' => out.push('o'),
            'ü' | 'ú' | 'ù' | 'û' => out.push('u'),
            'é' | 'è' | 'ê' | 'ë' => out.push('e'),
            'í' | 'ì' | 'î' | 'ï' => out.push('i'),
            'ç' => out.push('c'),
            'ñ' => out.push('n'),
            'ß' => out.push_str("ss"),
            // Between the parts of a name; a search does not care.
            '-' | ':' | ',' | '(' | ')' | '\u{201E}' | '\u{201C}' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// A sign ready for the search.
struct Entry {
    /// Name and words, folded, for the language of the desktop and for
    /// the other one.
    names: [String; 2],
    words: [Vec<String>; 2],
}

/// How well `word` of a query fits one language of an entry; less is
/// better, `None` is not at all.
fn fit(word: &str, name: &str, words: &[String]) -> Option<u32> {
    if name == word {
        return Some(0);
    }
    if name.starts_with(word) {
        return Some(1);
    }
    if name.split(' ').any(|part| part.starts_with(word)) {
        return Some(2);
    }
    if words.iter().any(|w| w == word) {
        return Some(3);
    }
    if words
        .iter()
        .any(|w| w.split(' ').any(|part| part.starts_with(word)))
    {
        return Some(4);
    }
    // In the middle of a word only what is long enough to mean it.
    if word.chars().count() >= 3 {
        if name.contains(word) {
            return Some(5);
        }
        if words.iter().any(|w| w.contains(word)) {
            return Some(6);
        }
    }
    None
}

/// The signs in a form that is searched fast.
pub struct Index {
    entries: Vec<Entry>,
}

/// Worse than any fit in the language of the desktop.
const OTHER: u32 = 10;

impl Index {
    pub fn new(signs: &[Sign], language: Language) -> Self {
        let other = match language {
            Language::German => Language::English,
            Language::English => Language::German,
        };
        let entries = signs
            .iter()
            .map(|s| Entry {
                names: [fold(s.name(language)), fold(s.name(other))],
                words: [
                    s.words(language).map(fold).collect(),
                    s.words(other).map(fold).collect(),
                ],
            })
            .collect();
        Self { entries }
    }

    /// The signs that fit `query`, the best first; every word of the query
    /// has to fit. `signs` is the table the index was made of.
    pub fn find(&self, signs: &[Sign], query: &str) -> Vec<usize> {
        let folded = fold(query).split_whitespace().collect::<Vec<_>>().join(" ");
        let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let typed = query.trim();
        let mut found: Vec<(u32, usize)> = Vec::new();
        for (i, entry) in self.entries.iter().enumerate() {
            // The sign itself, typed or pasted.
            let own = signs.get(i).is_some_and(|s| s.text == typed);
            let mut total = 0;
            let fits = own
                || words.iter().all(|word| {
                    let here = fit(word, &entry.names[0], &entry.words[0]);
                    let there = fit(word, &entry.names[1], &entry.words[1]).map(|f| f + OTHER);
                    match here.into_iter().chain(there).min() {
                        Some(f) => {
                            total += f;
                            true
                        }
                        None => false,
                    }
                });
            // A whole name is better than any sum of its parts.
            let whole = entry.names[0] == folded || own;
            if fits {
                found.push((if whole { 0 } else { total + 1 }, i));
            }
        }
        // Equal fits stay in the order of the table.
        found.sort_by_key(|f| f.0);
        let mut seen: Vec<&str> = Vec::new();
        found
            .into_iter()
            .map(|f| f.1)
            .filter(|i| {
                // Some signs stand in two groups.
                let Some(sign) = signs.get(*i) else {
                    return false;
                };
                if seen.contains(&sign.text) {
                    return false;
                }
                seen.push(sign.text);
                true
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table;

    fn texts(language: Language, query: &str) -> Vec<&'static str> {
        let signs = table::all();
        Index::new(signs, language)
            .find(signs, query)
            .into_iter()
            .map(|i| signs[i].text)
            .collect()
    }

    #[test]
    fn a_name_is_found_by_its_beginning_and_the_best_fit_comes_first() {
        let found = texts(Language::German, "herz");
        // The red heart is named "rotes Herz", the suit of the cards just
        // "Herz": as an emoji first, then as a plain sign.
        assert_eq!(found[..2], ["\u{2665}\u{FE0F}", "\u{2665}"]);
        assert!(found.contains(&"\u{2764}\u{FE0F}"));
        assert!(found.len() > 10);
        // Capitals and umlauts are no obstacle.
        let arrows = texts(Language::German, "PFEIL  NACH RECHTS");
        assert_eq!(arrows[..2], ["\u{27A1}\u{FE0F}", "\u{2192}"]);
        assert!(texts(Language::German, "lacheln").contains(&"\u{1F642}"));
        assert!(texts(Language::German, "lächeln").contains(&"\u{1F642}"));
    }

    #[test]
    fn every_word_of_the_query_has_to_fit() {
        let found = texts(Language::German, "katze herz");
        assert!(found.contains(&"\u{1F63B}"), "{found:?}");
        assert!(!found.contains(&"\u{2665}"));
        assert!(texts(Language::German, "katze xyzzy").is_empty());
        assert!(texts(Language::German, "   ").is_empty());
    }

    #[test]
    fn the_other_language_is_found_too_but_after_the_own() {
        let found = texts(Language::German, "heart");
        assert!(found.contains(&"\u{2764}\u{FE0F}"));
        let found = texts(Language::English, "herz");
        assert!(found.contains(&"\u{2764}\u{FE0F}"));
        // "Flagge: Deutschland" in German, "flag: Germany" in English.
        assert_eq!(
            texts(Language::German, "deutschland")[0],
            "\u{1F1E9}\u{1F1EA}"
        );
        assert_eq!(texts(Language::English, "germany")[0], "\u{1F1E9}\u{1F1EA}");
    }

    #[test]
    fn a_sign_is_found_by_itself_and_only_once() {
        assert_eq!(texts(Language::German, "\u{20AC}"), ["\u{20AC}"]);
        // The degree sign stands with the mathematics and with the units.
        let found = texts(Language::German, "grad");
        assert_eq!(found.iter().filter(|t| **t == "\u{00B0}").count(), 1);
    }
}
