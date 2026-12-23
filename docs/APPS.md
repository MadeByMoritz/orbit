# Programm-Kerne

Die kleinen Programme des Desktops (Systemmonitor, Rechner, Bildbetrachter)
und die Hintergrunddienste für Portale und polkit bestehen aus einem
UI-unabhängigen Kern in einer Bibliothek. Die Oberflächen kommen später über
das Widget-Kit und rufen nur die hier beschriebenen Schnittstellen auf.

## Systemmonitor (`orbit-sysmon`)

Zweck: Prozesse, CPU, Speicher, Datenträger, Netz und Sensoren aus den
stabilen Kernel-Schnittstellen `/proc` und `/sys`.

API:

- `Sampler::new()` bzw. `Sampler::with_roots(proc, sys)` für Fixture-Bäume.
  `sample()` oder `sample_sections(Sections)` liest einmal und liefert
  `&Snapshot`; Raten und Auslastung entstehen aus der Differenz zum vorigen
  Aufruf. Es gibt keinen Timer und zwischen zwei Aufrufen wird nichts
  gelesen. `Sections::PROCESSES` und `Sections::RESOURCES` decken die
  beiden üblichen Seiten ab; abgeschaltete Teile behalten ihren alten Wert.
- `Snapshot`: `cpu`, `cores`, `core_mhz`, `memory` (genutzt = gesamt minus
  `MemAvailable`), `load`, `uptime`, `processes` (nach PID sortiert),
  `disks` (statvfs über `/proc/self/mountinfo`, Pseudo-Dateisysteme,
  squashfs und Netzlaufwerke ausgefiltert, ein Eintrag pro Gerät),
  `disk_io` (ganze Geräte aus `/proc/diskstats`), `network`
  (`/proc/net/dev`), `sensors` (hwmon: Temperaturen mit Schwellen, Lüfter),
  `gpus` (nur `gpu_busy_percent` von amdgpu, die einzige stabile
  sysfs-Datei dafür; andere Treiber fehlen bewusst), `cost`.
- `Process`: PID, Eltern, Name, Kommandozeile, `program()`, Zustand, UID,
  Threads, nice, CPU-Anteil (100 = ein Kern), CPU-Zeit, RSS, I/O-Raten
  (`None` bei fremden Prozessen ohne Rechte), `group` aus der cgroup
  (`App { app_id }`, `Service`, `Session`, `Kernel`, `Other`).
- `view::sorted_indices`, `view::tree` (Baum in Anzeigereihenfolge, Treffer
  eines Filters samt Vorfahren), `view::groups` (Summen je App/Dienst),
  `view::Filter`, `view::SortSpec`.
- `AppResolver::new(&AppIndex)`: Prozess zu Name und Icon über die App-ID
  der systemd-Unit, sonst über `Exec`/`TryExec`, sonst über
  `StartupWMClass`.
- `control::send_signal(pid, Signal::{Terminate, Kill, Stop, Continue})`,
  `control::set_nice`, `control::nice`; Fehler `PermissionDenied`,
  `NoSuchProcess` mit verständlichem Text.
- `History<T>`: Ringpuffer fester Länge für Diagramme.
- `raise_fd_limit()`: hebt das weiche Limit offener Dateien an, damit alle
  Prozesse ihre Deskriptoren behalten können.

Effizienz: Die `stat`- und `io`-Dateien jedes Prozesses bleiben geöffnet und
werden pro Abtastung mit einem einzigen `pread` neu gelesen (der Kernel
erzeugt sie bei jedem Lesen ab Offset 0 neu). Der Deskriptor hängt am
Prozess, nicht an der PID; eine wiederverwendete PID wird über die
Startzeit erkannt. Wie viele Deskriptoren offen bleiben, richtet sich nach
dem weichen `RLIMIT_NOFILE`. `status`, `cmdline` und `cgroup` werden nur
bei neuen Prozessen oder nach `exec` (Namenswechsel) gelesen. Puffer,
Prozesseinträge und deren Zeichenketten werden wiederverwendet.

Das Fenster hat fünf Reiter: Prozesse, Leistung, Benutzer, Details und
Dienste. „Prozesse“ trennt Programme mit offenem Fenster (der Compositor nennt
deren PID) von dem, was ohne Fenster läuft; Helfer zählen zu dem Programm, aus
dem sie gestartet wurden. CPU-Anteile gelten für den ganzen Rechner, alle
zusammen ergeben 100 %. „Details“ zeigt jeden Prozess einzeln, auf Wunsch als
Baum (Menü „Ansicht“). „Dienste“ steuert systemd, das Kennwort fragt polkit ab.

