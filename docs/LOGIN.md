# Anmeldung und Sperrbildschirm

Anmeldung und Sperrbildschirm teilen sich drei Crates.

| Crate | Inhalt |
|---|---|
| `crates/orbit-auth` | Bibliothek: PAM-Bindung, Konversation als Zustandsautomat, Passwort-Typ, Benutzerliste, Greeter-Protokoll. Genutzt vom Dienst, vom grafischen Greeter, vom Sperrbildschirm und später vom polkit-Agenten |
| `crates/orbit-greeterd` | Dienst `orbit-greeterd` (läuft als root) und Text-Client `orbit-greeter-cli` |
| `crates/orbit-lock` | Gemeinsame Anmelde-Ansicht (Bibliothek) und die Programme `orbit-lock` (Sperrbildschirm) und `orbit-auth` (grafischer Anmeldebildschirm) |

Paketierungsdateien liegen in `packaging/login/` und werden nur dort gepflegt.

## Bibliothek orbit-auth

- `pam`: eigene schlanke FFI-Bindung an die System-libpam (`pam_start`,
  `pam_start_confdir`, `pam_authenticate`, `pam_acct_mgmt`, `pam_chauthtok`,
  `pam_setcred`, `pam_open_session`/`pam_close_session`, `pam_putenv`,
  `pam_getenvlist`). Darüber die Traits `PamFactory`/`Pam`/`Converse`.
  `SystemPam` ist die echte Bindung, `MockPam` ein Ersatz mit festen
  Testkonten für Tests und den Testmodus des Dienstes. Die Wartezeit nach
  einem Fehlversuch (fail delay) stellt libpam bzw. der Mock; die Bibliothek
  setzt kein `PAM_FAIL_DELAY` und verkürzt sie nicht.
- `flow::authenticate`: `pam_authenticate`, `pam_acct_mgmt`, bei
  abgelaufenem Passwort `pam_chauthtok(PAM_CHANGE_EXPIRED_AUTHTOK)` (Login)
  oder Annehmen (Entsperren). Fehler werden auf `FailureReason` abgebildet;
  falscher Name und falsches Passwort sind absichtlich nicht unterscheidbar.
- `Transaction`: PAM läuft in einem eigenen Thread, die Konversation kommt
  als Ereignisse heraus (`Prompt`, `Info`, `Error`, `PasswordExpired`,
  `Finished`). Zustände: `Working`, `AwaitingAnswer`, `Finished`;
  `answer` ist nur in `AwaitingAnswer` erlaubt, `cancel` beendet die
  Konversation mit `Cancelled`. Für Sperrbildschirm und polkit-Agent.
- `Secret`: Passwörter und andere Antworten. Speicher wird beim Drop über
  `zeroize` überschrieben, kein `Clone`, `Debug` zeigt `<redacted>`.
  Protokollzeilen liegen in ebenfalls gelöschten Puffern und werden nach dem
  Dekodieren überschrieben. Das Antwortfeld wird als rohes JSON geliehen und
  von `Secret::from_json_literal` direkt in den vorab bemessenen
  Secret-Puffer entschlüsselt, ohne den nie gelöschten Zwischenpuffer von
  serde_json; die übrigen Felder laufen über eine flache Struktur statt
  über getaggte Enums. Zwischen Dienst und Worker reisen Antworten als
  Byte-Array (`secret::bytes`), also ganz ohne Zeichenketten-Escapes.
- `users`: AccountsService auf dem System-D-Bus (`ListCachedUsers`,
  `FindUserByName`, Eigenschaften `UserName`, `RealName`, `IconFile`,
  `Locked`, `SystemAccount`, `SetIconFile`). Ohne AccountsService:
  `getpwent` mit `UID_MIN`/`UID_MAX` aus `/etc/login.defs`, ohne Konten mit
  `nologin`/`false`. Standard-Avatar: FNV-1a (32 bit) über den Benutzernamen
  modulo 12, Index in `AVATARS`: Die ersten zwölf Bilder (Porträts) werden
  als Standard vergeben, die acht Zeichen der ersten Version bleiben wählbar.
