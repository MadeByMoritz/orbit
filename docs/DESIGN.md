# Architektur und Designsprache

Dieses Dokument legt fest, wie der Desktop von PinkStarOS aufgebaut ist, welche
Bibliotheken er nutzt und wie er aussieht. Es gilt für alle Crates im Repo.

## Prozesse

| Prozess | Aufgabe |
|---|---|
| `orbit-comp` | Wayland-Compositor: Ausgabe, Eingabe, Fensterverwaltung (Kacheln), Server-Dekorationen, Hintergrund, IPC-Server |
| Shell-Prozesse | Leiste, Startmenü, Benachrichtigungen, Sperrbildschirm. Jeder ist ein eigener Wayland-Client über `wlr-layer-shell`, damit ein Absturz der Shell nie den Compositor mitreißt |
| `orbitctl` | Kommandozeile für den IPC-Socket: Zustand abfragen, Aktionen auslösen, Ereignisse mitlesen, Screenshots |

Der Compositor ist der einzige Prozess mit Zugriff auf DRM und Eingabegeräte.
Den Zugang zum Seat vermittelt libseat (seatd oder logind). Alle anderen
Prozesse laufen als gewöhnliche Clients.

## Crates im Repo

| Crate | Inhalt |
|---|---|
| `crates/orbit-comp` | Compositor (Binärdatei `orbit-comp`) |
| `crates/orbit-kit` | Gemeinsames Widget-Kit: Farben, Maße, Schriften, Text, plastische Grundformen (Verläufe, Bevel, Knöpfe, Titelleisten), Widgets und das Wayland-Backend für Fenster, Layer-Shell, Popups, Zwischenablage und Drag and Drop (Feature `wayland`). Wird von allen Shell-Prozessen und später auch vom Compositor für die Dekorationen genutzt, damit alles gleich aussieht |
| `crates/orbit-ipc` | IPC-Protokoll (Typen für Anfragen, Antworten, Ereignisse, Aktionen) und die Binärdatei `orbitctl` |
| `crates/orbit-auth` | PAM, Passwörter, Benutzerliste, Greeter-Protokoll (siehe [LOGIN.md](LOGIN.md)) |
| `crates/orbit-lock` | Grafische Anmeldung `orbit-auth` und Sperrbildschirm `orbit-lock` mit gemeinsamer Kit-Oberfläche |
| `crates/orbit-greeterd` | Login-Dienst `orbit-greeterd` und Text-Client `orbit-greeter-cli` |
| `crates/orbit-system` | UI-unabhängige Anbindung der Systemdienste: Energie, Helligkeit, Netzwerk, Bluetooth, Audio, Zeit, Benachrichtigungs-Server, Tray. Beschrieben in [SYSTEM.md](SYSTEM.md) |
| `crates/orbit-term` | UI-unabhängiger Kern des Terminals: PTY und Kindprozess, VT/xterm-Emulation, Scrollback mit Reflow, Auswahl, Suche, Tastatur- und Mauskodierung, Farbschema. Beschrieben in [TERMINAL.md](TERMINAL.md) |
| `crates/orbit-shell` | Leiste mit Startmenü (`orbit-panel`), Benachrichtigungen und OSD (`orbit-notifyd`); reine Modelle getrennt von den Kit-Widgets. Beschrieben in [SHELL.md](SHELL.md) |
| `crates/orbit-session` | Sitzungsprogramm `orbit-session`: Umgebung, Compositor, Shell-Teile mit Neustart-Überwachung, XDG-Autostart, Abmelden |
| `crates/orbit-settings` | Gemeinsame Benutzer-Einstellungen aller Teile (typisierte Abschnitte, Migration, atomisches Schreiben, Live-Reload) und die Hintergrund-Rotation samt Auswahl der Bildvariante pro Ausgabe |

## Anmeldung

`orbit-greeterd` (root) belegt VT 7, startet dort den Compositor mit dem
Anmeldebildschirm als Benutzer `orbit-greeter`, führt PAM in je einem
Worker-Prozess pro Anmeldung aus und startet danach die Sitzung mit den
Rechten des Benutzers. Greeter und Sperrbildschirm teilen die Bibliothek
`orbit-auth` (PAM, Konversation, Benutzerliste, Protokoll). Einzelheiten
in [LOGIN.md](LOGIN.md).

## Sitzung (`orbit-session`)

Die Anmeldung startet `orbit-session` (`packaging/session/pinkstaros.desktop`
für `/usr/share/wayland-sessions`).

1. Umgebung: `XDG_CURRENT_DESKTOP=PinkStarOS`, `XDG_SESSION_DESKTOP`,
   `XDG_SESSION_TYPE`; Cursor- und Qt-Variablen aus [THEMES.md](THEMES.md)
   nur, wenn Anmeldung oder environment.d sie nicht setzen. environment.d
   kommt über die Eigenschaft `Environment` des systemd-Benutzer-Managers;
   `WAYLAND_DISPLAY`, `DISPLAY` und `ORBIT_SOCKET` werden daraus nie
   übernommen (sie gehören zu einem laufenden Compositor). Alles, was
   Sitzung und Compositor starten, erbt diese Umgebung.
2. `~/.config/gtk-4.0/gtk.css` wird aus `pinkstaros/user-gtk-4.0.css` der
   Datenordner angelegt, aber nie überschrieben.
3. Compositor starten, auf seinen IPC-Socket warten, `WAYLAND_DISPLAY` und
   `DISPLAY` (sobald XWayland läuft) per IPC-Zustand erfahren und über
   `SetEnvironment` (systemd) und `UpdateActivationEnvironment` (D-Bus)
   weitergeben.
4. Shell-Teile aus `session.toml` (Standard: `orbit-panel`,
   `orbit-notifyd`); fehlende Programme werden übersprungen und
   geloggt. Danach XDG-Autostart (`Hidden`, `OnlyShowIn`/`NotShowIn`,
   `TryExec`; gleichnamige Benutzer-Einträge verdecken systemweite).
5. Überwachung über pidfds und einen signalfd in einem einzigen `poll`
   (kein Timer im Leerlauf). Ein abgestürzter Teil kommt nach 1, 2, 4 …
   höchstens 60 s wieder, ein Lauf über 30 s setzt die Pause zurück
   (reiner Zustandsautomat `supervise` mit Unit-Tests). Compositor und
   Fenster bleiben dabei unberührt.