Entf oder „Task beenden“ sendet SIGTERM und beendet nach 3 Sekunden hart, was
dann noch läuft. Für fremde Prozesse fragt pkexec nach dem Kennwort. Bei
Programmen, auf denen die Sitzung steht, kommt eine Rückfrage. PID und
Startzeit werden vor jeder Aktion erneut geprüft. Der Sampler läuft nur bei
sichtbarem Fenster, im Takt von 0,5, 1 oder 4 Sekunden. Strg+1 bis Strg+5
wechseln die Reiter, Strg+F sucht, Strg+Umschalt+Esc öffnet das Fenster.

Messwerte (Release, ThinkPad mit 8 Threads unter Last durch parallele
Builds, `cargo run --release -p orbit-sysmon --example sysmon-bench --
--spawn 260`): Prozessseite (CPU, Speicher, 515 Prozesse samt I/O) im
Median 3,3 ms Wand- und Thread-CPU-Zeit; CPU-Teil 0,2 ms, Speicher
0,04 ms, Datenträger 0,15 ms, Netz 0,08 ms. Sensoren: 17 Fühler 32 ms
Wandzeit bei 1,3 ms CPU-Zeit, die Wartezeit steckt in den Treibern
(Embedded Controller, ACPI); daher der Worker-Thread.

## Rechner (`orbit-calc`)

Zweck: Ausdrücke und Tastenfolgen auswerten, wissenschaftlich und im
Programmierer-Modus.

Zahlen: Grundrechenarten, ganzzahlige Potenzen, exakte Wurzeln und
Rundungen rechnen mit Brüchen aus großen Ganzzahlen (`num-bigint`; der
Bruchtyp ist eigener Code). Damit ist `0.1 + 0.2` genau `0.3` und
`1/3 · 3` genau `1`. Gleitkomma entsteht nur bei transzendenten Funktionen
und irrationalen Wurzeln; der Wert gilt danach als Näherung und wird auf
15 signifikante Stellen gerundet angezeigt. Bekannte Winkel sind exakt
(`sin 30° = 0,5`, `tan 45° = 1`, `asin 0,5 = 30°`), Rauschen unterhalb
der Genauigkeit des Arguments wird zu 0 (`sin π = 0`). Zähler und Nenner
sind auf 32 768 Bit begrenzt; darüber wird genähert oder „Ergebnis zu
groß“ gemeldet.

Syntax: `+ − × ÷ ^ mod`, Klammern (fehlende schließende am Ende werden
ergänzt), implizite Multiplikation (`2π`, `3(4+5)`), `!`, `²`, `³`, `√`,
`∛`, Konstanten `pi`/`π`, `e`, `ans`. Funktionen: `sqrt`, `cbrt`,
`root(x; n)`, `sin cos tan asin acos atan` (Grad, Bogenmaß, Gon),
`sinh cosh tanh`, `ln`, `log`/`lg`, `log(x; b)`, `log2`/`lb`, `exp`,
`abs`, `round(x[; n])`, `floor`, `ceil`, `trunc`, `frac`. Dezimalkomma und
Punkt werden beide akzeptiert, Argumente trennt deshalb `;`. Rangfolge:
`+ −` < `× ÷ mod` < Vorzeichen < `^` (rechtsassoziativ) < `! % ² ³`.

Prozent (Taschenrechner-Regel): `a + b%` = `a + a·b/100`, `a − b%`
entsprechend, `a × b%` = `a·b/100`, `a ÷ b%` = `a/(b/100)`, `b%` allein
= `b/100`.

Programmierer-Modus: Wortbreite 8, 16, 32, 64 Bit, mit oder ohne
Vorzeichen, Basis 2/8/10/16 (Präfixe `0x`, `0o`, `0b`, `0d`),
`+ − × ÷ %`/`mod`, `& | ^ ~`, `and or xor not nand nor`, `<< >>`,
`shl shr rol ror`. Überlauf läuft um wie in einem Register.

API:

- `Calculator`: `evaluate(text)`, `preview(text)`, `format(&Value)`,
  `set_mode(Mode::Scientific | Mode::Programmer(IntMode))`, `ans()`,
  `memory_add/subtract/store/recall/clear`, `history()`, `settings`
  (`AngleUnit`, `FormatOptions` mit Dezimaltrenner, Tausendertrennung,
  Stellenzahl, Grenzen der wissenschaftlichen Schreibweise).
- `Keypad`: `press(&mut Calculator, Key)`, `display()`, `formula()`,
  `preview()`, `error()`. Tasten erzeugen dieselben Tokens wie Text,
  Funktionen wirken sofort auf die Eingabe, `=` wiederholt die letzte
  Operation, eine Ziffer nach einem Ergebnis beginnt neu.
- `representations()`, `toggle_bit()` für die Bitanzeige,
  `format_fraction()` für eine Bruchansicht.