- `protocol`: Typen, Kodierung, `LineReader`, `GreeterClient`.
  `Reply::from_event` bildet `Transaction`-Ereignisse auf dieselben
  Nachrichten ab, sodass Greeter und Sperrbildschirm eine Darstellung teilen.

Features: `pam` (Standard, linkt libpam) und `accounts` (Standard, zbus).
Der grafische Greeter braucht nur das Protokoll und kann beide abschalten.

## Protokoll

Unix-Stream-Socket `/run/orbit-greeterd/greeter.sock` (Pfad steht für den
Greeter in `ORBIT_GREETER_SOCKET`). Eine JSON-Nachricht pro Zeile, UTF-8,
höchstens 64 KiB, jede mit `"v": 1` und `"type"`.

| Greeter an Dienst | Felder | Antwort |
|---|---|---|
| `hello` | `client` | `hello` (`server`, `test_mode`) |
| `list-users` | | `users` (`name`, `display_name`, `icon`, `avatar`) |
| `list-sessions` | | `sessions` (`id`, `name`, `comment`), `default` |
| `begin` | `user` (leer: PAM fragt) | `prompt`, `info`, `error`, `password-expired`, dann `auth-succeeded` oder `auth-failed` (`reason`, `message`) |
| `answer` | `response` | weiter wie bei `begin` |
| `cancel` | | `ok` |
| `start-session` | `session` (leer: Standard) | `session-starting` |
| `power-off`, `reboot` | | `ok` oder `failed` |

Ablauf: `hello`, `list-users`, `begin`, Prompts beantworten bis
`auth-succeeded`, `start-session`. Danach beendet der Dienst den Greeter
und startet die Sitzung auf derselben VT. `reason` ist eines von
`bad-credentials`, `too-many-attempts`, `account-expired`, `access-denied`,
`password-change-failed`, `cancelled`, `service-unavailable`.

## orbit-greeterd

Ablauf:

1. Config `/etc/pinkstaros/greeter.toml` lesen (Beispiel
   `packaging/login/greeter.toml`; jeder Schlüssel einzeln, kaputte Werte
   ergeben Standard plus Warnung, VT 1 wird abgelehnt).
2. Socket anlegen, VT aktivieren, Greeter-Worker starten: PAM-Dienst
   `orbit-greeter`, Benutzer `orbit-greeter`, Klasse `greeter`, dann
   das Greeter-Kommando (Standard `orbit-comp --greeter`).
3. Für jedes `begin` ein eigener Worker mit PAM-Dienst `orbit-login`.
   Die Konversation läuft über den Dienst zum Greeter.
4. `start-session`: Greeter beenden (SIGTERM, nach 5 s SIGKILL), dann im
   Worker `initgroups`, `pam_setcred(ESTABLISH)`, `pam_open_session`
   (vorher `XDG_SESSION_TYPE=wayland`, `XDG_SESSION_CLASS`, `XDG_SEAT`,
   `XDG_VTNR` und `PAM_TTY` gesetzt, damit `pam_systemd` die Sitzung bei
   logind anmeldet), Kindprozess mit `setsid`, `setgid`, `setuid`, Umgebung
   aus PAM, Start über die Login-Shell (`$SHELL -l -c 'exec "$@"'`, für
   Nicht-POSIX-Shells `/bin/sh`). Sitzungen kommen aus
   `wayland-sessions/*.desktop` (`DesktopNames` ergibt
   `XDG_CURRENT_DESKTOP`), Standard ist `orbit-session`.
5. Sitzungsende: `pam_close_session`, `pam_setcred(DELETE)`, `pam_end`,
   Greeter neu starten.

Das Anmeldebild sieht aus wie der zuletzt benutzte Desktop (`look.rs`): Am
Anfang und Ende einer Sitzung liest der Worker `compositor.toml` und
`desktop.toml` mit den Rechten des Benutzers, behält nur eine feste Liste von
Werten (Bildschirme, Farben, Bedienhilfen) und legt sie nach
`/var/lib/orbit-greeterd`. `orbit-comp --greeter` übernimmt sie beim Start.