6. Ende: SIGTERM, SIGINT oder SIGHUP schicken dem Compositor `logout`. Der
   bittet alle Fenster, sich zu schließen, und endet, sobald sie weg sind
   (höchstens 5 s). Endet der Compositor, bekommen alle Teile SIGTERM,
   nach 3 s SIGKILL; die Sitzungsvariablen werden aus systemd entfernt.

## IPC

- Socket: `$XDG_RUNTIME_DIR/pinkstaros/comp.sock` (Unix-Stream-Socket, nur für
  den eigenen Benutzer lesbar). Mit `ORBIT_SOCKET` lässt sich ein anderer Pfad
  setzen, etwa für Test-Instanzen.
- Format: zeilenweises JSON, eine Nachricht pro Zeile, UTF-8.
- Anfrage: `{"cmd":"state"}`, `{"cmd":"action","action":"focus left"}`,
  `{"cmd":"screenshot","path":"/tmp/a.png"}`, `{"cmd":"subscribe"}`,
  `{"cmd":"reload"}`, `{"cmd":"quit"}`.
- Antwort: `{"ok":true,"data":...}` oder `{"ok":false,"error":"..."}`.
- Ereignisse nach `subscribe`: `focus`, `desktop`, `tiling`,
  `window-opened` und `window-changed` (jeweils mit dem vollständigen
  Fensterzustand: id, Titel, app_id, Ausgabe, Desktop, Geometrie, aktiv,
  minimiert, maximiert, Vollbild, schwebend, immer vorn, dringend, X11),
  `window-closed`, `output-added`, `output-removed`, `config-reloaded` und
  `custom` (aus der Aktion `emit`, etwa `start-menu-toggle` für Super allein),
  `locked`, `unlocked`, `lock-client-gone`, `lock-failed` (mit Grund) und
  `screen-power` (an/aus), `screenshot-saved` (Pfad).
  `window-changed` kommt bei jeder Änderung, die ein Client sehen könnte; die
  künftige Leiste braucht damit keinen eigenen Abgleich.
- Aktionen auf ein bestimmtes Fenster: `window <id> <aktion>`, z. B.
  `window 7 activate` (auf seinen Desktop wechseln, wiederherstellen,
  fokussieren), `window 7 minimize`, `window 7 close`,
  `window 7 move-to-desktop 3`, `window 7 toggle-floating`,
  `window 7 keep-above`. Das spätere Fenstermenü (Rechtsklick) nutzt genau
  diese Aktionen.
- Aktionen sind dieselben Zeichenketten wie in der Tastenbelegung der Config
  (`desktop 3`, `move-to-desktop 2`, `focus left`, `spawn foot`, ...). Ein Parser
  im Crate `orbit-ipc` wird von Compositor und `orbitctl` geteilt.
- Ein langsamer oder kaputter IPC-Client wird getrennt, sobald sein
  Sendepuffer 1 MiB übersteigt oder er ungültige Daten schickt. Er blockiert
  den Compositor nie.

## Konfiguration

- Ort: `~/.config/pinkstaros/*.toml` (genauer `$XDG_CONFIG_HOME/pinkstaros`).
  Der Compositor liest `compositor.toml` (Tastenkürzel, Terminal,
  Zeiger-Thema, Kachel-Abstand, Ausgaben) und aus `orbit-settings`
  `input.toml` (Tastatur, Maus, Touchpad), `desktop.toml` (Animationen, später
  Inaktivität) und `background.toml`.
- Umzug aus `compositor.toml` (Version 1 auf 2, Modul `migrate`): `[input]`,
  `[animations]` und ein gesetzter `[background]` werden beim Start in die
  gemeinsamen Dateien geschrieben, aber nur, wenn es diese noch nicht gibt
  (eine vorhandene gemeinsame Datei ist neuer und gewinnt). Die alte Datei
  bleibt als `compositor.toml.v1` liegen; aus dem Text werden nur die
  umgezogenen Abschnitte herausgeschnitten, Kommentare und alle anderen Werte
  bleiben stehen. Ergibt der neue Text nicht exakt dieselbe Konfiguration,
  wird nichts umgeschrieben. Eine mit `--config` übergebene Datei wird nie
  umgeschrieben; ihre alten Abschnitte gelten dann im Speicher weiter.
- Jede Datei hat ein Feld `version`. Fehlt es, gilt die Datei als Version 0 und
  wird beim Laden schrittweise auf die aktuelle Version migriert. Die Datei
  selbst wird dabei nicht umgeschrieben, nur eine Warnung ins Log geschrieben.
- Fehlerfall: Ist die Datei kaputt, gelten die Standardwerte und es erscheint
  eine Warnung im Log. Jeder Abschnitt wird einzeln gelesen: Ein Fehler in
  `[input]` lässt `[keys]` unberührt. Ein schwarzer Bildschirm wegen einer
  Config ist ausgeschlossen.
- Änderungen werden live übernommen (inotify auf das Config-Verzeichnis).
  Für die gemeinsamen Dateien nutzt der Compositor einen einzigen `Watcher`
  der Bibliothek: Eine neue Belegung setzt sofort die XKB-Keymap neu (alle
  Clients bekommen sie), Wiederholrate und Zeigeroptionen gelten sofort für
  alle libinput-Geräte. Natürliches Scrollen ist eine libinput-Option des
  Geräts; der Compositor dreht die Werte nicht zusätzlich um.

### Gemeinsame Einstellungen (`orbit-settings`)

Alle Teile des Desktops lesen ihre Benutzer-Einstellungen über das Crate
`orbit-settings`, im selben Ordner wie `compositor.toml`:

| Datei | Abschnitte |
|---|---|
| `desktop.toml` | `[appearance]` (Akzentfarbe, Animationen, Schriftskalierung), `[locale]` (Sprache der eigenen Programme: system, de, en; siehe docs/I18N.md), `[panel]` (Position, Höhe, Uhr 24 h, Sekunden, Datum), `[notifications]` (Nicht stören, Dauer), `[idle]` (Sperren und Bildschirm aus nach N Minuten), `[default-apps]` (Terminal, Dateimanager, Editor als Desktop-Datei-ID) |
| `input.toml` | `[keyboard]` (Belegungen, Varianten, Optionen, Wiederholung), `[pointer]` (Geschwindigkeit, natürliches Scrollen, Tippen zum Klicken) |
| `background.toml` | `[background]` (siehe Hintergrund) |