- Fehler `CalcError`: `DivisionByZero`, `Domain`, `Overflow`,
  `FactorialArgument`, `Syntax { position }`, `UnknownName`,
  `ArgumentCount`, `InvalidInteger`; englischer Text über `Display`, die
  Oberfläche übersetzt anhand der Variante.

Das Fenster nutzt den Ausdruckseditor mit Vorschau im Arbeitsthread. Strg+1,
Strg+2 und Strg+3 wählen Standard, Wissenschaftlich und Programmierer.
Strg+A wechselt das Winkelmaß, Strg+U das Vorzeichen. Strg+H zeigt den
Verlauf (Klick übernimmt, Rechtsklick kopiert). Strg+C kopiert das Ergebnis,
Strg+V fügt einen Ausdruck ein. Strg+S/R/M/D/L entsprechen MS/MR/M+/M−/MC.
Ansicht, Winkelmaß und Fenstergröße stehen in `calc.toml` im Zustandsordner.

Messwerte: Alle Auswertungen in den Tests (auch `3248!`, `(1/3)^30000`,
100 000 öffnende Klammern) enden in Millisekunden; Schachtelung ist auf
200 Ebenen und Eingaben auf 2 000 Tokens begrenzt.

## Bildbetrachter (`orbit-imageview`)

Zweck: Bilder dekodieren, drehen, durch Ordner blättern und die Mathematik
für Zoom, Verschieben und Animationen, ohne Oberfläche.

API:

- `decode_file(path, &DecodeOptions)` bzw. `decode_bytes`: PNG, JPEG,
  GIF und WebP (auch animiert, `animate: true`), BMP, ICO, TIFF (Feature
  `tiff`, Standard an), SVG über resvg. Ergebnis `Decoded` mit `image`
  (RGBA, EXIF-Orientierung angewandt), `full_size` (100 % nach Drehung),
  `orientation`, `metadata`, `frames`. Erkennung am Inhalt, sonst an der
  Endung.
- Speichergrenze `Limits { max_bytes, max_dimension }` (Standard 512 MiB
  Pixel, 65 535 px): Der Kopf wird zuerst gelesen, zu große Bilder enden
  mit `ImageError::TooLarge` statt mit einer Allokation; dieselbe Grenze
  geht an die Decoder, damit gefälschte Köpfe nichts erreichen.
  Animationen über der Grenze zeigen das erste Bild.
- Zielgröße `target`: JPEG ab einem Viertel der Größe direkt per DCT auf
  1/4 oder 1/8 (`jpeg-decoder`), sonst wird nach dem Dekodieren mit
  Box-Filter halbiert und flächengemittelt verkleinert; SVG wird in der
  Zielgröße gerendert.
- `exif::parse`: eigener kleiner EXIF-Leser (Hersteller, Modell, Objektiv,
  Datum, Belichtung, Blende, ISO, Brennweite, Blitz, GPS, Orientierung),
  robust gegen kaputte Daten.
- `save_edit(path, Edit, allow_lossy)`: JPEG verlustfrei über das
  EXIF-Orientierungsfeld (ein fehlendes EXIF-Segment wird ergänzt), PNG,
  BMP, TIFF und WebP verlustfrei neu kodiert (16 Bit und ICC-Profil
  bleiben bei PNG), GIF und JPEG ohne Orientierungsfeld nur mit
  `allow_lossy`, sonst `ImageError::NeedsConfirmation(grund)`.
  Animationen, ICO und SVG werden nicht verändert. Atomisches Ersetzen,
  Dateirechte bleiben.
- `Folder::open(datei)`: Bilder, Videos und Musik des Ordners in natürlicher Sortierung
  (`NaturalKey` aus `orbit-files`), `next`/`previous` (wahlweise
  umlaufend), `neighbours(n)` für das Vorausladen, `refresh`,
  `remove_current`.
- `Loader::new(threads, cache_bytes)`: Worker mit LRU-Cache;
  `show(path, opts)` hat Vorrang und verwirft Wartendes, `preload(paths)`
  lädt Nachbarn; Ergebnisse als `Loaded` über `Events` (eventfd, wie
  `EventReceiver` in `orbit-system`).
- `Viewport`: `fit`, `fit_enlarge`, `actual_size`, `set_zoom_at` und
  `zoom_by` um den Mauspunkt, `zoom_in`/`zoom_out` in Stufen, `pan_by`,
  `resize`, `clamp`, Umrechnung Fenster ↔ Bild, `visible_rect`.
- `Mipmaps`: halbierte Stufen, `for_scale(zoom)` wählt die passende.
- `Player`: Animationszeit ohne eigenen Timer, `frame_at(now)` liefert
  Bild und Zeitpunkt des nächsten Wechsels; Pause, Fortsetzen, Springen,
  Wiederholungen.

