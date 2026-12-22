# Kryorbit · Stand mit Orbit 1.1.8

Kryorbit ist ein vollständiger Secret Service mit Rechten je Programm, einer
Übernahme aus GNOME Keyring und einem Weg zurück. Bedienung, Dateien und Grenzen
stehen in der [README](../crates/kryorbit/README.md).

## Warum die Übernahme bis 1.1.7 nichts speicherte

Der Import verlangte direkt nach dem Entsperren erneut das Master-Passwort und
einen *neuen* 2FA-Code. Der gerade benutzte Code wurde als Wiederholung abgelehnt.
Die Meldung stand am unteren Rand außerhalb des sichtbaren Bereichs, die Felder
wurden geleert und das Fenster sperrte sich nach zwei Minuten. Der Tresor blieb leer.
Nachgestellt mit dem installierten 1.1.7 und Wegwerfdaten.

Weitere Fehler, jeder für sich ausreichend:

- Ein einziger nicht lesbarer Eintrag verwarf alles. GNOME Keyring 48 listet
  Schlüssel, die das Portal seit seinem Start angelegt hat, ohne ein Objekt dafür
  bereitzustellen. Chrome erzeugt so einen Eintrag bei jedem neuen Profil.
- `PR_SET_DUMPABLE=0` verhinderte, dass `orbit-portal` Kryorbit erkannte. Das
  Secret-Portal lieferte deshalb nie einen Schlüssel.
- Kopien hatten keine Zuordnung. ChatGPT benutzt zudem Namen von Chromium.

## Aufbau

| Datei | Aufgabe |
| --- | --- |
| [vault.rs](../crates/kryorbit/src/vault.rs), [crypto.rs](../crates/kryorbit/src/crypto.rs) | Tresor, ein Schlüsselkasten je Programm, Index ohne Klartext |
| [identity.rs](../crates/kryorbit/src/identity.rs), [access.rs](../crates/kryorbit/src/access.rs) | Wer fragt, was darf er |
| [service.rs](../crates/kryorbit/src/service.rs), [session.rs](../crates/kryorbit/src/session.rs) | Secret Service, Portal, verschlüsselter Transport |
| [prompt.rs](../crates/kryorbit/src/prompt.rs) | Dialog in eigenem Prozess |
| [source.rs](../crates/kryorbit/src/source.rs), [migrate.rs](../crates/kryorbit/src/migrate.rs) | GNOME Keyring lesen, Bericht, Sicherung, Rückweg |
| [daemon.rs](../crates/kryorbit/src/daemon.rs) | Dienst der Sitzung, Umschalten, D-Bus-Aktivierung |
| [ui.rs](../crates/kryorbit/src/ui.rs), [work.rs](../crates/kryorbit/src/work.rs) | Fenster und seine Vorgänge |
| [grant.rs](../crates/kryorbit/src/grant.rs), [provider.rs](../crates/kryorbit/src/provider.rs) | Startfreigaben aus 1.1.6, nur noch für vorhandene Einträge |

`orbit-session` startet `kryorbit.service` und wartet höchstens zehn Sekunden.
Der Dienst legt in `$XDG_RUNTIME_DIR/dbus-1/services` eine Umleitung ab, damit
D-Bus nicht GNOME Keyring nachstartet. Nach einem Absturz bleibt sie bestehen,
nach einem normalen Ende verschwindet sie.

## Geprüft

Mit echten Programmen in einer eigenen systemd-Sitzung
([session.sh](../dev/kryorbit/session.sh)), ohne persönliche Daten:

- Chrome 159 mit neuem Profil: Anmeldung unter GNOME Keyring angelegt, Schlüssel
  übernommen, umgestellt. Cookies lesbar ohne Abfrage, auch nach Absturz des
  Dienstes, Bildschirmsperre und neuer Anmeldung.
- Chromium 156 fragt getrennt. Nach **Abbrechen** erhält es nichts.
- libsecret: Anlegen, Suchen, Ersetzen, Umbenennen, Löschen, flüchtige Sammlung.
- `xdg-desktop-portal`: alter Schlüssel nach der Übernahme unverändert, neuer
  Schlüssel je App.
- 2FA mit Dialog, Sperre mit dem Bildschirm, Rückweg samt neuer Schlüssel.
- Tresor aus dem installierten Kryorbit 1.1.7 öffnen.
- Programm nach einer Aktualisierung an einem anderen Ort: Der Dialog nennt die alte
  Version, danach sind die Schlüssel lesbar.
- 600 gleichzeitige Anfragen über eine Verbindung, alle beantwortet.
- Ein von Hand gestarteter Dialog (`--prompt`) wird abgewiesen.

Der letzte Durchlauf lief mit dem Programm aus dem fertigen Paket: Übernahme,
Umschalten, Absturz, Abmelden, Anmelden, Rückweg ohne doppelte Schlüssel. Die 25
Pakete sind auf Prüfsummen, Bibliotheken, Rechte und ein simuliertes Update von
1.1.7 geprüft, nicht in einer frischen Debian-Installation.

Einzeltests: `cargo test -p kryorbit`, die mit `#[ignore]` über
[isolated.sh](../dev/kryorbit/isolated.sh).

### Interne Durchsicht

Eine zweite Durchsicht des Codes fand zwölf Lücken. Behoben und mit Tests belegt:
Übernahme fremder Schlüssel über „wurde geändert“, Verdrängen von Schlüsseln mit
gleichen Attributen, verschobene Programme ohne Dialog, unterbrochener
Schlüsselwechsel, doppelte Kennungen aus 1.1.7, veralteter Index nach einem
Absturz, Überlastung durch einzelne Programme, fehlende Schlüssel auf dem Rückweg.

Bewusste Grenze: Programme desselben Kontos können sich mit einer nachgebauten
Sandbox oder über eine vererbte Busverbindung als ein anderes ausgeben. Unter einem
gemeinsamen Konto lässt sich das nicht vollständig verhindern.

## Offen

- Kein Durchlauf mit einem echten Flatpak. Die Erkennung ist nur mit Tests belegt.
- Auf einem echten System sind Übernahme und Umstellung gelungen. Neuanmeldung und
  Programmstarts mit eigenem Profil stehen dort noch aus. Bis dahin bleibt GNOME
  Keyring installiert.
- Claude und ChatGPT wurden nicht mit eigenem Profil gestartet. Ihre Zuordnung
  folgt den Attributen, die sie in GNOME Keyring hinterlassen.
- Kein unabhängiges Sicherheitsaudit.
- Der Verweis auf `gnome-keyring.mo` in `orbit-session` übersetzt dessen Dialoge.
  Er bleibt, solange der Rückweg unterstützt wird.

## Regeln für Tests

Nie auf dem Bus der eigenen Sitzung schreiben. Tests, die GNOME Keyring brauchen,
prüfen `KRYORBIT_DISPOSABLE_BUS`. Vorhandene Browserprofile nicht ohne ihren
Schlüssel öffnen: Der Browser legt sonst einen neuen an und kann alte Daten nicht
mehr lesen. Keine Werte, Attribute oder Schlüsselnamen protokollieren.
