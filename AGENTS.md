# Regeln für alle, die hier Code schreiben

Gilt für Menschen und Programme gleichermaßen. Mehr Hintergrund:
[docs/HANDOFF.md](docs/HANDOFF.md), [docs/DESIGN.md](docs/DESIGN.md).

## Sprache: jeder Text auf Deutsch und Englisch

**Wirklich jeder Text, den jemand sehen kann, muss auf Deutsch und Englisch
vorhanden sein und der Einstellung „Sprache“ folgen.** Keine Ausnahme für
kleine Dialoge, Tooltips, Fehlermeldungen, Menüs, Fenstertitel,
Benachrichtigungen, Platzhalter, Aufrufhilfen, Datums- und Zahlenformate
oder Kommentare in erzeugten Dateien.

Das gehört **von der ersten Zeile an** in jedes neue Programm und jede neue
Funktion, im selben Commit wie der Text. Später noch einmal über alles
drüberzugehen ist teurer und lässt Lücken.

So geht es (ausführlich in [docs/I18N.md](docs/I18N.md)):

1. Texte nie als nacktes Literal: `tr("…")`, `tr!("… {name}", name = x)`,
   `trn!("{n} Datei", "{n} Dateien", n)`, in Konstanten `mark("…")`. Der
   deutsche Text ist der Schlüssel.
2. Die englische Fassung im selben Zug in `crates/<programm>/i18n/en.toml`.
3. Beim Start `add_catalog(…)` und `orbit_settings::language::apply(&store)`;
   bei jeder Änderung der Einstellungen wieder `apply` und bei `true` die
   Oberfläche neu beschriften. Umschalten wirkt ohne Neustart.
4. Fremde Programme starten mit `orbit_settings::language::environment(&store)`,
   damit auch sie die Sprache übernehmen.
5. Mit beiden Sprachen ansehen, bevor es fertig heißt.

Der Test `every_program_speaks_both_languages` in `orbit-i18n` prüft alle
Crates des Workspace, auch neu hinzugekommene: Er schlägt an bei deutschen
Texten ohne `tr`, bei festen Texten in Widgets und bei fehlenden oder
überzähligen Katalogeinträgen. Er erkennt nicht jeden Text (etwa ein
deutsches Wort ohne Umlaut außerhalb eines Widgets); die Regel gilt trotzdem.
Seine Ausnahmeliste ist nur für Eigennamen und Adressen da.

Protokollmeldungen (`tracing`) bleiben englisch. Deutsche Texte sind neutral,
ohne Sie und ohne Du.

## Übriges

- Nur Rust; Shell nur unter `dev/` und `packaging/`. Dateikopf
  `// SPDX-License-Identifier: LicenseRef-MOL-1.0`.
- Abhängigkeiten nur MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0 oder Unicode,
  exakt gepinnt.
- Kein `unwrap`/`expect` in Laufzeitpfaden, `unsafe` nur mit Begründung, keine
  Platzhalter, keine TODOs.
- Code, Kommentare und Commits englisch, Dokumentation deutsch und knapp.
- Pink ist nur Akzent; das Aussehen nicht nebenbei umbauen.
- Das Badge „Clanker Index“ am Ende der `README.md` bleibt beim Umschreiben
  stehen.
- Vor jedem Push grün: `cargo fmt --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`, `cargo deny check`.