Das Fenster öffnet Dateien per Argument, Portal (Strg+O) und Ziehen.
Pfeile oder Umschalt+Mausrad blättern. Mausrad zoomt, Ziehen verschiebt,
Doppelklick wechselt zwischen Einpassen und 100 %. F oder F11 schaltet das
Vollbild um, Esc verlässt es. Leertaste pausiert Animationen, F5 startet
die Diaschau, I zeigt Bilddaten. R dreht, M spiegelt, Strg+S fragt vor dem
Überschreiben nach. Entf verschiebt in den Papierkorb, Strg+Z holt die letzte
Datei zurück. Strg+C kopiert die Datei als URI-Liste und den Pfad als Text.
Die Oberfläche begrenzt dekodierte Bilder auf 192 MiB, den Cache auf 256 MiB.

Videos und Musik laufen über GStreamer (playbin3 und appsink). Leertaste
pausiert, Links und Rechts springen fünf Sekunden, Hoch und Runter regeln
die Lautstärke, M schaltet stumm. Die Leiste bietet Zeit, Tempo, Tonspur
und Untertitel. Im Vollbild verschwinden Leiste und Zeiger nach zwei Sekunden.
Das Kit stellt eine eigene Wayland-Unterfläche (VideoPlane) bereit. Lineare
XRGB-Puffer können bei passender Ankündigung direkt als DMA-BUF ankommen.
Sonst dienen bis zu drei wl_shm-Puffer als Ausgabe. Die laufende Wiedergabe
eines Videos hemmt den Leerlauf. Beispiel im Kit unter examples/video_plane.rs.

Messwerte (Release, gleicher Rechner, Last durch parallele Builds;
`cargo run --release -p orbit-imageview --example imageview-bench`,
erzeugte Testbilder mit Rauschen):

| Bild | Ziel | Zeit (CPU) | Pixel-Speicher |
|---|---|---|---|
| JPEG 6000 × 4000 (24 MP) | voll | 315 ms | 91 MiB |
| JPEG 24 MP | 1920 × 1080 | 440 ms | 6 MiB |
| JPEG 24 MP | 256 × 256 (DCT 1/8) | 145 ms | 0,2 MiB |
| PNG 3840 × 2160 | voll | 180 ms | 31 MiB |
| PNG 4K | 1920 × 1080 | 210 ms | 7 MiB |
| Mipmaps 24 MP (5 Stufen) | | 98 ms | +30 MiB |

Für die Ansicht in Fenstergröße lohnt das volle Dekodieren mit
anschließendem Halbieren; die DCT-Skalierung von `jpeg-decoder` lohnt erst
ab einem Viertel (Vorschaubilder, Filmstreifen).

## Starsnip (`starsnip`)

Zweck: Bildschirmfotos mit Fenster statt nur mit Tasten. Die Aufnahme selbst
macht weiter der Compositor (`screenshot`, `screenshot-window`,
`screenshot-area`); Starsnip stößt sie über dessen IPC an und zeigt, was
dabei herauskam. Datei, Ordner und Zwischenablage sind deshalb dieselben wie
bei der Druck-Taste.

Ablauf:

- Das Startfenster bietet Bereich, Fenster und Bildschirm an, dazu eine
  Verzögerung (sofort, 3, 5 oder 10 Sekunden).
- Vor der Aufnahme schließt Starsnip sein Fenster und wartet 350 ms, damit
  es nie selbst im Bild ist. Bei „Fenster“ zählt dadurch das zuletzt aktive
  Fenster.
- Auf `ScreenshotSaved` öffnet sich das Ergebnisfenster mit dem Bild und
  den Befehlen Neu, Kopieren (Datei als Pfad und `text/uri-list`),
  Speichern unter (Kopie in einen gewählten Ordner, nie überschreibend),
  Öffnen und Ordner zeigen (Standardprogramme für `image/png` und
  `inode/directory`) und Löschen (Papierkorb).
- Auf `ScreenshotCancelled` (Auswahl mit Esc oder rechter Maustaste
  verlassen, Bild nicht gespeichert) kommt das Startfenster mit einem
  Hinweis zurück.
- Ein Bildschirmfoto mit der Druck-Taste, während Starsnip offen ist,
  landet ebenfalls im Ergebnisfenster.

Aufruf: `starsnip [--area | --window | --screen] [--delay <s>]`. Mit einem
der drei Schalter beginnt die Aufnahme ohne Startfenster; die Desktop-Datei
bietet sie als Aktionen an. `--delay` nimmt 0 bis 60 Sekunden.

Videos: Im Startfenster steht „Aufnehmen als“ auf Bild oder Video, für ein
Video dazu der Ton (ohne, Ton des Rechners, Mikrofon, beides). Starsnip
schließt sein Fenster, wartet die Verzögerung ab, startet `orbit-record` und
endet; die Aufnahme läuft dort weiter.