Greeter-Absturz: Neustart nach 1, 2, 4, 8 s. Nach fünf Fehlschlägen in
Folge (ein Lauf über 30 s setzt den Zähler zurück) startet der Dienst über
systemd `getty@ttyN.service`; die Unit kollidiert damit, systemd beendet den
Dienst und die VT bekommt einen Text-Login. Stürzt der Dienst selbst ab oder
fehlt der Greeter-Benutzer, greift `OnFailure=getty@tty7.service`. tty1 wird
nie belegt.

Herunterfahren und Neustart nur auf Anfrage des Greeters über
`org.freedesktop.login1.Manager.PowerOff`/`Reboot`, nicht während eine
Benutzersitzung läuft.

## Anmelde-Ansicht (`orbit-lock`)

Greeter und Sperrbildschirm zeigen dieselbe Ansicht über das Widget-Kit:

- Anmeldung und Sperre zeigen auf allen Bildschirmen denselben Verlauf
  von Schwarz nach Graphit. Das persönliche Hintergrundbild bleibt privat.
- Oben große Uhr und Datum in Moritz Pulse, aktualisiert einmal pro Minute
  (ein Timer kurz nach der vollen Minute, sonst kein Wecken).
- Mittig eine plastische dunkle Karte: Benutzerkacheln (quadratisches Profilbild
  aus AccountsService, sonst der Standard-Avatar, eingebettet als SVG),
  Pfeiltasten, Enter oder Klick wählen; dann Profilbild, Name und
  Passwortfeld mit pinkem Fokusring, Auge zum Anzeigen, Hinweis bei
  Feststelltaste, Meldungen von PAM. Falsches Passwort: Meldung, die Karte
  schüttelt kurz (aus, wenn `[appearance] animations = false`), das Feld
  bleibt gesperrt, bis PAM nach seiner Wartezeit die nächste Frage stellt.
  Weitere Fragen (abgelaufenes Passwort: neues Passwort, Wiederholung)
  erscheinen als Schritte in derselben Karte. Escape oder „Zurück“ führt
  zur Benutzerwahl. „Anderes Konto“ fragt über PAM nach dem Namen und
  funktioniert auch mit leerer Kontenliste. Ab fünf Kacheln blättert
  „Weitere Konten“ durch die Seiten und zeigt die Seitenzahl an. Die Pfeiltasten wechseln auch über
  Seitengrenzen hinweg.
- Links unten wechselt die Sprache zwischen Deutsch und Englisch, auch
  während der Passworteingabe. Die Wahl gilt für die aktuelle Ansicht.
  Eine explizite Wahl unter `[locale] language` in der jeweiligen
  `desktop.toml` hat beim Start Vorrang. Bei `system` mit deutscher
  Tastatur starten beide Ansichten auf Deutsch,
  sonst bestimmt die Prozesssprache die Anzeige. Das Tastatursymbol zeigt
  die Belegung unabhängig von der Sprache an. Bei mehreren Sitzungen
  erscheint daneben die Sitzungswahl.
- Rechts stehen Netz und Akku, soweit verfügbar. Die Symbole sind auch
  ohne das persönliche Icon-Theme verfügbar. Wenn NetworkManager keine
  Geräte verwaltet, entfällt die Offline-Anzeige. Das Ein/Aus-Menü im
  Greeter bietet „Ausschalten“ und „Neu starten“ mit Rückfrage.
- Mehrere Bildschirme: Karte und Leiste auf dem ersten, die anderen zeigen
  Hintergrund und Uhr; dort getippte Tasten gehen an die Karte.

Bausteine der Bibliothek: `flow` (Zustandsautomat der Konversation auf den
Nachrichten des Greeter-Protokolls, ohne Zeichnen), `screen` (baut die
Ansicht und hält sie mit dem Ablauf im Takt, liefert `Effect`s), `ui`
(Fenster auf allen Ausgaben, Uhr, Hintergrund, Bilder, Systemsymbole,
Leerlauf), `lockauth` (PAM-Transaktion im Prozess), `greeter` (Verbindung
zum Dienst), `password`, `view`, `messages` (alle sichtbaren Texte).

