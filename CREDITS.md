# Danksagungen

Der Desktop von PinkStarOS baut auf freier Software auf. Die folgenden Projekte
tragen ihn. Die vollständige Liste aller Abhängigkeiten mit Lizenztexten steht
in [THIRD-PARTY-LICENSES](THIRD-PARTY-LICENSES).

| Projekt | Lizenz | Einsatz |
|---|---|---|
| [Smithay](https://github.com/Smithay/smithay) | MIT | Bausteine des Compositors: Wayland-Protokolle, DRM/KMS, libinput, Renderer, Damage-Tracking |
| [calloop](https://github.com/Smithay/calloop) | MIT | Ereignisschleife |
| [wayland-rs](https://github.com/Smithay/wayland-rs) | MIT | Wayland-Protokollbindungen |
| [smithay-client-toolkit](https://github.com/Smithay/client-toolkit) | MIT | Wayland-Clients: Fenster, Layer-Shell, Popups und Zwischenablage im Kit |
| [drm-rs](https://github.com/Smithay/drm-rs), [gbm.rs](https://github.com/Smithay/gbm.rs), [input.rs](https://github.com/Smithay/input.rs) | MIT | DRM, GBM und libinput aus Rust |
| [xkbcommon-rs](https://github.com/rust-x-bindings/xkbcommon-rs) | MIT | Tastaturbelegungen |
| [tiny-skia](https://github.com/linebender/tiny-skia) | BSD-3-Clause | 2D-Zeichnen |
| [cosmic-text](https://github.com/pop-os/cosmic-text) | MIT OR Apache-2.0 | Textsatz |
| [swash](https://github.com/dfrg/swash), [skrifa](https://github.com/googlefonts/fontations), [harfrust](https://github.com/harfbuzz/harfrust) | MIT OR Apache-2.0 | Schriftrasterung und Shaping |
| [serde](https://github.com/serde-rs/serde), [toml](https://github.com/toml-rs/toml) | MIT OR Apache-2.0 | Config und IPC |
| [tracing](https://github.com/tokio-rs/tracing) | MIT | Logs |
| [image](https://github.com/image-rs/image), [png](https://github.com/image-rs/image-png), [zune-jpeg](https://github.com/etemesi254/zune-image) | MIT OR Apache-2.0 | Bilder lesen und schreiben |
| [xcursor-rs](https://github.com/esposm03/xcursor-rs) | MIT | Cursor-Themen |
| [zbus](https://github.com/z-galaxy/zbus), [zruntime](https://github.com/z-galaxy/zruntime) | MIT | D-Bus und dessen Laufzeit für die Systemdienste |
| [pulseaudio-rs](https://github.com/colinmarc/pulseaudio-rs) | MIT | PulseAudio-Protokoll für Lautstärke und Geräte |
| [futures-rs](https://github.com/rust-lang/futures-rs) | MIT OR Apache-2.0 | Async-Hilfen |
| [rustix](https://github.com/bytecodealliance/rustix) | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | Systemaufrufe |
| [zbus](https://github.com/z-galaxy/zbus) | MIT | D-Bus (Laufwerke über UDisks2; AccountsService, logind, systemd) |
| [libc](https://github.com/rust-lang/libc) | MIT OR Apache-2.0 | Benutzernamen und Ortszeit; PAM, Benutzerdatenbank, Rechteabgabe |
| [resvg](https://github.com/linebender/resvg), [image-webp](https://github.com/image-rs/image-webp), [gif](https://github.com/image-rs/image-gif) | Apache-2.0 OR MIT, MIT OR Apache-2.0 | Vorschaubilder (SVG, WebP, GIF) |
| [unicode-width](https://github.com/unicode-rs/unicode-width), [unicode-segmentation](https://github.com/unicode-rs/unicode-segmentation) | MIT OR Apache-2.0 | Zeichenbreiten und Graphem-Cluster im Terminal |
| [zeroize](https://github.com/RustCrypto/utils) | Apache-2.0 OR MIT | Passwörter im Speicher löschen |
| [jpeg-decoder](https://github.com/image-rs/jpeg-decoder), [image-tiff](https://github.com/image-rs/image-tiff) | MIT OR Apache-2.0, MIT | Bildbetrachter: verkleinertes JPEG-Dekodieren, TIFF |
| [num-bigint](https://github.com/rust-num/num-bigint), [num-integer](https://github.com/rust-num/num-integer), [num-traits](https://github.com/rust-num/num-traits) | MIT OR Apache-2.0 | Große Ganzzahlen für die exakte Arithmetik des Rechners und den Schlüsselaustausch in Kryorbit |
| [libsodium](https://github.com/jedisct1/libsodium) | ISC | Verschlüsselung in Kryorbit (Systembibliothek) |
| [aes](https://github.com/RustCrypto/block-ciphers) | MIT OR Apache-2.0 | Transport des Secret Service in Kryorbit |

Die Städte und ihre Zeitzonen in `crates/orbit-timezone/data/towns.bin` stammen
aus [GeoNames](https://www.geonames.org/) (CC BY 4.0), gekürzt auf Ort und Zone.

Die Emoji mit ihren deutschen und englischen Namen und Suchwörtern in
`crates/orbit-emoji/data/emoji.tsv` stammen aus `emoji-test.txt` (Unicode
Emoji 16.0) und den Annotationen von [CLDR](https://cldr.unicode.org/) 47,
beide vom Unicode-Konsortium unter der Unicode License v3 (Copyright © 1991–2025
Unicode, Inc.), gekürzt auf Zeichen, Gruppe, Namen und Wörter. Gezeichnet
werden sie mit der Schrift Noto Color Emoji aus Debian (SIL OFL 1.1), die nicht
Teil dieses Repos ist.

Zur Orientierung beim Aufbau des Compositors dienten der Beispiel-Compositor
Anvil und das Tutorial Smallvil aus dem Smithay-Repo sowie die Compositoren
niri und cosmic-comp. Code wurde daraus nicht übernommen.

Laufzeit-Bibliotheken des Systems: libinput (MIT), libseat (MIT), libxkbcommon
(MIT), Mesa (MIT), pixman (MIT), libudev aus systemd (LGPL-2.1, dynamisch
gelinkt über die Systembibliothek), Linux-PAM (BSD-3-Clause oder GPL, dynamisch
gelinkt über `libpam.so.0`).

Die Schriften Moritz Beat, Moritz Pulse und Moritz Code stehen wie dieses
Projekt unter der Moritz Open License 1.0.

## Menschen und Begleiter

- **Moritz Eckhard Nickel**: Idee, Gestaltung, Entscheidungen und alle Tests
  am echten Gerät
- **Trabant**: KI-Partner beim Programmieren. Ein Trabant ist ein Begleiter auf
  einer Umlaufbahn.