`orbit-record` holt das Bild über `orbit-screencast` aus PipeWire und
kodiert mit GStreamer nach `<Videos>/Bildschirmaufnahmen/Bildschirmaufnahme_<Datum>_<Zeit>.mp4`:
H.264 über die Grafikkarte (VA-API), sonst OpenH264, mit AAC; ohne
H.264-Kodierer WebM mit VP8 und Opus. Ein Kodierer, der in den ersten
2,5 Sekunden einen Fehler meldet, wird durch den nächsten ersetzt. Bild
und Ton laufen nach der Systemuhr; den Rechnerton liefert der Monitor der
Standardausgabe, zwei Tonquellen mischt `audiomixer force-live=true`
(ohne das endet die Datei nie, wenn Bild und zwei Töne zusammenkommen).

- Was: `--screen [NAME]` (ohne Namen der Bildschirm des aktiven Fensters),
  `--window [ID]` (ohne Nummer das aktive), `--area [NAME:X,Y,BxH]` (ohne
  Angabe wird der Bereich mit der Maus gewählt: Aktion `select-area` des
  Compositors, Ereignis `AreaChosen`).
- Ende: `orbit-record --stop`, Super+Umschalt+R (`--toggle`), das Zeichen
  für das Teilen in der Leiste, das Schließen des aufgenommenen Fensters
  oder ein Signal. Danach wird die Datei abgeschlossen (höchstens
  12 Sekunden Geduld, nichts wartet unbegrenzt) und eine Benachrichtigung
  bietet Abspielen, Ordner zeigen und, mit StarSync, „Ans Telefon“ an.
- Während der Aufnahme bleiben die Bildschirme an (`Request::Present`), die
  Leiste zeigt das Zeichen für das Teilen. `$XDG_RUNTIME_DIR/orbit-record.lock`
  ist gesperrt, solange aufgenommen wird, und nennt Prozess und Datei
  (`orbit-record --status`).

Der Ton „Auslöser“ kommt nicht von Starsnip, sondern von `orbit-notifyd`
bei jedem gespeicherten Bildschirmfoto (Einstellungen › Ton › Systemtöne).

Tests: Argumente, Aktionsnamen gegen `orbit-ipc`, PNG lesen, Kopien ohne
Überschreiben, Tastenkürzel, vollständiger englischer Katalog; die beiden
IPC-Ereignisse prüft `crates/orbit-comp/tests/screenshot.rs`.

## Portal-Backend (`orbit-portal`)

Zweck: `org.freedesktop.impl.portal.desktop.pinkstaros` für
xdg-desktop-portal, damit Programme (auch Flatpaks) Dateidialoge,
Einstellungen und Bildschirmfotos des Desktops nutzen.

`packaging/portal/pinkstaros.portal` meldet `FileChooser`, `Settings` und
`Screenshot` an, dazu `ScreenCast`. `Access` und `Account` übernimmt das GTK-Backend, bis es
eigene Dialoge gibt; ohne Dialog bricht das Programm sonst sofort ab.

Schnittstellen unter `/org/freedesktop/portal/desktop`:

- `FileChooser`: `OpenFile`, `SaveFile`, `SaveFiles` mit allen Optionen
  (`accept_label`, `modal`, `multiple`, `directory`, `filters`,
  `current_filter`, `choices`, `current_folder`, `current_name`,
  `current_file`, `files`); Ergebnis `uris`, `choices`, `current_filter`,
  `writable`.
- `Settings` (Version 2): `ReadAll` mit Mustern (`org.freedesktop.*`),
  `Read`, Signal `SettingChanged`. `org.freedesktop.appearance`:
  `color-scheme` 1 (dunkel), `accent-color` aus `[appearance] accent`
  (Pink), `contrast` 0, `reduced-motion` aus `animations`.
  `org.gnome.desktop.interface`: Schriften und Cursor-Thema der
  Designsprache, `text-scaling-factor` aus `font_scale`, `color-scheme`,
  `enable-animations`, `icon-theme`. Änderungen an `desktop.toml` werden
  über den Watcher von `orbit-settings` sofort gemeldet.
- `Screenshot` (Version 2): ohne Rückfrage nur, wenn xdg-desktop-portal
  die Erlaubnis gespeichert hat (`permission_store_checked`), sonst und
  bei `interactive` entscheidet der Benutzer im Dialog. Aufnahme über den
  IPC-Socket des Compositors nach `$XDG_PICTURES_DIR/Screenshots`, wie die
  Druck-Taste (erste Ausgabe). `PickColor` über den Dialog.
