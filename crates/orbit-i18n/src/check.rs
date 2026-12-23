// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Keeps the source texts and the English catalog of a program in step.
//!
//! A test of the program calls [`assert_complete`] with its `src`
//! directory and its catalog. The helper collects every text literal that
//! is handed to `tr`, `trf`, `trn`, `mark` or the macros `tr!` and `trn!`
//! and fails when one has no catalog entry, when the catalog holds entries
//! no source text uses, or when an entry lost a placeholder.

use std::collections::BTreeSet;
use std::path::Path;

/// The functions and macros whose first literal is a key.
const CALLS: [&str; 4] = ["tr", "trf", "trn", "mark"];

/// A text found in the source.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Found {
    /// The German text, the key of the catalog.
    pub key: String,
    /// The plural, for `trn`.
    pub plural: Option<String>,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Reads a string literal that starts at the opening quote; returns the
/// text and the rest after the closing quote.
fn literal(source: &str) -> Option<(String, &str)> {
    let mut chars = source.strip_prefix('"')?.char_indices();
    let body = &source[1..];
    let mut out = String::new();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &body[i + 1..])),
            '\\' => match chars.next()?.1 {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '0' => out.push('\0'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                'u' => {
                    let mut hex = String::new();
                    if chars.next()?.1 != '{' {
                        return None;
                    }
                    for (_, h) in chars.by_ref() {
                        if h == '}' {
                            break;
                        }
                        hex.push(h);
                    }
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                // A backslash before the line end swallows the break and
                // the indentation of the next line.
                '\n' => {
                    let rest = &body[chars.clone().next().map_or(body.len(), |(j, _)| j)..];
                    let skip = rest.len() - rest.trim_start().len();
                    let mut skipped = 0;
                    while skipped < skip {
                        skipped += chars.next()?.1.len_utf8();
                    }
                }
                _ => return None,
            },
            c => out.push(c),
        }
    }
    None
}

/// Skips whitespace and `//` comments.
fn skip_space(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        match s.strip_prefix("//") {
            Some(comment) => s = comment.split_once('\n').map_or("", |(_, rest)| rest),
            None => return s,
        }
    }
}

/// Every text of `source` that goes through a translation call.
pub fn collect(source: &str) -> Vec<Found> {
    let mut out = Vec::new();
    for name in CALLS {
        let mut rest = source;
        let mut before = ' ';
        while let Some(at) = rest.find(name) {
            let prev = rest[..at].chars().next_back().unwrap_or(before);
            let after = &rest[at + name.len()..];
            before = name.chars().next_back().unwrap_or(' ');
            rest = after;
            // `b.mark(…)` and other methods of the same name are not ours.
            if is_ident(prev) || prev == '.' {
                continue;
            }
            let call = after.strip_prefix('!').unwrap_or(after);
            let Some(args) = call.strip_prefix('(') else {
                continue;
            };
            let Some((key, tail)) = literal(skip_space(args)) else {
                continue;
            };
            let plural = (name == "trn")
                .then(|| skip_space(tail).strip_prefix(','))
                .flatten()
                .and_then(|t| literal(skip_space(t)))
                .map(|(p, _)| p);
            out.push(Found { key, plural });
        }
    }
    out
}

fn walk(dir: &Path, out: &mut Vec<Found>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            walk(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.extend(collect(&std::fs::read_to_string(&path)?));
        }
    }
    Ok(())
}

/// The `{name}` placeholders of a text.
pub fn placeholders(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        rest = &rest[start + 1..];
        if let Some(end) = rest.find('}') {
            let name = &rest[..end];
            if !name.is_empty() && name.chars().all(is_ident) {
                out.insert(name.to_owned());
            }
        }
    }
    out
}