Passwörter: Das Textfeld des Kits legt Undo-Schnappschüsse an und meldet
jeden Tastendruck als `String`; beides lässt sich nicht löschen. Die
Ansicht nutzt daher ein eigenes `PasswordField`: Bytes gehen direkt in ein
`Secret` (wird beim Freigeben überschrieben), kein Undo, keine Auswahl,
keine Zwischenablage, keine Eingabemethode, Übergabe mit `take`.
Verdeckt zeichnet es Punkte; angezeigt setzt es jedes Zeichen einzeln,
sodass der Textcache des Kits höchstens die vorkommenden Zeichen kennt.
Die Taste selbst liefert das Kit als kurzen `String` je Tastendruck; diese
Ein-Zeichen-Kopien liegen außerhalb unserer Kontrolle.

### `orbit-lock`

- Sperrt über ext-session-lock (eine Fläche pro Ausgabe), authentifiziert
  den eigenen Benutzer mit PAM-Dienst `orbit-lock` (Ablauf
  `FlowOptions::unlock`, danach `pam_setcred(REINITIALIZE)`), entsperrt
  erst nach Erfolg. Kein Tastenkürzel beendet es; stirbt es, bleibt der
  Compositor gesperrt. Verweigert der Compositor die Sperre, endet es mit
  Fehlercode.
- Nach 60 s ohne Eingabe auf dem Sperrbildschirm: Compositor-Aktion
  `screen-off` über den IPC-Socket; die nächste Eingabe schaltet ein.
- Gestartet vom Compositor (Aktion `lock`, Mod+L, Leerlauf, logind) über
  `[lock] command` in `compositor.toml`, Standard `orbit-lock` im PATH.
- `--preview`: dieselbe Ansicht als Overlay ohne Sperre, Testkonto mit
  Passwort `vorschau`. `--stats`: Zeit bis zum ersten Bild, Speicher.

Die Dienstdatei `packaging/login/pam.d/orbit-lock` bindet
`common-auth` und `common-account` ein. Auch Debug-Builds verwenden
bei einer echten Sperre immer PAM.

Finger: Kennt `fprintd` einen Finger des Benutzers, wartet neben dem Passwort
ein zweites PAM-Gespräch (`pam.d/orbit-lock-finger`, `finger.rs`) auf den
Sensor. Das Passwortfeld bleibt dabei benutzbar. Nach drei falschen Fingern
gilt bis zur nächsten Sperre nur noch das Passwort. Anmelden, `sudo` und
polkit fragen weiter nach dem Passwort. Steht `pam_fprintd` schon in
`common-auth` (`pam-auth-update`), entfällt das zweite Gespräch, weil sonst
beide auf denselben Sensor warten.

### Grafische Anmeldung mit `orbit-auth`

- Der Compositor startet mit `--greeter` ausschließlich `orbit-auth`.
  Er öffnet keinen Desktop-IPC-Socket, startet kein XWayland und übernimmt
  keine Desktop-Kürzel. Der VT-Wechsel bleibt möglich. Endet die Oberfläche,
  beendet sich auch der Compositor und der Dienst übernimmt den Neustart.
  Bei gesetztem `ORBIT_GREETER_SOCKET` erkennt der Compositor auch
  bestehende Konfigurationen mit `--spawn orbit-greeter`.
- Läuft als `orbit-greeter` ohne Sonderrechte im Compositor, den der
  Dienst startet; Flächen sind Layer-Shell-Overlays über allen Ausgaben.
- Socket aus `ORBIT_GREETER_SOCKET` oder `--socket`. Handshake, Benutzer
  und Sitzungen werden beim Start gelesen, danach liest ein Thread die
  Antworten, die Schleife schreibt die Anfragen.
- Ist der Dienst nicht erreichbar, endet der Greeter mit Fehlercode; der
  Dienst startet ihn mit Wartezeit neu.

## Sicherheit

- Als root läuft nur, was es muss: der Dienst (Socket, VT-ioctl, Worker
  starten, logind/systemd-Aufrufe) und je Anmeldung ein Worker. Der Worker
  ist ein eigener Prozess, weil `pam_systemd` den aufrufenden Prozess zum
  Sitzungsleiter macht; im Dienst selbst würde das den Dienst in die
  Benutzersitzung verschieben. Ein Worker bedient genau einen Benutzer.
- Der Greeter (Compositor und Oberfläche) läuft als `orbit-greeter` ohne
  Passwort, ohne Shell und ohne Gruppen; Geräte bekommt er über logind.
