# Drittprogramme für Orbit DE 1.1.4

Für den Einstieg entscheidet der Ort, an dem die Oberfläche läuft. Ein Programm mit eigenem Fenster bindet Orbit Kit ein. Ein Dienst wie Zenit liefert Daten und Aktionen an eine Seite in Orbit Settings. Wer nur eine bestehende Einstellung zeigen will, kann direkt deren Seite öffnen.

| Aufgabe | Benötigte Komponenten | Beispiel |
|---|---|---|
| Bestehende Seite öffnen | Debian-Paket orbit-settings | `orbit-settings zenit`, `orbit-settings display.scale`, `orbit-settings leiste` |
| Eigenes Wayland-Fenster | orbit-kit mit Wayland, orbit-look, orbit-i18n | Daybreak mit nativen Schaltflächen, Auswahllisten und Schaltern |
| Gemeinsame Einstellungen ändern | Rust-Crate orbit-settings | Höhe der Leiste ändern und fremde Werte erhalten |
| Neue Seite in Orbit Settings | orbit-settings-app im Orbit-Repository und ein Backend mit stabilem Vertrag | Zenit liefert einen Bericht, Orbit zeichnet die Oberfläche |
| Weitere Systemfunktionen | Nach Bedarf orbit-xdg für Verzeichnisse, orbit-system für Systemdienste oder orbit-ipc für den Compositor | Vorher prüfen, ob eine vorhandene Einstellungsseite genügt |

## Ein eigenes Fenster bauen

Die Orbit-Crates kommen aus demselben Git-Stand. Das installierte Programm orbit-settings liefert keine Rust-Quellen. Der folgende Ausschnitt gehört unter `[dependencies]` in Cargo.toml. Für den geprüften Stand wurde Rust 1.100.1 verwendet.

```toml
orbit-kit = { git = "https://github.com/MadeByMoritz/orbit.git", rev = "e50044711cd62841f06d79b721a664e6a6abd5ca" }
orbit-look = { git = "https://github.com/MadeByMoritz/orbit.git", rev = "e50044711cd62841f06d79b721a664e6a6abd5ca" }
orbit-settings = { git = "https://github.com/MadeByMoritz/orbit.git", rev = "e50044711cd62841f06d79b721a664e6a6abd5ca" }
orbit-i18n = { git = "https://github.com/MadeByMoritz/orbit.git", rev = "e50044711cd62841f06d79b721a664e6a6abd5ca" }
```

1. Cargo.lock und rust-toolchain.toml einchecken. Vor einer Aktualisierung alle Orbit-Abhängigkeiten gemeinsam prüfen. Die Lizenzbedingungen stehen im jeweiligen Repository.
2. In `wayland::run` mit `orbit_look::follow(rt, |theme| theme)?` die Darstellung übernehmen. Über `WindowDesc::toplevel` ein Fenster öffnen. Die App-ID sollte zum Namen der Desktop-Datei passen. Größen in logischen Pixeln angeben. Die Skalierung der Leiste gilt nur für die Leiste.
3. Den englischen TOML-Katalog über `orbit_i18n::add_catalog` registrieren und mit `orbit_settings::language::apply` die Sprache laden. Deutsche Quelltexte mit `tr` übersetzen. Bei Sprachwechsel sichtbare Texte aktualisieren. Übersetzungen mit `orbit_i18n::check::assert_complete` testen.
4. Über `rt.on_action` auf Widget-ID und Aktion reagieren. Langsame Hardwareabfragen außerhalb der UI ausführen. Fehler sichtbar machen. Bei kleinen Fenstern Inhalt scrollbar halten und die Navigation erreichbar lassen.

## Einstellungen ohne Datenverlust

Orbit liest desktop.toml, input.toml und background.toml aus `$XDG_CONFIG_HOME/pinkstaros` beziehungsweise `~/.config/pinkstaros`. Eigene Fortschrittsdaten gehören in ein eigenes Verzeichnis unter XDG_STATE_HOME. Paketupdates dürfen Benutzerdateien nicht ersetzen.

```rust
use orbit_settings::{DesktopSettings, Store};

fn panel_height(height: u32) -> std::io::Result<()> {
    Store::from_env().update::<DesktopSettings>(|desktop| {
        desktop.panel.height = height.clamp(24, 64);
    })?;
    Ok(())
}
```

Für die Leiste entsprechen 36 logische Pixel 100 % und 48 Pixel rund 133 %. Zuerst über `load::<DesktopSettings>()` den aktuellen Wert und Warnungen lesen. Nur die vom Nutzer gewählte Eigenschaft mit `update` ändern. Über `Store::watch`, `rt.add_fd` und `dispatch` externe Änderungen erkennen. Bei einem Fehler den tatsächlichen Wert erneut anzeigen.

Bildschirme über `orbit-settings display.arrangement` oder `display.mode` konfigurieren lassen. So bleiben Bestätigung und zeitgesteuerte Rücknahme bei Orbit. Ziele aus [catalog.rs](https://github.com/MadeByMoritz/orbit/blob/v1.1.4/crates/orbit-settings-app/src/catalog.rs) als feste Argumente ohne Shell übergeben.

## Zenit als Beispiel für einen Systemdienst

- Zenit 1.3.0 stellt mit `zenit manage plan` einen lokalen Bericht im Format `zenit-manager-v1` bereit. Die Oberfläche läuft als normaler Benutzer. Unbekannte Formate, fehlende Programme, Zeitüberschreitungen und unvollständige Antworten brauchen einen sichtbaren Fehlerzustand.
- Für eine neue Integration im Orbit-Repository Kategorie, Suchbegriffe, Übersetzungen, Seite und Backend ergänzen. Das externe Programm behält die Hardwarelogik. Eine neue Kategorie erfordert ein aktualisiertes orbit-settings-Paket.
- Administrative Aktionen über einen festen Helfer und Polkit autorisieren. Nur bekannte Aktionen zulassen. Der Helfer ermittelt die zulässigen Pakete selbst. Passwörter bleiben im Systemdialog. Firmware- und BIOS-Aktionen gesondert bestätigen.
- Zenit ist nur für seine eigenen Funktionen erforderlich. Eine Anwendung, die lediglich die Zenit-Seite öffnet, kann es als optionale Abhängigkeit behandeln.

## Übergabe und Prüfung

`cargo fetch --locked` lädt Abhängigkeiten vorab. Danach lokal `cargo fmt --check`, `cargo test --locked --offline`, `cargo clippy --locked --offline --all-targets -- -D warnings` und `cargo build --release --locked --offline` ausführen. Mit getrennten HOME- und XDG-Verzeichnissen testen. Dabei Deutsch und Englisch, Tastaturbedienung, große Schrift, fehlende Dienste, parallele Änderungen, Abbrechen und Wiederöffnen prüfen. Paketabhängigkeiten mit ldd und einer simulierten APT-Installation über den absoluten Paketpfad kontrollieren.

[Orbit Kit](https://github.com/MadeByMoritz/orbit/blob/v1.1.4/docs/KIT.md) · [Sprachen](https://github.com/MadeByMoritz/orbit/blob/v1.1.4/docs/I18N.md) · [Zenit-Integration](https://github.com/MadeByMoritz/orbit/blob/v1.1.4/docs/ZENIT.md) · [Debian-Pakete](https://github.com/MadeByMoritz/orbit/blob/v1.1.4/docs/PACKAGING.md)