- `ScreenCast` (Version 4): der Benutzer wählt einen Bildschirm oder ein
  Fenster (`share`), vorausgewählt ist nichts. Auf Wunsch des Programms merkt
  sich das Portal die Wahl (`persist_mode`, `restore_data`); ein gemerktes
  Fenster gilt nur bis zur Abmeldung. Den Strom liefert
  `orbit-screencast`.
- `Access` (`AccessDialog`) und `Account` (`GetUserInformation`; Name aus
  der Benutzerdatenbank, Bild aus AccountsService), beide nur mit
  Zustimmung im Dialog.

Ablauf: Jeder Dialog wird zu einer `DialogRequest` (mit `RequestInfo`:
App-ID, `parent_window` als `Wayland(handle)`/`X11(id)`, modal) und geht
mit einer `Reply` an das Trait `DialogFrontend`. Solange er offen ist,
liegt unter dem Handle ein `org.freedesktop.impl.portal.Request`-Objekt;
`Close` beendet den Dialog (`DialogFrontend::close`) und antwortet mit 2.
Ohne Frontend, bei verworfener `Reply` oder falscher Antwortart kommt
sofort Code 2 („other“), Abbruch durch den Benutzer ist Code 1. Die
Oberfläche bekommt die Anfragen über `channel_frontend()` (Warteschlange
mit eventfd).

Das Programm `orbit-portal` steht in `crates/orbit-dialogs`:

- `model`: alles ohne Fenster. Texte fremder Programme werden gesäubert, von
  vorgeschlagenen Namen zählt nur der letzte Teil, Filter, Startordner, freie
  Namen für `SaveFiles`.
- `chooser`: die Fenster aus den Teilen des Dateimanagers (`FileView`,
  `Sidebar`, `Crumbs`, `loader`, `Watcher`). Vorhandene Dateien werden nur
  nach Rückfrage ersetzt, „Abbrechen“ ist der Standard.
- Elternfenster: Wayland über xdg-foreign (`Runtime::set_foreign_parent`),
  X11 über die Kennung `x11-parent:<hex>` in xdg-toplevel-tag, die nur der
  eigene Compositor versteht. Der Dialog bleibt damit vor seinem Programm.
- Ohne Wayland laufen Einstellungen und Bildschirmfotos weiter.

Geprüft mit echtem xdg-desktop-portal und Chromium über Wayland und X11.

`orbit-screencast` nimmt über ext-image-copy-capture auf und gibt das Bild
als PipeWire-Strom weiter. Der Compositor zeichnet direkt in GPU-Puffer, wenn
das empfangende Programm sie annimmt, sonst in geteilten Speicher (dort etwa
halbe Bildrate, weil zurückgelesen wird). Ohne Änderung entsteht kein Bild. Der
Strom endet mit dem Fenster oder Bildschirm. Zum Ausprobieren:
`examples/cast.rs` und `examples/receive.rs`. Geprüft mit Chromium auf einem
eigenen PipeWire (`wireplumber -p video-only`).

Packaging (`packaging/portal/`): `pinkstaros.portal` nach
`/usr/share/xdg-desktop-portal/portals/`, `pinkstaros-portals.conf`
(Reihenfolge pinkstaros, dann gtk) nach `/usr/share/xdg-desktop-portal/`,
die D-Bus-Service-Datei nach `/usr/share/dbus-1/services/`, die
systemd-User-Unit nach `/usr/lib/systemd/user/`, das Programm nach
`/usr/libexec/`. Die Sitzung setzt `XDG_CURRENT_DESKTOP=PinkStarOS`.

Prüfung: Tests auf einem privaten `dbus-daemon` mit Test-Frontend (alle
Methoden, Optionen und Ergebnisse, `Close` während eines offenen Dialogs,
Antwort 2 ohne Frontend, `SettingChanged` nach Schreiben von
`desktop.toml`).

## polkit-Agent (`orbit-polkit`)

Zweck: Passwortabfragen für polkit (Systemaktionen, `pkexec`).

API:

- `Agent::start(AgentConfig)`: exportiert
  `org.freedesktop.PolicyKit1.AuthenticationAgent` unter
  `/org/pinkstaros/PolicyKit1/AuthenticationAgent` und meldet ihn mit
  `RegisterAuthenticationAgentWithOptions` (sonst
  `RegisterAuthenticationAgent`) für die eigene Sitzung an
  (`unix-session` aus `XDG_SESSION_ID`, sonst logind `GetSessionByPID`).
  Beim Beenden wird er abgemeldet, laufende Anfragen werden abgebrochen.
- `BeginAuthentication` nimmt nur der Besitzer von
  `org.freedesktop.PolicyKit1` an (zusätzlich zur Bus-Policy),
  `CancelAuthentication` bricht über das Cookie ab.