- Jede Datei hat `version`; ältere Fassungen hebt eine Kette von
  Migrationsfunktionen Schritt für Schritt an (`migrations[n]` hebt Version n
  auf n+1).
- Kaputte Datei: Standardwerte, eine Warnung mit Art `Broken` (für einen
  Hinweis in der Shell) und eine Kopie `<datei>.broken`, damit späteres
  Speichern den Text des Nutzers nicht vernichtet. Ungültige Abschnitte und
  Werte fallen einzeln auf ihre Standardwerte zurück.
- Schreiben ist atomar (temporäre Datei, fsync, rename, fsync des Ordners).
  Gespeichert wird die ganze Datei mit erklärenden Kommentaren; eigene
  Kommentare des Nutzers gehen dabei verloren (die Shell speichert nur bei
  Änderungen über ihre Oberfläche).
- Live-Reload: `Watcher` bündelt inotify auf den Ordner und einen
  Entprell-Timer (120 ms) hinter einer epoll-FD, die sich als calloop-`Generic`
  einhängen lässt. Gemeldet wird pro Datei, welche Abschnitte sich inhaltlich
  geändert haben; Speichern ohne Änderung bleibt still.

## Compositor-Aufbau

| Modul | Aufgabe |
|---|---|
| `layout` | Fenster-Logik ohne Abhängigkeit zu Smithay: freie Anordnung (Standard) und Kacheln pro Desktop mit exaktem Sichern und Wiederherstellen, Binärbaum pro Desktop und Ausgabe, schwebende Ebene, immer vorn, Vollbild, Maximieren, Minimieren, Kaskadieren, Fokus und Verschieben in vier Richtungen, Trennlinien, Ablegen neben einer Kachel. Mit Unit-Tests abgedeckt |
| `drag` | Maus: Fenster ziehen, Größe an Kanten und Ecken ändern, Kacheln umsortieren mit Vorschau |
| `anim` | Animationen (Öffnen, Schließen, Umsortieren, Desktop-Wechsel), 120 bis 200 ms ease-out, abschaltbar |
| `window`, `xwayland` | Gemeinsame Schnittstelle für Wayland- und X11-Fenster, XWayland-Fensterverwaltung. Zwischenablage (CLIPBOARD und PRIMARY, Text und Bilder) in beide Richtungen über Smithays XWM-Selektionen; X11-Programme dürfen nur lesen, solange eines von ihnen die Tastatur hat. Unverwaltete X11-Fenster (Menüs, Tooltips) liegen an ihrer X-Position: X-Wurzelkoordinaten sind die globalen logischen Koordinaten |
| `lock` | ext-session-lock-v1: gesperrt zeigt jede Ausgabe nur die Sperrfläche ihres Clients auf Schwarz, Tasten gehen nur dorthin, Kürzel außer VT-Wechsel und IPC-Aktionen außer `vt`, `lock`, `screen-off`, `emit`, `reload-config`, `quit` sind aus. Bestätigt wird erst, wenn jede Ausgabe ein Bild ohne Desktop gezeigt hat. Ein abgestürzter Sperr-Client (bemerkt über das Trennen seiner Verbindung) lässt die Sitzung gesperrt und schwarz; ein neuer Sperr-Client darf übernehmen |
| `idle` | ext-idle-notify-v1, idle-inhibit (nur sichtbare Flächen zählen), Sperren und Bildschirm aus nach `[idle]` aus `desktop.toml`. Ein einziger Timer auf die nächste Frist, kein periodischer Takt; nach der letzten Frist ist kein Timer mehr aktiv. DPMS über das Leeren der CRTC (`DrmCompositor::clear`), das erste Bild nach einer Eingabe schaltet sie wieder ein. Startet das Sperrprogramm aus `[lock] command`; fehlt es, gibt es eine Warnung und das IPC-Ereignis `lock-failed`, aber nie einen vorgetäuschten Sperrzustand |
| `logind` | Über `orbit-system` (nur Power-Modul, Systembus): `Lock`-Signal der Sitzung startet das Sperrprogramm; eine `sleep`-Sperre im Modus `delay` wird bei `PrepareForSleep(true)` erst freigegeben, wenn gesperrt ist (fehlt das Sperrprogramm, sofort), und nach dem Aufwachen neu genommen |
| `screenshot` | Bildschirmfotos (Bildschirm, Fenster, Bereichsauswahl als Modus des Compositors). Auslesen auf dem Compositor-Thread, PNG-Kodieren und Schreiben im Worker-Thread, dann `image/png` als Datenquelle des Compositors in der Zwischenablage und IPC-Ereignis `screenshot-saved` mit Pfad |
| `capture` | ext-image-copy-capture-v1 mit Ausgaben und Fenstern als Quelle: GPU-Puffer oder shm, das erste Bild sofort, weitere erst nach einer Änderung. Programme aus einer Sandbox (Security-Context) sehen weder diese Protokolle noch die Zwischenablage-Verwaltung |
| `activation` | xdg-activation: den Fokus bekommt ein Fenster nur mit einem frischen Token (unter 10 s) des Clients, der gerade die Tastatur hat; sonst wird es „dringend“ (IPC `urgent`), bis es den Fokus bekommt |
| `ime` | Grundlage für Eingabemethoden: text-input-v3 und input-method-v2, Kandidaten-Popup neben dem Fenster |
| Zeiger (in `input`) | pointer-constraints (Sperren und Einschließen, aktiv sobald der Zeiger über der Fläche ist) und relative-pointer (Rohbewegung für Spiele) |
| `xsettings` | XSETTINGS-Dienst für X11-Programme (Theme, Symbole, Zeiger, Schrift, DPI 96, Animationen; Werte nach [THEMES.md](THEMES.md)); eigene X-Verbindung als FD in der Ereignisschleife, Änderungen von Zeiger-Thema und Animationen werden sofort veröffentlicht |
| `icons` | App-Symbole aus dem Icon-Thema für die Titelleiste |
| `config` | Laden, Migration, Standardwerte, Tastenbelegung |
| `migrate` | Umzug alter Abschnitte aus `compositor.toml` in die gemeinsamen Dateien |
| `settings` | `input.toml`, `desktop.toml`, `background.toml` lesen, beobachten und sofort anwenden |
| `state` | Zentraler Zustand und die Smithay-Handler aller Protokolle |
| `input` | Tastatur, Maus, Touchpad, Tastenkürzel, VT-Wechsel |
| `render` | Zusammenstellen der Render-Elemente pro Ausgabe |
| `deco` | Zeichnen der Fensterrahmen (Farben, Maße, Verläufe, Titelzeile) direkt auf tiny-skia und cosmic-text; Farben und Maße nur in `deco::theme` |
| `decoration` | Server-Dekoration: gecachte Titelleisten und Rahmen, Trefferprüfung der Knöpfe |
| `background` | Hintergrundbild oder Verlauf, einmal pro Ausgabegröße skaliert |
| `cursor` | Xcursor-Themen und eingebauter Pfeil |
| `ipc` | Socket-Server |
| `backend::udev` | DRM/KMS mit GBM, GLES oder Pixman als Ersatz, libseat, libinput, Hotplug. Es rechnet eine Grafikkarte, die, mit der die Firmware gestartet hat. Bildschirme an weiteren Karten (zweite Karte im Laptop hinter der HDMI-Buchse, Dock) zeigen, was die erste gerechnet hat: Kann die erste in die Puffer der weiteren malen (Probe beim Öffnen), geschieht das direkt; sonst, und nach drei misslungenen Bildern, geht das Bild über den Arbeitsspeicher in einfache KMS-Puffer, die jede Karte hat (`Screens::Copied`, ein eigener Pixman-Renderer kopiert). Programme rendern immer auf der ersten Karte; HDR und das direkte Anzeigen von Vollbildfenstern gibt es nur dort |
| Mehrere Ausgaben (in `wm`) | Wird ein Bildschirm abgezogen, ziehen seine Fenster auf denselben Desktop des ersten verbleibenden; jedes merkt sich Ausgabe, Desktop und schwebende Lage. Kommt der Bildschirm zurück, kehren sie dorthin zurück, außer der Nutzer hat ein Fenster inzwischen selbst auf eine andere Ausgabe gelegt. Desktops (auch Kachelmodus) einer abgezogenen Ausgabe bleiben erhalten |
| `backend::headless` | Offscreen-Ausgabe für Tests und Screenshots ohne Bildschirm |