/// What is wrong between the texts under `src_dir` and `catalog`; empty
/// when they agree.
pub fn problems(src_dir: &Path, catalog: &str) -> Vec<String> {
    let mut found = Vec::new();
    if let Err(e) = walk(src_dir, &mut found) {
        return vec![format!("{}: {e}", src_dir.display())];
    }
    let entries = match crate::parse_catalog(catalog) {
        Ok(e) => e,
        Err(e) => return vec![format!("catalog: {e}")],
    };
    found.sort();
    found.dedup();
    let mut out = Vec::new();
    let keys: BTreeSet<&str> = found.iter().map(|f| f.key.as_str()).collect();
    for f in &found {
        let Some((_, forms)) = entries.iter().find(|(k, _)| *k == f.key) else {
            out.push(format!("missing in the catalog: {:?}", f.key));
            continue;
        };
        if f.plural.is_some() && forms.one == forms.other {
            out.push(format!("needs the forms one and other: {:?}", f.key));
        }
        let mut want = placeholders(&f.key);
        if let Some(p) = &f.plural {
            want.extend(placeholders(p));
        }
        for text in [&forms.one, &forms.other] {
            let have = placeholders(text);
            // A singular may spell the count out ("one file").
            let relaxed = f.plural.is_some() && std::ptr::eq(text, &forms.one);
            for name in &want {
                if !have.contains(name) && !(relaxed && name == "n") {
                    out.push(format!("{:?}: the translation lost {{{name}}}", f.key));
                }
            }
            for name in &have {
                if !want.contains(name) {
                    out.push(format!("{:?}: the translation invents {{{name}}}", f.key));
                }
            }
        }
        if forms.one.trim().is_empty() || forms.other.trim().is_empty() {
            out.push(format!("empty translation: {:?}", f.key));
        }
    }
    for (key, _) in &entries {
        if !keys.contains(key.as_str()) {
            out.push(format!("orphan in the catalog: {key:?}"));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// What shows its text argument to the user.
const SHOWN: [&str; 12] = [
    "Label::new(",
    "Label::paragraph(",
    "Button::new(",
    "Switch::new(",
    "CheckBox::new(",
    "RadioButton::new(",
    "GroupBox::new(",
    ".placeholder(",
    ".subtitle(",
    "tooltip = Some(",
    "MenuItem::action(",
    "MenuItem::submenu(",
];

/// The string literals of `source` with the byte position of their
/// opening quote, without comments and without the tests at its end.
fn literals(source: &str) -> Vec<(usize, String)> {
    let end = source
        .find("#[cfg(test)]\n")
        .filter(|at| {
            let rest = &source[*at..];
            rest.lines()
                .skip(1)
                .find(|l| !l.starts_with("#["))
                .is_some_and(|l| l.starts_with("mod "))
        })
        .unwrap_or(source.len());
    let source = &source[..end];
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(c) = source[at..].chars().next() {
        let rest = &source[at..];
        let raw = rest
            .strip_prefix('r')
            .map(|r| r.len() - r.trim_start_matches('#').len())
            .filter(|n| rest[1 + n..].starts_with('"'))
            .filter(|_| !source[..at].chars().next_back().is_some_and(is_ident));
        if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with("/*") {
            at += rest.find("*/").map_or(rest.len(), |n| n + 2);
        } else if let Some(hashes) = raw {
            let open = hashes + 2;
            let close = format!("\"{}", "#".repeat(hashes));
            let len = rest[open..].find(&close).unwrap_or(rest.len() - open);
            out.push((at + 1 + hashes, rest[open..open + len].to_owned()));
            at += (open + len + close.len()).min(rest.len());
        } else if c == '"' {
            match literal(rest) {
                Some((text, tail)) => {
                    out.push((at, text));
                    at += rest.len() - tail.len();
                }
                None => at += 1,
            }
        } else if c == '\'' {
            // A character, not a lifetime: '"' would open a string.
            let mut chars = rest.char_indices().skip(1);
            let first = chars.next();
            let quote = if first.is_some_and(|(_, c)| c == '\\') {
                chars.next();
                chars.find(|(_, c)| *c == '\'')
            } else {
                chars.next().filter(|(_, c)| *c == '\'')
            };
            at += quote.map_or(1, |(n, _)| n + 1);
        } else {
            at += c.len_utf8();
        }
    }
    out
}

/// Words that give a German text away when it has no umlaut.
const GERMAN: [&str; 24] = [
    "ist", "nicht", "der", "die", "das", "und", "wird", "werden", "kein", "keine", "mit", "von",
    "zum", "zur", "auf", "ein", "eine", "oder", "nur", "noch", "sich", "wurde", "beim", "fehlt",
];

fn looks_german(text: &str) -> bool {
    text.chars().count() > 1 && text.contains(|c| "äöüßÄÖÜ„".contains(c))
        || text.contains(' ')
            && text
                .split(|c: char| !c.is_alphabetic())
                .any(|word| GERMAN.contains(&word))
}

/// Texts of `source` that would always show in one language: those that
/// are German by their letters or words anywhere, and any other handed to a widget
/// directly, that do not go through a translation call.
pub fn fixed_texts(source: &str) -> Vec<String> {
    let known: BTreeSet<String> = collect(source)
        .into_iter()
        .flat_map(|f| [Some(f.key), f.plural])
        .flatten()
        .collect();
    literals(source)
        .into_iter()
        .filter(|(at, text)| {
            let german = looks_german(text);
            let before = source[..*at].trim_end();
            let shown =
                SHOWN.iter().any(|s| before.ends_with(s)) && text.contains(char::is_alphabetic);
            (german || shown) && !known.contains(text)
        })
        .map(|(_, text)| text)
        .collect()
}

/// Fails the calling test with the full list of [`problems`].
///
/// ```no_run
/// let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
/// orbit_i18n::check::assert_complete(&src, "\"Hallo\" = \"Hello\"\n");
/// ```
pub fn assert_complete(src_dir: &Path, catalog: &str) {
    let list = problems(src_dir, catalog);
    assert!(
        list.is_empty(),
        "{} translation problem(s):\n{}",
        list.len(),
        list.join("\n")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(source: &str) -> Vec<String> {
        collect(source).into_iter().map(|f| f.key).collect()
    }

    #[test]
    fn calls_and_macros_are_found() {
        let src = r#"
            let a = tr("Hintergrund");
            let b = tr!("{name} wird gelöscht", name = n);
            let c = orbit_i18n::trf("Noch {n} s", &[("n", &3)]);
            const M: &str = mark("Einfarbig");
            let d = tr(
                // long texts move to their own line
                "Ein \"Zitat\" mit \\ und \u{e4}",
            );
        "#;
        let mut k = keys(src);
        k.sort();
        assert_eq!(
            k,
            vec![
                "Ein \"Zitat\" mit \\ und ä",
                "Einfarbig",
                "Hintergrund",
                "Noch {n} s",
                "{name} wird gelöscht",
            ]
        );
    }

    #[test]
    fn texts_in_one_language_are_found() {
        let src = r##"
            // "Größe" in a comment
            let a = tr("Öffnen"); let b = "Schließen"; let c = 'ä'; let d = '"'; let z = "{e} ist weg";
            let e = Button::new("Cancel"); let f = Label::new(tr("Name"));
            let g = Label::new(""); let h = "system-run"; let i: &'static str = "x";
            let j = r#"„roh“"#; let k = trn!("{n} Öl", "{n} Öle", 2);
            #[cfg(test)]
            mod tests {
                const X: &str = "für den Test";
            }
        "##
        .replace("\n            ", "\n");
        assert_eq!(
            fixed_texts(&src),
            ["Schließen", "{e} ist weg", "Cancel", "„roh“"]
        );
    }

    /// Texts that are the same in every language: names and addresses.
    const ALLOWED: &[(&str, &str)] = &[
        ("orbit-settings-app", "PinkStarOS"),
        ("orbit-settings-app", "~/Downloads/wlan.cer"),
        ("orbit-settings-app", "~/Downloads/name.p12"),
        ("orbit-settings-app", "schule.pinkstaros.local"),
        ("orbit-settings-app", "example.name@edu.pinkstaros.local"),
        ("orbit-settings-app", "9.9.9.9#dns.quad9.net"),
        // What the tab of the punctuation shows: two signs, not a text.
        ("orbit-emoji", "\u{201E}\u{201C}"),
    ];

    /// Every program of the workspace, also one that is added tomorrow.
    #[test]
    fn every_program_speaks_both_languages() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap_or(Path::new("."));
        let mut bad = Vec::new();
        for entry in std::fs::read_dir(crates).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let src = entry.path().join("src");
            if name == "orbit-i18n" || !src.is_dir() {
                continue;
            }
            let mut files = Vec::new();
            sources(&src, &mut files);
            let mut translated = Vec::new();
            for file in files {
                // Tests in files of their own.
                if file.ends_with("tests.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&file).unwrap_or_default();
                translated.extend(collect(&text));
                for fixed in fixed_texts(&text) {
                    if !ALLOWED.contains(&(name.as_str(), fixed.as_str())) {
                        bad.push(format!("{}: {fixed:?} needs tr()", file.display()));
                    }
                }
            }
            if !translated.is_empty() {
                let catalog = entry.path().join("i18n/en.toml");
                match std::fs::read_to_string(&catalog) {
                    Ok(text) => bad.extend(
                        problems(&src, &text)
                            .into_iter()
                            .map(|p| format!("{name}: {p}")),
                    ),
                    Err(_) => bad.push(format!("{} is missing", catalog.display())),
                }
            }
        }
        assert!(bad.is_empty(), "{} text(s):\n{}", bad.len(), bad.join("\n"));
    }

    fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn other_identifiers_and_variables_are_skipped() {
        let src = r#"
            let a = str("nein"); let b = tr(variable); let c = attr("x");
            let d = pattr!("y"); let e = self.tr; mark_done("z");
            builder.mark("kein.text", row); x.tr("auch nicht");
        "#;
        assert!(keys(src).is_empty());
    }

    #[test]
    fn plural_calls_carry_both_forms() {
        let src =
            "trn!(\"{n} Gerät\", \"{n} Geräte\", count); trn(\n\"{n} Tag\",\n\"{n} Tage\", 2, &[])";
        let found = collect(src);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].plural.as_deref(), Some("{n} Geräte"));
        assert_eq!(found[1].key, "{n} Tag");
        assert_eq!(found[1].plural.as_deref(), Some("{n} Tage"));
    }

    #[test]
    fn line_continuations_join_the_text() {
        let src = "tr(\"Eins \\\n            zwei\")";
        assert_eq!(keys(src), vec!["Eins zwei"]);
    }

    #[test]
    fn placeholders_are_listed() {
        let p = placeholders("{n} von {gesamt} { } {a-b}");
        assert_eq!(p.into_iter().collect::<Vec<_>>(), vec!["gesamt", "n"]);
    }

    fn dir_with(source: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let sub = dir.path().join("ui");
        std::fs::create_dir(&sub).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(sub.join("page.rs"), source).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(dir.path().join("notes.txt"), "tr(\"kein Quelltext\")")
            .unwrap_or_else(|e| panic!("{e}"));
        dir
    }

    #[test]
    fn complete_catalogs_pass() {
        let dir = dir_with(
            "tr(\"Ton\"); trn!(\"{n} Gerät\", \"{n} Geräte\", n); tr!(\"Mit {x}\", x = 1);",
        );
        let catalog = "\"Ton\" = \"Sound\"\n\"{n} Gerät\" = { one = \"one device\", other = \"{n} devices\" }\n\"Mit {x}\" = \"With {x}\"\n";
        assert_eq!(problems(dir.path(), catalog), Vec::<String>::new());
        assert_complete(dir.path(), catalog);
    }

    #[test]
    fn gaps_orphans_and_lost_placeholders_are_reported() {
        let dir = dir_with("tr(\"Ton\"); tr(\"Bild\"); trn!(\"{n} Tag\", \"{n} Tage\", n); tr!(\"Mit {x}\", x = 1);");
        let catalog = "\"Ton\" = \"\"\n\"Alt\" = \"Old\"\n\"{n} Tag\" = \"{n} days\"\n\"Mit {x}\" = \"With {y}\"\n";
        let p = problems(dir.path(), catalog);
        assert!(
            p.iter().any(|l| l == "missing in the catalog: \"Bild\""),
            "{p:?}"
        );
        assert!(
            p.iter().any(|l| l == "orphan in the catalog: \"Alt\""),
            "{p:?}"
        );
        assert!(p.iter().any(|l| l == "empty translation: \"Ton\""), "{p:?}");
        assert!(p.iter().any(|l| l.contains("needs the forms")), "{p:?}");
        assert!(p.iter().any(|l| l.contains("lost {x}")), "{p:?}");
        assert!(p.iter().any(|l| l.contains("invents {y}")), "{p:?}");
        assert!(problems(dir.path(), "broken")
            .iter()
            .any(|l| l.starts_with("catalog:")));
        assert!(!problems(&dir.path().join("fehlt"), "").is_empty());
    }
}
