# Orbit 1.2.0

## Starsnip

Starsnip ist das neue Programm für Bildschirmfotos. Es nimmt einen Bereich, das aktive Fenster oder den Bildschirm auf, auf Wunsch nach 3, 5 oder 10 Sekunden, und zeigt das Ergebnis danach an. Von dort lässt sich die Datei kopieren, in einen anderen Ordner speichern, öffnen, im Ordner zeigen oder in den Papierkorb legen. Das eigene Fenster ist nie im Bild.

Die Tasten bleiben wie bisher: Druck für den Bildschirm, Umschalt+Druck für einen Bereich, Super+Druck für das Fenster. Die Bilder liegen weiter unter „Bildschirmfotos“ im Bilderordner und zusätzlich in der Zwischenablage. Starsnip steht im Startmenü und kommt als Paket `orbit-starsnip` mit `orbit-desktop`. Im Terminal: `starsnip --area`, `--window` oder `--screen`, dazu `--delay <Sekunden>`.

Wird die Auswahl eines Bereichs mit Esc oder der rechten Maustaste verlassen, meldet der Compositor das jetzt als Ereignis `screenshot-cancelled`.

## Systemtöne

Alle Töne des Desktops stehen jetzt in derselben Tonart (D-Dur ohne Quarte und Septime). „Aufsteigend“ und „Absteigend“ lagen vorher einen Ganzton daneben und klangen neben Meldungen und Glocke schief; „Sanft“ und der Testton der Lautsprecher sind ebenfalls angepasst. Wer einen Klang gewählt hat, behält ihn, er klingt nur passend zum Rest.

Neu sind zwei Klänge und zwei Anlässe:

- „Auslöser“ bei jedem Bildschirmfoto, auch während „Nicht stören“, weil man es selbst ausgelöst hat.
- „Willkommen“ einmal nach dem Anmelden.

Beide lassen sich unter Einstellungen › Ton › Systemtöne ändern oder abschalten. In `desktop.toml` heißen sie `screenshot` und `login` im Abschnitt `[sounds]`; die Klänge haben die Nummern 1 bis 7.

## Für Programme auf Orbit Kit

`orbit-settings` kennt die beiden neuen Felder. Programme, die Orbit-Crates fest einbinden (DayBreak, Kosmos, Sanctuary), müssen auf diesen Stand gehoben werden, damit sie den Abschnitt `[sounds]` vollständig lesen.