Die Rahmen sind Nine-Patch-Teile: Seiten und unterer Rand werden je
Aussehen einmal gezeichnet und gestreckt, die Titelleiste besteht aus einem
breiten linken Teil (Symbol und Titel, zugeschnitten) und dem festen
Knopfteil. Eine Größenänderung zeichnet und lädt nichts neu, solange der
Titel nicht gekürzt werden muss.

Die Schließen-Animation hält mit GLES und Pixman ein Bild des Fensters
fest. Ein Vollbildfenster darf direkt auf die primäre Ebene (Scanout ohne
Kopie), wenn sein Puffer passt; ein Wechsel steht im Log
(`primary plane scanout`).

### Grafikpuffer der Clients (`dmabuf`)

Das Global `zwp_linux_dmabuf_v1` ist in `dmabuf.rs` selbst umgesetzt, in
Version 5 mit Feedback: Hauptgerät ist der Render-Node der GPU, die Tranche
nennt alle Formate und Modifier, die der Renderer importiert. Erst damit
findet Mesa in den Clients die GPU; Chrome, Firefox, GTK 4, Qt Quick und
XWayland (Glamor, DRI3) rendern in Hardware. Smithays eigenes Global wird
nicht benutzt, weil es mit Feedback fest Version 6 ankündigt und dort
`main_device` weglässt: GTK bis mindestens 4.18 bindet jede angekündigte
Version und stürzt ohne `main_device` ab. Die Puffer selbst sind Smithays
`Dmabuf`-Objekte. Ein Vollbildfenster bekommt über das Oberflächen-Feedback
zusätzlich eine Scanout-Tranche mit den Formaten der primären Ebene, damit
sein Puffer ohne Compositing auf den Bildschirm kann. Ein `wl_drm`-Global
gibt es nicht (im gepinnten Smithay nicht vorhanden, mit Feedback unnötig).

Puffer werden beim Commit importiert, nicht erst im Renderdurchlauf:
shm-Inhalt wird genau einmal und nur im beschädigten Bereich in die Textur
kopiert.

Gezeichnet wird nur, wenn sich etwas geändert hat: Jede Ausgabe hat einen
Zustand (ruhend, angefordert, wartet auf VBlank). Im Stillstand gibt es weder
Renderdurchläufe noch Timer. Die Schadensberechnung übernimmt Smithays
`OutputDamageTracker` bzw. `DrmCompositor`.

Ein fremder Client darf den Compositor nie zum Absturz bringen: Laufzeitpfade
enthalten kein `unwrap`/`expect`, Protokollfehler beenden den Client, nicht den
Compositor.

## Fensterverwaltung

- Jeder Desktop ist zunächst frei: Fenster schweben, überlappen und behalten
  Position und Größe. Neue Fenster öffnen in ihrer Wunschgröße, das erste
  zentriert, weitere um 32 px versetzt, immer innerhalb der Arbeitsfläche
  (ohne Bereiche, die Leisten über layer-shell reservieren).
- Super+T (Aktion `toggle-tiling`) kachelt alle Fenster des Desktops,
  einschließlich minimierter. Derselbe Kurzbefehl stellt den freien Zustand
  exakt wieder her: Positionen, Größen, Stapelreihenfolge, Minimiert-Status.
  Während des Kachelns geöffnete Fenster werden einsortiert und beim
  Zurückschalten kaskadiert. Der Wechsel ist animiert (160 ms).
- Maus: Titelleiste ziehen verschiebt. Gekachelte Fenster bleiben dabei
  stehen, eine pinke Fläche zeigt, wo sie landen: in der Mitte einer Kachel
  tauschen, am Rand daneben einsortieren, außerhalb der Kacheln schwebend
  ablegen. Schwebende Fenster lassen sich so auch einkacheln. Größe ändern an
  allen Kanten und Ecken (mit passendem Zeiger); bei Kacheln wandert die
  Trennlinie live mit. Super+linke Taste verschiebt, Super+rechte Taste ändert
  die Größe von der nächsten Ecke aus. Doppelklick auf die Titelleiste
  maximiert und stellt wieder her.
