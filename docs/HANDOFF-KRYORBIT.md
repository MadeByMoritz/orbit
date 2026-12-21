# Kryorbit · Übergabe zu Orbit 1.1.7

**Offen: Nach dem Übernahmeversuch fehlen laut Nutzer weiterhin Schlüssel in Kryorbit.**
Der fehlende Claude-Eintrag war bereits vor 1.1.7 aufgefallen. Unklar ist, ob der
alte Dienst alle erwarteten Einträge anbietet, der Import abbricht oder gespeicherte
Einträge nur in der Oberfläche bzw. für eine App fehlen. Für den betroffenen
Tresor gibt es keinen bestätigten Vorher-Nachher-Vergleich. Die Ursache ist offen.

**GNOME Keyring vorerst behalten.** Auf dem geprüften Rechner sind Orbit Desktop
und Kryorbit 1.1.7 sowie GNOME Keyring 48.0-1 installiert. Der aktive D-Bus-Inhaber
wurde nicht ermittelt. Es wurden keine persönlichen Schlüssel zur Diagnose gelesen.
Die Installation startet keine automatische Migration. Keine Originale löschen,
keine Standarddienste umstellen und keine bestehenden Browserprofile ohne den
passenden Schlüssel öffnen.

## Was bereits umgesetzt ist