- Identitäten: `unix-user` direkt, `unix-group` (etwa `sudo`) wird zu
  ihren Mitgliedern aufgelöst (reguläre Benutzer und root); vorausgewählt
  ist der eigene Benutzer, sonst der erste.
- Authentifizierung ausschließlich über den offiziellen setuid-Helfer
  `polkit-agent-helper-1` (gesucht in `/usr/lib/polkit-1`,
  `/usr/libexec`, `/usr/libexec/polkit-1`, `/usr/lib/policykit-1`):
  Benutzername als Argument, Cookie als erste Zeile auf stdin, danach das
  Zeilenprotokoll `PAM_PROMPT_ECHO_OFF/ON`, `PAM_ERROR_MSG`,
  `PAM_TEXT_INFO`, `SUCCESS`/`FAILURE` (`helper::parse_line`, C-Escapes
  werden aufgelöst). Den Erfolg meldet der Helfer selbst an polkitd.
- Dialog über das Trait `AuthFrontend`: Ereignisse `Begin` (mit
  `IdentityReply`), `Prompt` (mit `PromptReply`: `answer(Secret)`,
  `switch_identity`, `cancel`), `Info`, `Error`, `Retry`, `End`. Antworten
  sind `orbit_auth::Secret`, gehen direkt an den Helfer und werden
  danach gelöscht; sie werden nie geloggt. Antworten mit Zeilenumbruch
  werden abgelehnt (sie würden das Zeilenprotokoll aufbrechen). Fünf
  Fehlversuche in Folge beenden die Anfrage.
- Ohne Frontend und bei verworfenen Antwortobjekten endet jede Anfrage
  sauber mit `org.freedesktop.PolicyKit1.Error.Cancelled`.
- `channel_frontend()` liefert die Ereignisse als Warteschlange mit
  eventfd für calloop.

Programm: `orbit-polkit-agent` (eigenes Crate), gestartet als Teil der
Sitzung (`session.toml`, Teil `passwords`). Es zeigt eine Anfrage nach der
anderen in einer Fläche über allem, die allein die Tastatur hat. Das
Passwortfeld ist das der Bildschirmsperre. Texte fremder Programme werden von
Steuerzeichen befreit und gekürzt. polkit nimmt den Agenten nur aus der
eigenen Anmeldesitzung an; Bilder des Dialogs ohne polkit liefert
`cargo run -p orbit-polkit-agent --example preview -- ORDNER`.

Prüfung: Mock-Authority auf einem privaten `dbus-daemon`; das Testprogramm
dient zugleich als falscher Helfer mit demselben Zeilenprotokoll
(Anmeldung, Erfolg, falsches dann richtiges Passwort, Abbruch durch
polkit, kein Frontend, fremder Aufrufer). Das Passwort taucht in keinem
Log auf.

## Dateimanager (`orbit-files-app`, Binary `orbit-files`)

Zweck: der Dateimanager des Desktops, gebaut aus dem Widget-Kit; alle
Dateilogik kommt aus `orbit-files`, MIME, Icons und Programmstart aus
`orbit-xdg`.

Aufruf: `orbit-files [ORT …]` öffnet jeden Ordner, jede `file://`- oder
`trash:///`-Adresse in einem Tab; bei einer Datei wird ihr Ordner geöffnet
und sie ausgewählt (ebenso `--select DATEI`). `--stats` und
`--quit-after MS` dienen Messungen, `--mock-drives` zeigt erfundene
Laufwerke für Bildschirmfotos. Desktop-Datei:
`packaging/files/pinkstaros-files.desktop` (Standard für `inode/directory`
über `pinkstaros-mimeapps.list`).

Aufbau:

- Reine Logik mit Tests, ohne Oberfläche: `model` (Einträge, Sortierung,
  Auswahl, Tippsuche), `history`, `tabs`, `undo`, `location` (Adressen,
  Brotkrumen, Vervollständigung), `clipboard` (Pfadtext, `text/uri-list`,
  `x-special/gnome-copied-files`), `rename`, `state` (versionierte Datei
  `$XDG_STATE_HOME/pinkstaros/files.toml`: Fenstergröße, Seitenleiste,
  Zoom, Ansicht je Ordnerart), `args`.
- Arbeit abseits der Oberfläche: `loader` (Ordner in Paketen, Suche),
  `ops` (Kopieren, Verschieben, Papierkorb, Löschen als Aufträge mit
  Rückfragen), `thumbs` (Vorschaubilder nur für Sichtbares), `watch`
  (inotify, gebündelt).
- `ui`: Ordneransicht (`view`, Details und Symbole, beide virtualisiert),
  Seitenleiste, Tabs, Adressleiste, Menüs, Dialoge; `ui::files` hält den
  Zustand aller Fenster und verteilt Befehle. Menüs, Tasten und Knöpfe
  lösen dieselben benannten Befehle aus.