- Größe ändern: Rahmen und Inhalt passen in jedem Frame zusammen. Der Rahmen
  wird um die Größe gezeichnet, die der Client zuletzt eingereicht hat, an
  der Kante verankert, die sich nicht bewegt. Neue Größen gehen erst an den
  Client, wenn er die vorige gezeichnet hat (höchstens 150 ms Wartezeit, damit
  ein hängender Client nichts blockiert). Die Titelleiste besteht aus einem
  breiten linken Teil (Symbol, Titel), der beim Resize nur zugeschnitten
  wird, und einem festen rechten Teil mit den Knöpfen.
- Terminals (App-IDs aus `[terminal] app_ids`, Standard komet, foot,
  footclient, orbit-terminal) zeigen ihren Inhalt leicht durchsichtig,
  Standard 90 %. Ist das Programm aus `[terminal] command` (Standard komet)
  nicht installiert, startet foot. Super+Bild auf/ab (Aktion `opacity up|down`) ändern das fokussierte
  Terminal; der Wert gilt pro Fenster und wird als Standard für neue
  Terminals in `compositor.toml` gespeichert. Titelleiste und Rahmen bleiben
  deckend.
- Neue Standard-Kürzel gelten auch bei einer bestehenden `compositor.toml`:
  die eingebauten Belegungen werden immer geladen, die Datei überschreibt sie
  nur.
- XWayland startet direkt nach dem ersten Frame.
- X11-Programme laufen über XWayland und werden wie Wayland-Fenster
  verwaltet; Menüs und Tooltips (override-redirect) liegen obenauf.

### Tastenkürzel (Standard, Super = Windows-Taste)

| Kürzel | Aktion |
|---|---|
| Super allein | Startmenü (Ereignis `start-menu-toggle` für die Shell) |
| Super+Enter | Terminal |
| Super+Q, Super+Shift+Q, Alt+F4 | Fenster schließen |
| Alt+Tab, Alt+Umschalt+Tab | Fensterwechsler: durch die Fenster in der Reihenfolge der letzten Benutzung, vorwärts und zurück; Alt loslassen zeigt das gewählte, Esc bricht ab, die Pfeiltasten gehen auch |
| Super+F | Vollbild |
| Super+M | Maximieren / wiederherstellen |
| Super+N | Minimieren |
| Super+Shift+M | Zuletzt minimiertes Fenster wiederherstellen |
| Super+T | Kacheln an/aus (Desktop) |
| Super+Shift+Leertaste | Fenster schwebend an/aus (Kachelmodus) |
| Super+Pfeile | Fokus |
| Super+Shift+Pfeile | Verschieben |
| Super+Strg+Pfeile | Kachelmodus: Trennlinie verschieben; frei: Größe in 5-%-Schritten |
| Super+1 bis 9 | Desktop wechseln |
| Super+Shift+1 bis 9 | Fenster auf Desktop schicken |
| Super+Bild auf / Super+Bild ab | Terminal-Fenster deckender / durchsichtiger (5-%-Schritte, 40 bis 100 %, auch Ziffernblock) |
| Druck | Bildschirmfoto nach `~/Pictures/Screenshots` |
| Super+V | Verlauf der Zwischenablage (`orbit-clipboard`) |
| Super+Punkt | Emoji und Sonderzeichen suchen und eintippen (`orbit-emoji`) |
| Super+Umschalt+R | Bildschirm als Video aufnehmen; noch einmal beendet die Aufnahme (`orbit-record --toggle`) |
| Strg+Alt+F1 bis F12 | Konsole wechseln (fest, nicht belegbar) |

Alle Belegungen stehen in `compositor.toml` und lassen sich dort ändern.

## Systemdienste

`orbit-system` läuft in den Shell-Prozessen als Bibliothek: ein
Hintergrund-Thread mit der Laufzeit von zbus, Ereignisse über eine
Warteschlange mit eventfd für calloop, Snapshots je Modul, Aktionen ohne
Blockieren. Einzelheiten in [SYSTEM.md](SYSTEM.md).

Audio: Für Lautstärke und Geräte gibt es keine D-Bus-API. Gewählt ist das
PulseAudio-Protokoll mit dem reinen Rust-Crate `pulseaudio` (MIT), nicht das
Crate `pipewire`:

- PipeWire bedient das Protokoll über pipewire-pulse (Debian-13-Standard),
  PulseAudio nativ. Eine Implementierung deckt beide Server ab.
- Keine Systembibliothek: `pipewire` braucht libpipewire samt Headern und
  bindgen/clang zum Bauen sowie einen eigenen PipeWire-Loop-Thread;
  `libpulse-binding` bindet an die LGPL-libpulse und entfällt.
- Das Crate liefert nur das Wire-Format. Die Verbindung läuft auf der
  vorhandenen zruntime im selben Thread wie zbus; die mitgelieferte
  Client-Schicht des Crates (eigener mio-Thread, ohne Abo und ohne
  Lautstärke-Befehle) wird nicht benutzt.
- Grenzen: Feinheiten nur von PipeWire (Knoten-Graph, Filter) sind so nicht
  erreichbar; für Lautstärke, Stumm, Ports, Standardgerät und Programmströme
  reicht das Protokoll vollständig.

## GTK- und Qt-Theme

Fremde Programme bekommen das Theme `PinkStarOS` (GTK 3, GTK 4, libadwaita
über die Benutzer-CSS, Qt 5 und 6 über Kvantum). `xtask-assets themes`
erzeugt es aus `orbit_kit::theme` und `assets/themes/`; Einstellungen
für die Sitzung liegen in `packaging/themes/`. Einzelheiten in
[THEMES.md](THEMES.md).

## Programm-Kerne

Systemmonitor, Rechner, Bildbetrachter, Portal-Backend und polkit-Agent
haben je einen UI-unabhängigen Kern; die Oberflächen kommen später über
das Widget-Kit. Einzelheiten, Schnittstellen und Messwerte in
[APPS.md](APPS.md).

| Crate | Inhalt |
|---|---|
| `crates/orbit-sysmon` | Taskmanager: Prozesse, CPU, Speicher, Datenträger, Netz, Sensoren aus `/proc` und `/sys`, Abtastung auf Abruf; Dienste über systemd |
| `crates/orbit-calc` | Rechner: exakte Brüche, wissenschaftliche Funktionen, Programmierer-Modus, Tastenautomat |
| `crates/starsnip` | Starsnip, das Bildschirmfoto-Programm: Bereich, Fenster oder Bildschirm mit Verzögerung, danach Ansicht des Ergebnisses |
| `crates/orbit-imageview` | Bildbetrachter: Dekodieren mit Speichergrenze, EXIF, verlustfreies Drehen, Ordner, Vorausladen, Zoom-Mathematik |
| `crates/orbit-portal` | xdg-desktop-portal-Backend (`orbit-portal`), Dialoge über das Trait `DialogFrontend` |
| `crates/orbit-screencast` | Bildschirme und Fenster als PipeWire-Strom |
| `crates/orbit-dialogs` | Programm `orbit-portal` mit den Dateidialogen |
| `crates/orbit-polkit` | polkit-Agent über `polkit-agent-helper-1`, Dialog über das Trait `AuthFrontend` |

