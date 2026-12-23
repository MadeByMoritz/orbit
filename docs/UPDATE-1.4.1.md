# Orbit 1.4.1

Zwei Nachträge zu [1.4.0](UPDATE-1.4.0.md), am selben Tag.

## Deutsch und Englisch

Gelang eine Bildschirmaufnahme nicht, nannte die Benachrichtigung den Grund nur auf Englisch. Die Gründe, die jemand selbst beheben kann, stehen jetzt in der Sprache des Desktops da: kein aktives Fenster, Bereich außerhalb des Bildschirms, Bildschirm abgezogen, kein Kodierer für Videos, Video nicht fertiggestellt. Technische Meldungen von GStreamer stehen dahinter in Klammern, wie sie kommen.

## Lizenzen

- Die Emoji-Tabelle (`crates/orbit-emoji/data/emoji.tsv`) nennt in ihren ersten Zeilen, woraus sie gemacht ist: `emoji-test.txt` (Unicode Emoji 16.0) und die Annotationen von CLDR 47, Copyright Unicode, Inc., Unicode License v3. `xtask-assets emoji` schreibt den Vermerk mit.
- `debian/copyright` jedes Pakets führt die beiden Dateien, die nicht unter der Moritz Open License stehen, jetzt einzeln auf: die Emoji-Tabelle (Unicode License v3, mit vollem Text) und die Städte mit ihren Zeitzonen aus GeoNames (CC BY 4.0). Bisher standen sie nur in `CREDITS.md`.

An den Programmen ändert sich sonst nichts.