| Stand | Code und Verhalten |
| --- | --- |
| 1.1.5 · `59373bd` | [Kryorbit](../crates/kryorbit/README.md) als Orbit-Kit-App und Debian-Paket. [Tresor](../crates/kryorbit/src/vault.rs) mit Argon2id und XChaCha20-Poly1305, Master-Passwort, optionaler lokaler TOTP-Prüfung und Wiederherstellungscode. |
| 1.1.6 · `df5ce90` | Einzelne Systemeinträge verwalten und kopieren. [Privater Secret Service](../crates/kryorbit/src/provider.rs) für einen Schlüssel pro Start. [Automatische Freigabe](../crates/kryorbit/src/grant.rs) über eine separate Benutzer-Credential und [Orbit-Menü](../crates/orbit-xdg/src/launch.rs). Diese Kopie ist nur lesbar und für Prozesse mit denselben Benutzerrechten schwächer geschützt. |
| 1.1.7 · `445d167` | Sammelimport, [schreibbarer Sitzungsdienst](../crates/kryorbit/src/writable.rs), [Bildschirmsperre](../crates/kryorbit/src/screen.rs) und [Secret-Portal](../crates/orbit-portal/src/secret.rs). 1.1.6 ist im [Release 1.1.7](https://github.com/MadeByMoritz/orbit/releases/tag/v1.1.7) enthalten. |

## Erste Diagnose

1. **Quelle prüfen.** Unter „Systemschlüsselbunde“ den gewünschten dauerhaften
   Schlüsselbund entsperren und aktualisieren. In [system.rs](../crates/kryorbit/src/system.rs)
   lesen `run` und `describe` zunächst nur Metadaten. Fehlende Eigenschaften
   erhöhen `missing`. Bei fehlenden, gesperrten oder gar keinen Einträgen
   blendet [main.rs](../crates/kryorbit/src/main.rs) die Sammelübernahme aus.
   Der App-Hinweis stammt aus drei optionalen Attributen. Ein fehlender App-Name
   allein belegt keinen fehlenden Schlüssel.
2. **Abbruch eingrenzen.** `Page::Migrate` → `system::migrate` → `selected(Action::Copy)`
   → `read_value`. Ein einzelner Fehler verwirft den vorbereiteten Stapel.
   Zuerst getrennte Fehlerarten für D-Bus, libsecret, Sperrstatus, Grenzwerte
   und geänderte Quelle einführen. Aktuell gehen Details in `Error::Changed`
   und der allgemeinen Abbruchmeldung verloren. In der UI nur Zähler und
   Fehlerkategorien ausgeben. Keine Werte, Attribute, Labels, Passwörter,
   Wiederherstellungscodes oder OTPs protokollieren.
3. **Grenzfälle nachstellen.** Der Wert muss 1 bis 1024 Bytes lang sein.
   Der Tresor erlaubt 128 Einträge und 2 MiB serialisierte Nutzdaten.
   Leere Namen, Steuerzeichen oder mehr als 256 Zeichen nach der Nummerierung
   führen zum Abbruch. Die Abschlussprüfung vergleicht zwei geordnete Item-Listen.
   Bei gleichen Labels kann eine andere Reihenfolge einen Abbruch auslösen.
   Die Duplikatprüfung akzeptiert auch Namen mit dem Präfix `Name (`. Testen,
   ob dadurch unterschiedliche Einträge übersprungen werden. Beides sind
   Hypothesen, keine bestätigten Ursachen auf dem Gerät.
4. **Speicherung nachweisen.** In `Ui::act` wird der Erfolgstext vor `Store::save`
   gesetzt. Die Übersicht stammt danach aus dem Arbeitsspeicher. Den Tresor
   nach dem Speichern erneut mit `Store::load` öffnen und in einem isolierten
   Test die erwarteten Einträge samt Binärwert, Attributen und MIME-Typ prüfen.
   Zielpfad ist `$XDG_DATA_HOME/kryorbit/vault`, standardmäßig
   `~/.local/share/kryorbit/vault`. Immer unter demselben Benutzer prüfen.
   Anschließend „Meine Schlüssel“ nach Sperren und erneutem Start vergleichen.
5. **App-Zugriff separat testen.** Kopien haben anfangs keine App-Rechte.
   Unter „Bearbeiten“ den direkten Programmpfad oder die passende Portal-ID
   zuordnen. Der Schreibdienst braucht einen freien Namen `org.freedesktop.secrets`
   und eine ausdrückliche Freigabe. Automatische Lesefreigaben derselben App
   vorher widerrufen. Der [Portal-Standard](../packaging/portal/pinkstaros-portals.conf)
   bevorzugt bei installiertem GNOME-Backend weiterhin dieses Backend.

## Reproduktion ohne persönliche Daten

Der Test `system::isolated_keyring` erstellt, verändert und löscht einen
Testeintrag. **Nur auf einem privaten Bus mit Wegwerf-Schlüsselbund ausführen.**
Im Repository unter Debian mit installiertem GNOME Keyring und vorbereitetem
Rust-Build ausführen. Der Testmarker allein isoliert keine Sitzung.

```bash
set -eu
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
(
  tmp=$(mktemp -d)
  export HOME="$tmp"
  export XDG_RUNTIME_DIR="$HOME/run" XDG_DATA_HOME="$HOME/data"
  export XDG_CONFIG_HOME="$HOME/config" XDG_STATE_HOME="$HOME/state" XDG_CACHE_HOME="$HOME/cache"
  mkdir -m 700 "$XDG_RUNTIME_DIR"
  unset WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS ORBIT_SOCKET GNOME_KEYRING_CONTROL SSH_AUTH_SOCK
  dbus-run-session -- bash -eu <<'TEST'
export KRYORBIT_DISPOSABLE_BUS="$DBUS_SESSION_BUS_ADDRESS"
printf %s dummy-fixture | gnome-keyring-daemon --foreground --unlock --components=secrets --control-directory="$XDG_RUNTIME_DIR/test-ring" &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
sleep 1
kill -0 "$pid"
cargo test --locked -p kryorbit system::isolated_keyring -- --ignored --exact
TEST
)
```

**Bisher grün:** 1.922 Workspace-Tests. Separat geprüft wurden der Import eines
Testeintrags in einen In-Memory-Tresor, erneuter Import ohne Duplikat, Abbruch
bei veränderter Quelle, Schreiboperationen und Chrome mit leerem Profil über
zwei Dienststarts. Ein echter Flatpak-Durchlauf und der vollständige Weg von
der Import-Schaltfläche bis zur neu geöffneten Tresordatei fehlen.

**Abnahme vor der Umstellung:** Zuerst mehrere künstliche Einträge inklusive
Namenskollisionen, Binärdaten und Übergröße testen. Bei Abbruch müssen die
bisherigen Einträge unverändert bleiben. Bei Erfolg müssen Quellanzahl,
Kopien und bestätigte Duplikate zusammenpassen. Danach mit Zustimmung des
Nutzers den Bestand lokal vergleichen, die betroffenen Apps in einer getrennten
Sitzung prüfen und den Rückweg testen. Erst dann über die Abschaltung des
alten Dienstes entscheiden.