## Offene Punkte

- tablet-v2 (Grafiktabletts) und gamma-control fehlen: Smithays
  Tablet-Seat bräuchte eine eigene Zuordnung der libinput-Ereignisse,
  gamma-control gibt es im gepinnten Stand nicht.
- wlr-output-power-management gibt es im gepinnten Smithay nicht; der
  Bildschirm geht über `[idle]` und die IPC-Aktion `screen-off` aus.
- shm-Puffer werden nicht sofort nach dem Hochladen freigegeben: Smithay
  hält den Puffer einer Oberfläche bis zum nächsten (`RendererSurfaceState`
  hat dafür keine Schnittstelle, auch nicht im aktuellen Stand). foot meldet
  deshalb „not releasing buffers immediately“ und kopiert je Bild den
  Schaden des vorigen nach; Kit-Programme tun das ohnehin.
- Zusammenführung mit `orbit-kit`: Der Compositor zeichnet seine Rahmen
  vorerst mit dem eigenen Modul `deco`, damit sein Build nicht vom
  Zwischenstand des Widget-Kits abhängt. In einem eigenen späteren Schritt
  wird `deco::theme` auf die Theme-Quelle des Kits umgestellt und die
  doppelten Zeichenhilfen entfallen.

- `compositor.toml` lädt und beobachtet der Compositor weiter selbst
  (`config`, `watch`), weil ihr Text beim Ändern der Terminal-Deckkraft
  zeilengenau mit allen Kommentaren erhalten bleiben muss.

## Terminal

`orbit-term` enthält alles außer Fenster und Zeichnen. Den Escape-Parser
(DEC-Zustandsdiagramm) haben wir selbst geschrieben statt `vte` zu nehmen:
`vte` begrenzt OSC-Längen nur ohne `std`, und ein eigener Parser erlaubt die
schnellen Pfade für Text und CSI-Parameter. Fertige Emulatoren
(alacritty_terminal, vt100, wezterm-term) werden nicht verwendet. Einzelheiten
in [TERMINAL.md](TERMINAL.md).

## Crate-Wahl

Wenige, gut gepflegte Crates. Alle Versionen sind exakt gepinnt.

| Crate | Version | Lizenz | Wofür | Warum |
|---|---|---|---|---|
| smithay | git `66ded2f` (nach 0.7.0) | MIT | Compositor-Bausteine | Einzige ausgereifte Rust-Bibliothek für Wayland-Compositoren. Der Git-Stand enthält gegenüber 0.7.0 (Juni 2025) viele Korrekturen, unter anderem an wl_shm und DRM |
| calloop | 0.14 (über Smithay) | MIT | Ereignisschleife | Von Smithay vorgegeben |
| tiny-skia | 0.12.0 | BSD-3-Clause | 2D-Zeichnen (Dekorationen, Widgets) | Reines Rust, schnell, Antialiasing, Verläufe |
| cosmic-text | 0.19.0 | MIT OR Apache-2.0 | Textsatz und Rasterung | Shaping, Bidi, Zeilenumbruch, reines Rust |
| resvg / usvg | 0.51.0 | Apache-2.0 OR MIT | SVG-Symbole | Ab dieser Version nicht mehr MPL; kommt mit der Shell (Meilenstein 3) |
| smithay-client-toolkit | 0.21.1 | MIT | Wayland-Backend des Kits (`orbit_kit::wayland`) | Nimmt Registry, Seats, shm-Pools, xdg-Shell, Layer-Shell, Session-Lock und Datenaustausch ab und bringt die calloop-Anbindung mit; abschaltbar über das Feature `wayland` |
| zbus | 6.6.0 | MIT | D-Bus | Anmeldung (AccountsService, logind, systemd) und Systemdienste in `orbit-system`. Ohne eigene Async-Laufzeit über `zbus::block_on` bzw. die mitgebrachte zruntime |
| zeroize | 1.9.2 | Apache-2.0 OR MIT | Passwörter im Speicher überschreiben | Flüchtige Schreibzugriffe, die der Compiler nicht wegoptimiert; Standard dafür |
| libc | 0.2.191 | MIT OR Apache-2.0 | PAM-Speicher, `getpwent`, `initgroups`, `setuid`, VT-ioctl, `SO_PEERCRED` | Ohnehin im Baum; rustix deckt prozessweites `setuid`, NSS und PAM nicht ab |
| zruntime | 0.2.5 | MIT | Laufzeit von zbus | Direkt genutzt für Timer, AsyncIo (inotify, uevent, Soundserver-Socket) und Kanäle; dieselbe Instanz wie in zbus, kein zweiter Executor |
| pulseaudio | 0.3.2 | MIT | PulseAudio-Protokoll | Reines Rust, nur das Wire-Format; siehe Systemdienste |
| futures-util | 0.3.34 | MIT OR Apache-2.0 | `select`, `StreamExt`, `AsyncRead`-Hilfen | Ohnehin über zbus und pulseaudio im Baum |
| serde, serde_json | 1.0.230, 1.0.157 | MIT OR Apache-2.0 | IPC und Config | Standard |
| toml | 1.2.3 | MIT OR Apache-2.0 | Config | Standard |
| tracing, tracing-subscriber, tracing-journald | 0.1.45, 0.3.24, 0.3.2 | MIT | Logs | Journal unter systemd, sonst stderr |
| image | 0.25.10 | MIT OR Apache-2.0 | Hintergrundbilder (JPEG, PNG) | Nur Decoder, keine weiteren Formate |
| png | 0.18.1 | MIT OR Apache-2.0 | Screenshots | Klein, reines Rust |
| xcursor | 0.3.12 | MIT | Cursor-Themen | Liest Xcursor-Dateien, reines Rust |
| rustix | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | inotify, Prozesse | Ohnehin über Smithay im Baum |
| zbus (Features `default-rt`, `proxy`) | 6.6.0 | MIT | UDisks2 in `orbit-files` | Blockierend über `zbus::block_on` im Worker-Thread des Aufrufers, ohne Tokio und ohne Server-Teil |
| libc | 0.2.191 | MIT OR Apache-2.0 | Benutzer- und Gruppennamen über NSS, Ortszeit für `.trashinfo` | Ohnehin im Baum; nur `getpwuid_r`, `getgrgid_r`, `localtime_r`, `mktime`, für die es keine sichere Alternative gibt |
| image (zusätzlich `gif`, `webp`, `bmp`) | 0.25.10 | MIT OR Apache-2.0 | Vorschaubilder im Dateimanager | Nur die Decoder der gängigen Rasterformate; SVG über das vorhandene resvg |
| aes | 0.9.4 | MIT OR Apache-2.0 | Transport des Secret Service in `kryorbit` (AES-128-CBC) | Vom Protokoll vorgegeben; ohnehin im Baum. Tresor und Schlüsselkästen nutzen libsodium |
| num-bigint, num-integer, num-traits | 0.5.1, 0.1.47, 0.2.19 | MIT OR Apache-2.0 | Exakte Brüche in `orbit-calc`, Schlüsselaustausch des Secret Service in `kryorbit` | Große Ganzzahlen sind die Grundlage, damit `0.1 + 0.2` genau `0.3` ergibt; der Bruchtyp darüber ist eigener Code, weil `num-rational` noch an num-bigint 0.4 hängt. Kleine, verbreitete Crates ohne weitere Abhängigkeiten |
| unicode-width | 0.2.3 | MIT OR Apache-2.0 | Zeichenbreiten im Terminal | East Asian Width nach UAX #11, kleine Tabellen, ohne Abhängigkeiten |
| unicode-segmentation | 1.14.0 | MIT OR Apache-2.0 | Graphem-Cluster im Terminal | Ohnehin im Baum; die Grenzregeln (Emoji, ZWJ, Hangul, Indisch) selbst nachzubauen wäre fehleranfällig |
| jpeg-decoder | 0.3.2 | MIT OR Apache-2.0 | Verkleinertes Dekodieren großer JPEGs in `orbit-imageview` | Skaliert schon beim Dekodieren per DCT auf 1/4 oder 1/8 (Vorschau eines 24-MP-Fotos mit einem Sechzehntel des Speichers); zune-jpeg im Crate `image` kann das nicht. Ohne rayon |
| image (zusätzlich `ico`, `tiff`) | 0.25.10 | MIT OR Apache-2.0 | Bildbetrachter | ICO und TIFF; `tiff` hinter dem Feature `tiff` von `orbit-imageview` (Standard an) |
| x11rb | 0.14.0 | MIT OR Apache-2.0 | XSETTINGS-Dienst des Compositors auf XWayland, Tests mit X11-Clients | Ohnehin über Smithays XWayland-Teil im Baum; reines Rust (`RustConnection`), ohne Standard-Features |
| tempfile (nur Tests) | 3.27.0 | MIT OR Apache-2.0 | Test-Verzeichnisse | Ohnehin im Baum |