- `text`: alle sichtbaren Texte (deutsch) samt Fehlermeldungen und
  Zahlen-, Größen- und Datumsformaten. Außerhalb dieses Moduls steht kein
  sichtbares Wort.

„Im Ordner anzeigen“ in Browsern und anderen Programmen: `ui::files::bus`
bietet `org.freedesktop.FileManager1` an (`ShowItems`, `ShowFolders`,
`ShowItemProperties`, nur `file://`-Adressen). Läuft kein Dateimanager,
startet ihn D-Bus mit `--dbus`
(`packaging/files/org.freedesktop.FileManager1.service`); das erste Fenster
öffnet dann die Anfrage. Mit einem Aktivierungs-Token des Aufrufers kommen
neue Tabs in das vorhandene Fenster, ohne eines öffnet ein neues Fenster, weil
nur das von selbst nach vorn kommt. Laufen mehrere Dateimanager, antwortet der
älteste.

## Einstellungen (`orbit-settings-app`, Binary `orbit-settings`)

Zweck: die Systemeinstellungen in einem Fenster. Links Suche und
Kategorien, rechts die Seite; Änderungen gelten sofort. Desktop-Datei:
`packaging/settings/pinkstaros-settings.desktop` (App-ID
`pinkstaros-settings`).

Aufruf: `orbit-settings [KATEGORIE] [--demo] [--lang de|en] [--stats]
[--quit-after MS]`. Kategorien heißen `aussehen`, `leiste`, `tastatur`,
`anzeige`, `benutzer`, `ton`, `netzwerk`, `bluetooth`, `maus`, `zeit`,
`energie`, `benachrichtigungen`, `standardprogramme`, `ueber` (englische
Namen wie `display` oder `network` gehen ebenfalls). `--demo` zeigt ein
erfundenes System und schreibt nichts: weder Dateien noch Dienste.

Wohin die Seiten schreiben:

| Seite | Ziel |
|---|---|
| Aussehen und Hintergrund, Leiste und Uhr, Benachrichtigungen, Energie (Sperren, Bildschirm aus) | `desktop.toml`, `background.toml` über `orbit-settings` |
| Tastatur, Maus und Touchpad | `input.toml`; Tastenkürzel (`[keys]`), Zeigergröße (`[cursor] size`) und Bildschirme (`[[output]]`) zeilenweise in `compositor.toml`, Kommentare bleiben erhalten |
| Benutzer | AccountsService (`SetRealName`, `SetIconFile`, `SetPassword`); das aktuelle Passwort prüft PAM (Dienst `orbit-login`) |
| Ton, Netzwerk und WLAN, Bluetooth, Energieprofil, Zeitzone, Zeitabgleich | `orbit-system` (Tondienst, NetworkManager, BlueZ, Energieprofile, timedate1) |
| Sprache und Formate | `[locale] language` in `desktop.toml` (alle eigenen Programme, siehe `docs/I18N.md`) und `org.freedesktop.locale1` (`SetLocale`) für fremde Programme |
| Standardprogramme | `mimeapps.list`; Terminal, Dateimanager und Editor zusätzlich in `[default-apps]` |
| Benachrichtigungen je Programm | `notifications-apps.toml` |

Aufbau:

- `catalog`: Kategorien und durchsuchbare Einstellungen; die Suche faltet
  Umlaute („groesse“ findet „Größe“) und arbeitet in der gewählten Sprache.
- `backend`: Momentaufnahme des Systems und Befehle. Im Demo-Modus ändern
  die Befehle nur die Momentaufnahme; alles Blockierende (Vorschaubilder,
  AccountsService, PAM, locale1) läuft als `Job` auf einem Arbeiter-Thread.
- `model`: reine Logik mit Tests: Tastenkürzel (Standardbelegung als
  Abbild von `default_binding_text` im Compositor, ein Test vergleicht
  beide), Konflikte, zeilenweises TOML-Editieren, Anordnung mit Einrasten,
  Zuschnitt, Passwortstärke, Locale-Zuweisungen.
- `ui`: Fenster, Seiten und eigene Widgets (Vorschau der Leiste und eines
  Fensters, Bildraster, Anordnung, Zuschnitt, Tastenaufnahme, Testfeld).

Die Seite „Anzeige“ schreibt Modus, Skalierung, Lage, Ein/Aus und Spiegeln
nach `[[output]]`, drei Sekunden später vergleicht sie die Bildschirme mit
dem Wunsch und nimmt ihn zurück, wenn einer ihn nicht angenommen hat.

Was noch fehlt, steht in [SETTINGS-PARITY.md](SETTINGS-PARITY.md).