- Socket: Verzeichnis `root:orbit-greeter 0750`, Socket `0660`; jede
  Verbindung wird zusätzlich per `SO_PEERCRED` geprüft, nur die UID von
  `orbit-greeter` wird angenommen. Nur ein Greeter gleichzeitig.
  Zeilen über 64 KiB oder ungültiges JSON trennen die Verbindung. Schreiben
  an den Greeter hat ein Zeitlimit, ein hängender Greeter blockiert den
  Dienst nicht. Höchstens vier abgebrochene Anmeldungen dürfen gleichzeitig
  noch ihre Wartezeit absitzen.
- Rechteabgabe im Kind: `setgid` vor `setuid`, danach wird geprüft, dass
  `setuid(0)` scheitert. Konten mit `nologin`-Shell bekommen keine Sitzung.
- Passwörter werden nie geloggt; Logs nennen nur Benutzer, Grund und
  PAM-Fehlertext.
- Die Unit hat keine Sandbox-Optionen, weil Benutzersitzungen sie erben
  würden.
- Testmodus (`--test-mode --socket PFAD`): Mock-Konten `alice`/`alice`,
  `bob`/`bob` (abgelaufen), `carol` (gesperrt), keine VT, kein Greeter,
  keine Rechteänderung, Power-Anfragen werden nur geloggt. Er verweigert den
  Start als root; der normale Modus verlangt root und erlaubt kein
  `--socket`.

## Paketierung (`packaging/login/`)

| Datei | Ziel |
|---|---|
| `orbit-greeterd.service` | `/usr/lib/systemd/system/` (kein `display-manager.service`-Alias) |
| `pam.d/orbit-login`, `pam.d/orbit-greeter`, `pam.d/orbit-lock`, `pam.d/orbit-lock-finger` | `/etc/pam.d/` |
| `sysusers.d/orbit-greeter.conf` | `/usr/lib/sysusers.d/` |
| `tmpfiles.d/orbit-greeter.conf` | `/usr/lib/tmpfiles.d/` |
| `greeter.toml` | `/etc/pinkstaros/greeter.toml` |

Debian 13 benötigt `accountsservice` für die Kontenliste sowie
`libpam-runtime` und `libpam-systemd`. Die Programme `orbit-auth`,
`orbit-lock` und `orbit-greeter-cli` gehören nach `/usr/bin/`,
die Binärdatei `orbit-greeterd` nach `/usr/sbin/`. Ändert man die VT, müssen
die `getty@tty7`-Verweise der Unit per Drop-in folgen.

## Testen

    cargo test -p orbit-auth -p orbit-greeterd -p orbit-lock -p orbit-comp

Die PAM-Tests nutzen eigene Dienstdateien in einem temporären Verzeichnis
(`pam_start_confdir`) mit `pam_permit`, `pam_deny`, `pam_echo` und
`pam_exec`, kein echtes Konto.

Grafische Vorschau ohne VT oder echte Sitzung aus dem Projektordner
mit einem unprivilegierten Benutzer starten. Der Compositor beendet sich
nach dem Screenshot. Die Datei enthält ausschließlich Testkonten.

    cargo build -p orbit-lock -p orbit-comp -p orbit-greeterd
    (
        export PATH="$PWD/target/debug:$PATH"
        export XDG_RUNTIME_DIR="$(mktemp -d)"
        export ORBIT_GREETER_SOCKET="$XDG_RUNTIME_DIR/greeter.sock"
        orbit-greeterd --test-mode --socket "$ORBIT_GREETER_SOCKET" &
        pid=$!
        trap 'kill "$pid" 2>/dev/null || true' EXIT
        sleep 1
        orbit-comp --headless --software --greeter --size 1024x680 \
            --screenshot login.png --screenshot-delay 3500
    )

Nicht automatisch geprüft (braucht root und eine echte VT): Start als root,
VT-Wechsel, `pam_systemd`-Registrierung, `initgroups`/`setuid`, Start des
Compositors als Greeter, Text-Login-Rückfall über systemd, logind-Power,
AccountsService-Schreibzugriff (`SetIconFile`).