Erlaubt sind nur MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0 und Unicode-Lizenzen.
`cargo deny check` prüft das in der CI. Die Liste aller Lizenzen erzeugt
`cargo about generate about.hbs > THIRD-PARTY-LICENSES`.

## Designsprache

Frühe 2000er, plastisch: Verläufe, Glanzlinien, abgesetzte Kanten. Die
Oberfläche ist überwiegend schwarz-weiß und dunkel, Pink ist nur Akzent
(Fokuslinie, Schließen-Knopf unter dem Zeiger, Stern im Logo). Alles liegt auf
einem Raster von 4 px. Im Compositor stehen die Werte als Konstanten in
`deco::theme` (siehe Offene Punkte).

### Farben

Markenfarben aus `branding/logos/10-brand/farben.css` von PinkStarOS und die
daraus abgeleiteten Grautöne:

| Name | Wert | Einsatz |
|---|---|---|
| Pink | `#FF3D81` | Akzent: 2 px Fokuslinie unter der aktiven Titelleiste, Schließen-Knopf bei Hover |
| Pink hell | `#FFC4D3` | Glanz pinker Flächen, für Shell-Akzente reserviert |
| Pink dunkel | `#C13A5C` | Schattenseite des pinken Schließen-Knopfs |
| Wein | `#7A1535` | Kontur des pinken Schließen-Knopfs |
| Nacht | `#3A0818` | dunkler Markenton, für Shell-Akzente reserviert |
| Tinte | `#0B0B0F` | Ende des Titelleisten-Verlaufs, Konturen, Symbole auf Glas |
| Graphit hell | `#4A4A56` | Lichtkante im aktiven Rahmen |
| Graphit | `#3A3A44` | Anfang des Titelleisten-Verlaufs, Ende des Hintergrund-Verlaufs |
| Graphit dunkel | `#1C1C22` | Mitte des Titelleisten-Verlaufs |
| Grau | `#6E6E7E` | sekundärer Text |
| Hellgrau | `#C4C4D2` | Titeltext und Symbole inaktiver Fenster |
| Weiß | `#FFFFFF` | Titeltext aktiv, Glanz |

### Maße

| Element | Maß |
|---|---|
| Raster | 4 px |
| Titelleiste | 28 px hoch, davon 2 px pinke Akzentlinie unten (aktiv) |
| Fensterrahmen | 4 px (links, rechts, unten) |
| Ecken | oben 6 px gerundet, unten eckig |
| Knöpfe in der Titelleiste | 20 × 20 px, Abstand 4 px, rechter Rand 4 px |
| Leiste unten (Shell) | 36 px |
| Lücken zwischen Kacheln | 8 px, ebenso zum Bildschirmrand; darunter liegt eine dunkle Fläche (Tinte, 90 %), damit die Fugen ruhig und gleichmäßig wirken |
| App-Symbol in der Titelleiste | 16 px, 8 px vom linken Rand, 6 px Abstand zum Titel |
| Animationen | 120 bis 200 ms, ease-out (Fenster öffnen/schließen 140 ms, Umsortieren und Desktop-Wechsel 160 ms), in der Config abschaltbar |

### Titelleiste

- Aktiv: dunkler Graphit-Verlauf `#3A3A44` → `#1C1C22` (50 %) → `#0B0B0F`,
  obere Hälfte mit leichtem weißem Schimmer, oben 1 px Glanzlinie (Weiß, 43 %
  Deckkraft), Kontur 1 px Tinte, unten 2 px pinke Akzentlinie `#FF3D81`.
