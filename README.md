<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/branding/dunkel.png">
    <img src="docs/branding/hell.png" width="420" alt="PinkStar Operating System">
  </picture>
</p>

# Orbit DE

Orbit ist die Desktopumgebung von [PinkStarOS](https://github.com/MadeByMoritz/PinkStarOS). Vom Anmeldebildschirm über den Wayland-Compositor bis zur Leiste und den Systemprogrammen sind die Komponenten in Rust geschrieben. Orbit Kit liefert die gemeinsamen Bedienelemente für den Desktop und weitere Anwendungen.

[Version 1.1.5 herunterladen](https://github.com/MadeByMoritz/orbit/releases/tag/v1.1.5) · [Installation und Paketbau](docs/PACKAGING.md) · [Orbit Kit für eigene Programme](docs/THIRD-PARTY.md)

## Den Desktop einrichten

- **Bildschirme und Leiste.** Wähle die Skalierung der Programme und die Größe der Leiste getrennt. Ordne mehrere Bildschirme an und teste eine neue Anzeigeeinstellung mit Rücksetzfrist.
- **Tastatur und Touchpad.** Übernimm die Tastaturbelegung der Installation, weise einzelnen Tasten neue Funktionen zu oder deaktiviere sie. Für runde Touchpads lässt sich das Kreis-Scrolling anpassen.
- **Ton und Geräte.** Wähle Rückmeldungen für Lautstärke und Geräteereignisse. [Zenit](https://github.com/MadeByMoritz/Zenit) ergänzt die Einstellungen um Hardwareprofile, eine Paketvorschau und den Verlauf automatischer Treiberprüfungen.
- **Programme.** Orbit bringt unter anderem das Terminal Komet, Dateimanager, Systemmonitor, Rechner und Bildbetrachter mit. [DayBreak](https://github.com/MadeByMoritz/Daybreak) führt bei der ersten Anmeldung durch die Einrichtung.

## Debian 13 für amd64

Das [Release](https://github.com/MadeByMoritz/orbit/releases/tag/v1.1.5) enthält die einzelnen Debian-Pakete, das Gesamtarchiv und SHA256SUMS. Das Metapaket `orbit-desktop` verbindet die Komponenten. Für ein Upgrade die Pakete desselben Releases verwenden und vor der Installation die geplanten Änderungen an Desktop und Anmeldung prüfen.

Die persönlichen Einstellungen liegen standardmäßig in `~/.config/pinkstaros`. Eine Sicherung dieses Verzeichnisses vor einem Distributionswechsel erleichtert die Wiederherstellung.

## Entwicklung

Die Rust-Version ist in [rust-toolchain.toml](rust-toolchain.toml) festgelegt. Die [Paketdokumentation](docs/PACKAGING.md) beschreibt die Build-Umgebung und Installationstests.

```sh
cargo build --release --locked
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo deny check
```

[Architektur](docs/DESIGN.md) · [Widgets](docs/KIT.md) · [Übersetzungen](docs/I18N.md) · [Zenit-Anbindung](docs/ZENIT.md) · [Übergabe](docs/HANDOFF.md)

## Lizenz

[Moritz Open License 1.0](LICENSE) · [Mitwirkende und verwendete Projekte](CREDITS.md)

## Kryorbit

Orbit 1.1.7 ergänzt einen schreibbaren Sitzungsdienst für ausdrücklich freigegebene Apps und den [Import bestehender Schlüsselbunde](crates/kryorbit/README.md#umstieg-auf-kryorbit). Die Freigabe gilt für zwei Minuten oder bis zur Bildschirmsperre. Bestehende Dienste werden beim Update nicht abgeschaltet.

Orbit 1.1.6 verwaltet einzelne Sitzungsschlüssel und startet ausgewählte Apps ohne Passwortabfrage. Für freigegebene Kopien stellt Kryorbit einen eigenen, nur lesbaren Secret Service bereit. GNOME Keyring ist dafür keine Voraussetzung. [Einrichtung und Grenzen](crates/kryorbit/README.md#start-ohne-abfrage)

[Kryorbit](crates/kryorbit/README.md) verwaltet private Schlüssel und kann die Schlüsselbunde der Sitzung sperren und entsperren. Das eigene Debian-Paket `kryorbit` gehört ab Orbit 1.1.5 zum Desktop. Die lokale Zwei-Schritt-Prüfung schützt die Bedienung der App. Wer die Tresordatei und das Master-Passwort besitzt, kann sie offline entschlüsseln.
