# Orbit 1.4.0

## Fenster wechseln mit Alt+Tab

Alt+Tab geht durch die Fenster in der Reihenfolge, in der sie zuletzt benutzt wurden, Alt+Umschalt+Tab rückwärts. Solange Alt gehalten wird, zeigt die Mitte des Bildschirms die Fenster mit Symbol und Titel; Loslassen holt das gewählte nach vorn, Esc bricht ab, die Pfeiltasten gehen auch. Minimierte Fenster sind dabei und kommen zurück, wenn sie gewählt werden. Alt+F4 schließt das aktive Fenster.

## Updates im Desktop

- Die Leiste zeigt ein Zeichen, sobald Updates bereitstehen. Ein Klick darauf nennt die Zahl und öffnet die Einstellungen.
- Neue Seite „Aktualisierung“ in den Einstellungen: was von PinkStarOS und was von Debian bereitsteht, „Nach Updates suchen“ und „Jetzt aktualisieren“ mit dem Verlauf im Fenster. Dahinter arbeitet PinkPkg ab 1.2.0 (`pinkpkg pending`, `pinkpkg update`, `pinkpkg upgrade`); ohne PinkPkg sagt die Seite das.

## Das Telefon gehört dazu

Mit StarSync ab 1.1.0:

- Solange ein Telefon verbunden ist, sitzt StarSync als Zeichen in der Leiste, immer sichtbar statt hinter dem Pfeil. Sein Menü öffnet den Bildschirm des Telefons, schickt eine Datei oder lässt es klingeln.
- Der Dateimanager hat im Menü einer Datei „Ans Telefon senden“.
- Starsnip hat unter dem Bildschirmfoto den Knopf „Ans Telefon“.

Ohne StarSync fehlen die beiden Einträge, statt ins Leere zu führen.

## Emoji und Zeichen

Super+Punkt öffnet eine Auswahl über dem Desktop, wie Super+V die Zwischenablage:

- 1906 Emoji in neun Gruppen, dazu 317 Sonderzeichen: Satzzeichen und Typografie, Pfeile und Formen, Mathematik, Währungen und Einheiten, Buchstaben.
- Tippen sucht, in deutschen und englischen Namen und Suchwörtern („herz“, „lol“, „pfeil nach rechts“, „flagge deutschland“).
- Eingabe oder Klick tippt das Zeichen ins Fenster, das vorher die Tastatur hatte, bei jeder Tastaturbelegung und in jedem Programm. Mit Umschalt bleibt die Auswahl offen und sammelt mehrere; Strg+C kopiert, statt zu tippen.
- Sechs Hauttöne; der gewählte und die zuletzt benutzten Zeichen bleiben erhalten.
- Tab geht durch die Gruppen, Esc schließt.

Gezeichnet werden die Emoji mit Noto Color Emoji aus Debian. Was keine Schrift des Rechners als ein Bild zeichnet, wird nicht angeboten. In laufendem Text kommen Emoji jetzt in Farbe, auch in Komet.

Für Skripte: `orbitctl type "Text"` tippt beliebigen Text ins aktive Fenster.

## Bildschirm als Video aufnehmen

Starsnip fragt jetzt, ob ein Bild oder ein Video entstehen soll, und für ein Video nach dem Ton: ohne, Ton des Rechners, Mikrofon oder beides. Aufgenommen wird ein Bereich, ein Fenster oder der Bildschirm.

- Die Aufnahme läuft, bis sie beendet wird: mit Super+Umschalt+R, mit dem Zeichen für das Teilen in der Leiste oder im Starsnip-Fenster. Sie endet auch, wenn das aufgenommene Fenster geschlossen wird.
- Super+Umschalt+R startet ohne Starsnip eine Aufnahme des Bildschirms.
- Das Video liegt danach unter `Videos/Bildschirmaufnahmen` als MP4 (H.264, mit Ton AAC). Eine Benachrichtigung bietet Abspielen, Ordner zeigen und mit StarSync „Ans Telefon“ an.
- Dahinter steht das neue Programm `orbit-record` im Paket `orbit-starsnip`; `man orbit-record` nennt die Schalter.

Kodiert wird mit der Grafikkarte (VA-API), sonst mit OpenH264 auf dem Prozessor. Geprüft ist der Weg über den Prozessor; meldet der Kodierer der Grafikkarte in den ersten Sekunden einen Fehler, übernimmt von selbst der andere.

## Bildschirme an einer zweiten Grafikkarte

Bisher wurde nur die Grafikkarte benutzt, mit der der Rechner gestartet ist. Ein Bildschirm an einer zweiten (bei vielen Laptops die HDMI-Buchse an der zweiten Karte, manche Docks) blieb dunkel. Jetzt zeigen auch diese Bildschirme den Desktop.

Es rechnet weiter eine Karte. Kann sie direkt in die Bildspeicher der anderen malen, geschieht das; sonst geht das Bild über den Arbeitsspeicher, was langsamer ist und immer geht. HDR und das direkte Anzeigen von Vollbildfenstern gibt es nur an der ersten Karte.

Geprüft ist das mit zwei virtuellen Karten, also der Weg über den Arbeitsspeicher. Zeigt ein Bildschirm an der zweiten Karte auf echten Geräten Unsinn, erzwingt `ORBIT_COPIED_SCREENS=1` in der Umgebung des Compositors diesen geprüften Weg.

## Behoben

- **Zwischenablage mit der Maus.** Nach einem Klick auf einen Eintrag der Liste (Super+V) kam das Eingefügte nicht an, und das Fenster darunter nahm keine Tasten mehr, bis es neu angeklickt wurde. Die Tastatur blieb an der schon geschlossenen Liste hängen.
- **Menüs von Programmen in der Leiste** zeigten Unterstriche und das Zeichen `&` falsch.

## Für Programme

- `orbit-ipc`: Anfrage `Type` (Text tippen), Aktionen `switch-window next|previous` und `select-area`, Ereignisse `Switcher` und `AreaChosen`.
- Orbit Kit: `FontSpec::emoji`, `TextRenderer::glyph_count`.
- `xtask-assets emoji` packt die Emoji-Tabelle neu (Quellen: `emoji-test.txt` von Unicode und die Annotationen von CLDR, Unicode License v3, siehe `CREDITS.md`).