- Inaktiv: dieselbe schwarze Titelleiste ohne pinke Linie (unten 1 px
  Tinte), Glanz etwas schwächer, Titeltext in Hellgrau statt Weiß.
- Titel: Moritz Beat SemiBold, 10,5 pt (14 px bei Scale 1), aktiv Weiß mit 1 px
  Schatten in Tinte, inaktiv Hellgrau. Links ausgerichtet mit 8 px Einzug, bei
  Platzmangel mit „…“ gekürzt. Links davor das App-Symbol aus dem Icon-Thema
  PinkStarOS (Name aus der Desktop-Datei der App, sonst eine passende
  Kategorie wie `utilities-terminal`, sonst `applications-other`).

### Rahmen

4 px Bevel, dunkel, für aktive und inaktive Fenster gleich: außen 1 px
Tinte, dann 1 px Lichtkante `#4A4A56`, 1 px Fläche `#2A2A32`, innen 1 px
Tinte; rechts und unten gespiegelt, damit der Inhalt eingelassen wirkt.

### Knöpfe

20 × 20 px, 4 px gerundet, dunkles Plastik im Schwarz der Leiste: Kontur
Tinte, Verlauf `#5A5A68` → `#2A2A32` → `#14141A`, obere Hälfte mit
schwacher Glanzkante, Symbole hell (aktiv Weiß, inaktiv Hellgrau) mit
dunklem Schatten. Unter dem Zeiger hellt der Knopf auf; der Schließen-Knopf
wird bei Hover und Druck pink (`#FF8FB3` → `#FF3D81` → `#C13A5C`, Kontur Wein,
Symbol Weiß). Gedrückt kehrt sich der Verlauf um.

### Zeiger

Standard ist das Xcursor-Thema PinkStarOS (überschreibbar mit `XCURSOR_THEME`
oder in der Config). Fehlt es, zeichnet der Compositor einen eingebauten
Pfeil: weißes Glas (Weiß → Hellgrau) mit Kontur in Tinte.

### Schrift

| Zweck | Schrift |
|---|---|
| Oberfläche | Moritz Beat Medium, 10,5 pt |
| Fenstertitel | Moritz Beat SemiBold, 10,5 pt |
| Überschriften | Moritz Pulse |
| Terminal, Code | Moritz Code |
| Fremde Schriften, Mathematik, Symbole | Moritz Groove (Ausweichschrift) |

Die Oberfläche nutzt ausschließlich diese Schriften. Sie stehen unter der
MOL 1.0 und liegen mit der fontconfig-Datei `60-moritz-fonts.conf` in
`assets/fonts/`. Moritz Groove ist nicht eingebettet: Orbit Kit, Komet und der
Compositor holen es aus den installierten Schriften, sobald ein Zeichen fehlt,
und fragen es vor jeder anderen Schrift des Systems. Der Compositor bettet Moritz Beat für die Fenstertitel ein;
Clients finden die Schriften über fontconfig (in der Entwicklung installieren
`dev/show.sh` und `dev/shot.sh` sie nach `~/.local/share/fonts/pinkstaros`).

### Widget-Kit

Alle Programme nutzen `orbit-kit`; Anleitung und Widget-Liste in
[KIT.md](KIT.md). Regeln, die über Farben und Maße hinausgehen:

- Pink ist Akzent. Auswahl in Listen, Bäumen und Symbolrastern ist dunkles
  Glas mit 25 % Pink, 1 px Rand in Pink 60 % und feiner Glanzlinie; im
  inaktiven Fenster graphit. Nachbarzeilen verschmelzen zu einer Fläche.
- Der gewählte Tab trägt unten eine 2 px pinke Linie mit einem Glimmen,
  das bis zur halben Texthöhe ausläuft; Tastaturfokus hellt Text und Linie
  nur auf, ohne Rahmen.
- Überschriften in Moritz Pulse, Zahlen und Code in Moritz Code.
- Fertige Bausteine statt eigener Lösungen: `MessageDialog`, `AboutDialog`,
  `Shortcuts`, `SpinBox`, `ColorField`, `Calendar`, `Chart`, `ImageCanvas`.

### Hintergrund

Die fünfzehn Retro-Hintergründe von PinkStarOS liegen in
`assets/backgrounds/` (installiert `/usr/share/backgrounds/pinkstaros`, eigene
Bilder in `~/.local/share/pinkstaros/backgrounds`), jedes Motiv in 16:9, 16:10
und 4:3. Einstellung in `background.toml`:

- `mode = "rotate"` (Standard): Jeder Start des Compositors ist eine Anmeldung
  und wählt zufällig ein Motiv, nie dasselbe wie beim letzten Mal
  (`$XDG_STATE_HOME/pinkstaros/background-state.toml`). Jede Ausgabe zeigt
  die Variante mit dem nächstliegenden Seitenverhältnis. Headless-Läufe
  (Tests, Screenshots) zählen nicht als Anmeldung.
- `mode = "image"`: ein festes Bild, bis die Rotation wieder eingeschaltet
  wird; `orbitctl action background-set <pfad>` setzt es,
  `background-next` schaltet zurück zur Rotation und wählt das nächste Motiv.
- `mode = "color"` oder `"gradient"`: einfarbig bzw. Verlauf `color` → `color2`.
- `fit`: `cover` (Standard, füllen und zentriert zuschneiden), `fit`,
  `stretch`, `center`, `tile`.

Ohne Bild oder bei einem unlesbaren Bild: vertikaler Verlauf Schwarz →
Graphit (`#0B0B0F` → `#3A3A44`). Die Auswahl sind reine Funktionen in
`orbit_settings::background`; Anmelde- und Sperrbildschirm holen dasselbe
Bild mit `current_background(seitenverhältnis)`. Der Compositor dekodiert und
skaliert in einem eigenen Thread und hält pro Ausgabe nur einen Puffer in
Ausgabegröße.

## Paketierung

Debian-13-Pakete (ein `.deb` pro Komponente plus Metapaket
`pinkstaros-desktop`) entstehen datengetrieben aus `packaging/deb/` mit
debhelper; Bau, Prüfungen und Installationstest laufen in incus-Containern
(`dev/deb/`). Einzelheiten in [PACKAGING.md](PACKAGING.md).
