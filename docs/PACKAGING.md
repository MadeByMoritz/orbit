<!-- SPDX-License-Identifier: LicenseRef-MOL-1.0 -->
# Paketierung für Debian 13 „trixie“

Der Desktop wird als Satz von `.deb`-Paketen für Debian 13 (amd64) gebaut:
ein Paket pro Komponente plus das Metapaket `orbit-desktop`. Gebaut und
getestet wird in Debian-13-Containern (incus), nicht auf dem
Entwicklungsrechner (Ubuntu 24.04), weil dessen Bibliotheken andere Versionen
haben.

Bis Dezember 2026 hießen die Pakete `pinkstaros-*`. Die neuen ersetzen sie
beim Installieren (`Conflicts` und `Replaces`). Umbenannt sind nur die Pakete:
Programme, Desktop-Dateien, `/etc/pinkstaros` und `~/.config/pinkstaros`
heißen weiter so, damit Einstellungen und Zuordnungen erhalten bleiben.

## Kurzfassung

    dev/deb/build.sh                     # Container, Prüfungen, Pakete -> dist/deb/
    dev/deb/build.sh package             # nur Pakete
    dev/deb/test-install.sh dist/deb-n dist/deb   # Installationstest N und Upgrade N -> N+1

| Skript | Zweck |
|---|---|
| `dev/deb/build.sh` | Auf dem Host. Legt den Container `orbit-trixie` (`images:debian/13`) an, bindet das Repo schreibgeschützt unter `/src` ein, kopiert es nach `/build/src` und ruft dort `inside.sh` auf. Schritte `setup`, `check`, `package`, `shell`. Ändert nichts am Host (incus muss mit Speicherpool und verwalteter Bridge eingerichtet sein) |
| `dev/deb/inside.sh` | In Debian 13 (Container oder CI). `deps` (apt, Build-Abhängigkeiten aus `control/00-source`), `toolchain` (rustup mit `rust-toolchain.toml`, cargo-deny 0.22.3 mit Prüfsumme, cargo-about 0.9.3), `fetch`, `check` (fmt, Release-Build, Tests, Clippy, cargo-deny), `package` (debian/ erzeugen, `dpkg-buildpackage -b`, lintian) |
| `dev/deb/gen-debian.sh` | Erzeugt `debian/` aus `packaging/deb/` (siehe unten) |
| `dev/deb/test-install.sh` | Frischer Container `orbit-trixie-test`: Installation, Prüfungen, Entfernen, Upgrade. Ergebnis in `dist/deb-test/` |
| `.github/workflows/packages.yml` | CI-Job im Container `debian:trixie`: `inside.sh deps toolchain fetch package`, lädt Pakete, `lintian.txt` und `missing-packages.txt` als Artefakt hoch |

Parallelität: `JOBS` (Standard 3). Version: `ORBIT_DEB_VERSION`
(Standard die Workspace-Version), Datum des Changelog-Eintrags:
`ORBIT_DEB_DATE`.

## Werkzeugwahl

Gewählt ist ein klassisches `debian/`-Verzeichnis mit debhelper (Compat 13,
`dh`), in dem `debian/rules` cargo aufruft. Nicht gewählt: `cargo-deb`.

- Mehrere Binärpakete aus einem Workspace: `dh` baut alle Pakete aus einem
  Quellpaket in einem Lauf, `cargo-deb` baut ein Paket pro Crate und kennt
  keine Architektur-`all`-Pakete für Themen, Schriften und Hintergründe.
- Policy: debhelper erzeugt die Maintainer-Skripte für systemd-Units
  (`dh_installsystemd`), sysusers, tmpfiles, PAM, Icon-Cache, GSettings,
  Conffiles, Manpages, Kompression und Doku genauso wie bei Debian-Paketen;
  Abhängigkeiten kommen über `dpkg-shlibdeps` (`${shlibs:Depends}`).
  `cargo-deb` müsste das alles nachbauen oder per Hand mitgegeben bekommen.
- lintian: Das Ergebnis ist mit `--pedantic` ohne Befund (siehe unten).
- Debians eigenes `dh-cargo` scheidet aus: es baut mit dem rustc aus Debian
  (trixie: 1.85) und erwartet alle Crates als Debian-Pakete; der Workspace
  braucht Rust 1.100 und Crates, die es in Debian nicht gibt.

Die Rust-Toolchain kommt deshalb aus rustup (Version aus
`rust-toolchain.toml`) und steht nicht in `Build-Depends`.

## Datengetriebene Paketdefinition

`packaging/deb/` enthält nur Daten; `dev/deb/gen-debian.sh` setzt daraus
`debian/` im Bauverzeichnis zusammen (im Repo liegt kein `debian/`):

| Pfad | Inhalt |
|---|---|
| `control/00-source` | Quell-Abschnitt mit `Build-Depends` |
| `control/NN-<name>` | ein Binärpaket; die Kommentarzeile `# requires: bin:<cargo-Binary> path:<Repo-Pfad>` nennt, was existieren muss |
| `control/90-desktop` | Metapaket; `@OWN_PACKAGES@` wird durch alle gebauten Pakete ersetzt |
| `debian/` | debhelper-Dateien (`rules`, `copyright`, `*.install`, Maintainer-Skripte, lintian-Overrides) |
| `copy-map` | Dateien anderer Bereiche (`packaging/login/...`), die unter debhelper-Namen kopiert und nie verändert werden |
| `files/`, `man/` | Session-Datei, Cursor-Thema, Voreinstellungen, Manpages |

Ein Paket, dessen Binary (laut `cargo metadata`) oder Pfad fehlt, wird nicht
gebaut und in `missing-packages.txt` als „noch nicht vorhanden“ geführt; es
gibt keine leeren Pakete. Ein Workspace-Binary ohne Paket wird dort ebenfalls
gemeldet (`dh_missing --list-missing`, kein Abbruch). Für eine neue App reicht
das Binary im Workspace, wenn sein Name mit der Tabelle unten übereinstimmt;
sonst `control/4x-<name>` und `debian/orbit-<name>.install` anpassen.
Zeilen `# optional: <Glob> <Zielordner>` im Abschnitt nehmen Dateien auf,
sobald es sie gibt, etwa `packaging/<app>/pinkstaros-*.desktop` nach
`usr/share/applications/` oder D-Bus-Dienste der Shell. Jedes Programm in
`/usr/bin` braucht eine Manpage in `packaging/deb/man/` (lintian).

## Pakete

| Paket | Inhalt | Bedingung |
|---|---|---|
| `orbit-compositor` | `orbit-comp`, `orbitctl`, Manpages | `bin:orbit-comp bin:orbitctl` |
| `orbit-login` | `/usr/sbin/orbit-greeterd`, `orbit-greeter-cli`, `orbit-auth`, PAM, Unit, sysusers, tmpfiles, `/etc/pinkstaros/greeter.toml` | `bin:orbit-greeterd bin:orbit-greeter-cli bin:orbit-auth path:packaging/login` |
| `orbit-theme-icons` | `/usr/share/icons/PinkStarOS` (aus `xtask-assets icons`), Avatare in `/usr/share/pinkstaros/avatars` | `bin:xtask-assets path:assets/icons` |
| `orbit-theme-cursors` | `/usr/share/icons/PinkStarOS/cursors`, `cursor.theme`, Alternative `x-cursor-theme` (Priorität 30) samt Verzeichnis `/usr/share/icons/default` für deren Link | `bin:xtask-assets path:assets/cursors` |
| `orbit-backgrounds` | `/usr/share/backgrounds/pinkstaros/*.jpg` | `path:assets/backgrounds` |
| `orbit-fonts` | `/usr/share/fonts/truetype/pinkstaros/*.ttf`, Moritz Groove in `/usr/share/fonts/opentype/pinkstaros/*.otf`, fontconfig-Regel | `path:assets/fonts` |
| `orbit-portal` | `/usr/libexec/orbit-portal`, `.portal`, `pinkstaros-portals.conf`, D-Bus-Aktivierung, systemd-User-Unit (aus `packaging/portal`) | `bin:orbit-portal path:packaging/portal` |
| `orbit-theme-gtk-qt` | GTK-3-/GTK-4-/Kvantum-Themen (`xtask-assets themes`), `/etc/xdg`-Einstellungen, GSettings-Override (Liste aus `packaging/themes/install.list`) | `bin:xtask-assets path:packaging/themes/install.list` |
| `orbit-defaults` | DNS, Zeit, Standard-Cursor | `path:assets/cursors` |
| `orbit-desktop` | Metapaket | immer |
| `orbit-session` | `orbit-session`, `/usr/share/wayland-sessions/pinkstaros.desktop`, `/etc/xdg/pinkstaros/session.toml` | `bin:orbit-session path:packaging/session` |
| `orbit-netd` | `/usr/libexec/orbit-netd`, D-Bus-Aktivierung und -Regeln, polkit-Aktionen, Unit (aus `packaging/netd`); zieht `systemd-resolved` nach. Dazu `/usr/libexec/orbit-clock-rescue` mit `orbit-clock-rescue.service`, dem aktivierten `orbit-clock-rescue.timer` (einmal 45 s nach dem Start) und dem Auslöser `/usr/lib/NetworkManager/dispatcher.d/90-orbit-clock-rescue`: stellt eine Uhr, die hinter den Zertifikaten aller Nameserver liegt, auf den Beginn des jüngsten Zertifikats vor (siehe `crates/orbit-clock`) | `bin:orbit-netd bin:orbit-clock-rescue path:packaging/netd` |
| `orbit-polkit-agent` | `orbit-polkit-agent` | `bin:orbit-polkit-agent` |
| `orbit-files` | `orbit-files`, `pinkstaros-files.desktop`, `pinkstaros-mimeapps.list` (aus `packaging/files`) | `bin:orbit-files` |
| `orbit-settings` | `orbit-settings`, Helfer `orbit-admin` für Änderungen mit Administratorrechten | `bin:orbit-settings`, `bin:orbit-admin` |
| `orbit-shell` | `orbit-panel`, `orbit-notifyd`, Bildschirmtastatur `orbit-osk` | `bin:orbit-panel bin:orbit-notifyd bin:orbit-osk` |
| `orbit-komet`, `-sysmon`, `-viewer`, `-calc`, `-lock` | je ein Programm | `bin:komet`, `orbit-sysmon`, `orbit-imageview`, `orbit-calc`, `orbit-lock` |
| `orbit-starsnip` | `starsnip`, `pinkstaros-starsnip.desktop` (aus `packaging/starsnip`) | `bin:starsnip` |

Die Session-Datei kommt aus `orbit-session` und startet
`orbit-session`. `orbit-lock` bringt `/etc/pam.d/orbit-lock` mit.

### Anmeldedienst

`orbit-login` braucht AccountsService (Kontenliste) und
`orbit-session`. Es legt per `systemd-sysusers` den Benutzer
`orbit-greeter` an und per `systemd-tmpfiles` `/var/lib/orbit-greeter`.
Die Unit wird installiert, aber nicht aktiviert (`dh_installsystemd
--no-enable`); `deb-systemd-invoke` startet keine deaktivierte Unit. Ein
Upgrade stoppt den Dienst nicht (`--no-stop-on-upgrade`), weil damit alle
daraus gestarteten Sitzungen endeten; Entfernen stoppt ihn. Einschalten ist
ein bewusster Schritt (`/usr/share/doc/orbit-login/README.Debian`):

    sudo systemctl enable --now orbit-greeterd.service

Benutzer und `/var/lib/orbit-greeter` bleiben nach `purge` (Debian legt
Systembenutzer nie automatisch wieder ab).

### Metapaket

`Depends`: alle gebauten `orbit-*` (`>= ${source:Version}`) und die
Debian-Dienste, die der Desktop über D-Bus anspricht: `network-manager`,
`bluez`, `pipewire`, `pipewire-pulse`, `wireplumber`, `upower`,
`power-profiles-daemon`, `udisks2`, `accountsservice`, `polkitd`, `pkexec`
(in trixie ein eigenes Paket), `xdg-desktop-portal`, `xwayland`,
`dbus-user-session`, `libpam-systemd`, `xdg-user-dirs`, `shared-mime-info`,
`hicolor-icon-theme`, `fontconfig`, `chrony`.
`orbit-komet` stellt sich als `x-terminal-emulator` ein.
Beim Einrichten trägt es mit `/usr/share/orbit/komet/install-su.sh` eine Zeile in
`/etc/bash.bashrc` ein (Sicherung der ersten Fassung: `/etc/bash.bashrc.before-orbit-komet`),
die `/usr/share/orbit/komet/su.bash` lädt: Eine Bash, die aus der Shell von Komet heraus
gestartet wird (`su`, `sudo`, `bash`), behält dessen Prompt. Beim Entfernen des Pakets
verschwindet die Zeile wieder. `/etc/bash.bashrc` gehört dem Paket `bash`; ändert Debian
die Datei einmal, fragt dpkg beim Update von `bash`, welche Fassung bleiben soll.

`Recommends`: `bluez-obexd`, `iio-sensor-proxy`, `libspa-0.2-bluetooth`,
`pipewire-alsa`, `rtkit`, `switcheroo-control`, `systemd-resolved`,
`xdg-desktop-portal-gtk` (Rückfall für Portale, die `orbit-portal` nicht anbietet),
`xdg-utils`. Alle Namen sind per `apt-cache policy` in trixie geprüft.

Seat: `seatd` ist nicht nötig. `libseat1` (0.9.1) hängt von `seatd | logind`
ab und ist mit dem logind-Backend gebaut; unter systemd übernimmt logind.

Der Compositor öffnet `libEGL.so.1` per `dlopen` (Smithay), `dpkg-shlibdeps`
sieht das nicht; `libegl1` steht deshalb von Hand in `Depends` (zieht
`libegl-mesa0` und Mesa nach).

### Voreinstellungen (`orbit-defaults`)

Alles als Drop-in, überschreibbar:

| Datei | Wirkung | Überschreiben |
|---|---|---|
| `/usr/lib/systemd/resolved.conf.d/50-pinkstaros-dns.conf` | DNS over TLS (`DNSOverTLS=yes`, `Domains=~.`) über `85.121.53.68`/`2a06:a880:4:85c0::1` `#1.dns.frankfurt.moritzlabs.de` und `46.34.3.46`/`2a12:bec4:1821:13::a` `#2.dns.amsterdam.moritzlabs.de` | gleichnamige Datei in `/etc/systemd/resolved.conf.d/` (leer oder Link auf `/dev/null` schaltet ab) |
| `/etc/chrony/sources.d/pinkstaros.sources` (Conffile) | `server 2.ntp.moritzlabs.de iburst`, `server nts.moritzlabs.de iburst nts` (derselbe Rechner wie `1.ntp.moritzlabs.de`; chrony nutzt eine Adresse nur einmal, eine eigene Zeile für `1.ntp` nähme der NTS-Quelle die IPv4-Adresse) | Datei ändern oder löschen, `chronyc reload sources` |
| `/etc/chrony/conf.d/pinkstaros.conf` (Conffile) | `nocerttimecheck 1`: beim ersten Stellen der Uhr nach einem Start prüft chrony die Daten des NTS-Zertifikats nicht (Kette und Name schon), damit ein Rechner ohne brauchbare Uhr die Zeit überhaupt bekommt | Datei ändern oder löschen, `systemctl restart chrony` |
| Alternative `x-cursor-theme` → `/usr/share/pinkstaros/defaults/cursor.theme` (Priorität 95, über Adwaita mit 90) | Standard-Cursor PinkStarOS | `update-alternatives --config x-cursor-theme` |

Kvantum: In trixie ist `qt-style-kvantum` (1.1.4-3) das eigentliche Paket
und enthält den Stil für Qt 5 und Qt 6; `qt5-style-kvantum` und
`qt6-style-kvantum` sind nur Übergangspakete, die darauf verweisen.
`orbit-theme-gtk-qt` hängt deshalb von `qt-style-kvantum`,
`qt5-gtk-platformtheme` und `qt6-gtk-platformtheme` ab.

Die GSettings-Voreinstellungen (GTK-, Icon- und Cursor-Thema, Schriften,
dunkles Farbschema) liefert `orbit-theme-gtk-qt` mit
`90_pinkstaros-theme.gschema.override` aus `packaging/themes`; eine zweite
Override-Datei mit denselben Schlüsseln gibt es nicht.

Die DNS-Adressen sind per A/AAAA-Abfrage ermittelt, gleich bei den
autoritativen Nameservern (Cloudflare) und bei zwei öffentlichen Resolvern;
für IPv4 ist das Zertifikat auf Port 853 gegen den Hostnamen geprüft (beide
Zertifikate nennen zusätzlich `dns.moritzlabs.de`). IPv6 konnte vom
Testrechner aus nicht erreicht werden. `DNSOverTLS=yes` heißt: ohne
erreichbaren Server auf Port 853 (etwa hinter einem Captive Portal) gibt es
keine Namensauflösung; dann per Drop-in `DNSOverTLS=opportunistic`.
`systemd-resolved` ist nur empfohlen, weil es `/etc/resolv.conf` übernimmt.

Die fontconfig-Regel aus `assets/fonts/60-moritz-fonts.conf` wird als
`55-moritz-fonts.conf` installiert: unter Nummer 60 käme Debians
`60-latin.conf` zuerst und `fc-match sans-serif` bliebe DejaVu.

## Lizenzen im Paket

`debian/copyright` ist DEP-5: alles unter `License: MOL-1.0` mit dem
vollständigen Text aus `LICENSE` (der Generator bricht ab, wenn beide
auseinanderlaufen). Jedes Binärpaket enthält in `/usr/share/doc/<paket>/`
`THIRD-PARTY-LICENSES.gz` und `CREDITS.md`. `THIRD-PARTY-LICENSES` wird bei
jedem Build mit `cargo about generate --locked --offline --fail` aus
`Cargo.lock` neu erzeugt; der Build meldet, ob die Datei im Repo noch passt
(Stand 15.12.2026: passt, byte-gleich).

## Netzzugriff beim Bauen

`inside.sh fetch` lädt einmal alle Crates laut `Cargo.lock`
(`cargo fetch --locked`); `debian/rules` baut danach mit
`--locked --offline` und holt nichts. Ausnahme in `fetch`: Smithay ist eine
Git-Abhängigkeit (`github.com/Smithay/smithay`, fester Commit `66ded2f`, in
`deny.toml` erlaubt), kommt also nicht von crates.io.

Vollständig offline (etwa für einen Build-Server ohne Netz):

    cargo vendor --locked vendor > .cargo/config.toml

im Bauverzeichnis (398 MB); die erzeugte Konfiguration leitet crates.io und
das Smithay-Repo auf `vendor/` um. Geprüft mit leerem `CARGO_HOME`:
`cargo metadata`, `cargo build` und `cargo about` laufen ohne Netz. Eine
Lücke bleibt: Aus dem vendorten Git-Crate Smithay findet cargo-about keinen
Lizenztext, `THIRD-PARTY-LICENSES` verliert dann den Eintrag „smithay 0.7.0
(MIT)“ (der Build warnt über den Vergleich mit der Repo-Datei). Abhilfe: in
`about.toml` eine `[smithay.clarify]`-Angabe mit Lizenzdatei, oder im
Offline-Fall die Repo-Datei installieren. Die Toolchain (rustup) und
cargo-deny/cargo-about müssen vorab im Image liegen.

## lintian

`lintian --pedantic --info` über alle Pakete: keine Fehler, Warnungen,
Infos oder pedantischen Befunde. Drei Infos sind mit Begründung überschrieben
(`debian/*.lintian-overrides`):

- `hardening-no-fortify-functions` (Compositor, Login, Portal): Rust erzeugt keine
  `*_chk`-Varianten der glibc-Funktionen; relro/now/PIE sind gesetzt
  (`RUSTFLAGS` aus `dpkg-buildflags`).
- `font-in-non-font-package` (`orbit-fonts`): der Name folgt dem
  Schema `orbit-*` statt `fonts-*`; das Paket liegt in Section `fonts`.
- `package-contains-empty-directory` (`orbit-theme-cursors`): `update-alternatives`
  legt `/usr/share/icons/default` nicht selbst an. Ohne das Verzeichnis scheitert
  die Installation auf einem System ohne `adwaita-icon-theme`.

Kein `-dbgsym`: Das Release-Profil entfernt die Debug-Infos schon
(`strip = "debuginfo"`).

## Bauen gegen Debian 13: Ergebnis

Am 15.12.2026 (Stand `origin/main` e561210) im Container:

| Schritt | Ergebnis |
|---|---|
| `cargo fmt --check` | ok |
| `cargo build --release --workspace --locked` | ok, ohne Anpassung; `clang` ist nicht nötig |
| `cargo clippy --workspace --all-targets -- -D warnings` | ok |
| `cargo deny check` | ok |
| `cargo test --workspace --no-fail-fast` | Stand e561210: 526 von 527 (ein zeitabhängiger Test, auch auf Ubuntu 24.04); Stand b162aa6 mit den neuen Crates: 820 von 820 |

Die damals unregelmäßig fehlschlagenden Tests (`power_follows_services`,
zwei in `orbit-greeterd/tests/cli.rs`) hatten Ursachen im Programm und sind
seit 1.0.1 behoben. Geprüft am 17.12.2026 auf dem Laptop (Debian 13):
`tests/cli.rs` 60-mal hintereinander unter voller Last ohne Fehler, vorher
fiel etwa jeder zwanzigste Lauf aus.

Alle Programme und Dienste antworten auf `--help` und `--version` als erstes
Argument auf stdout mit Status 0 (`orbit-cli`); falsche Argumente gehen auf
stderr mit Status ungleich 0. `xtask-assets` arbeitet im Repo um das aktuelle
Verzeichnis oder in dem von `--root`. Die Manpages in `packaging/deb/man/`
sind von Hand geschrieben.

## Systembibliotheken in Debian 13

Stand 15.12.2026 (trixie mit Sicherheitsupdates), zum Vergleich Ubuntu 24.04
des Entwicklungsrechners:

| Bibliothek | Debian 13 | Ubuntu 24.04 |
|---|---|---|
| libinput (`libinput10`, `-dev`) | 1.28.1-1+deb13u1 | 1.25.0-1ubuntu3.7 |
| libseat (`libseat1`, `-dev`) | 0.9.1-1 | 0.8.0-1 |
| libdrm (`libdrm2`, `-dev`) | 2.4.124-2 | 2.4.125-1ubuntu0.1~24.04.2 |
| Mesa (`libgbm1`, `libegl-mesa0`, `mesa-libgallium`) | 25.0.7-2+deb13u1 | 25.2.8-0ubuntu0.24.04.5 |
| libglvnd (`libegl1`, `libegl-dev`, `libgles-dev`) | 1.7.0-1+b2 | |
| libxkbcommon (`libxkbcommon0`, `-dev`) | 1.7.0-2 | 1.6.0-1build1 |
| PAM (`libpam0g`, `-dev`) | 1.7.0-5 | 1.5.3-5ubuntu5.7 |
| pixman (`libpixman-1-0`, `-dev`) | 0.44.0-3 | 0.42.2-1build1 |
| libdisplay-info | 0.2.0-2 (nicht benutzt) | 0.1.1-2build1 |
| systemd (`libudev1`, `libsystemd0`) | 257.13-1~deb13u1 | 255.4-1ubuntu8.19 |
| wayland (`libwayland-dev`) | 1.23.1-3 | 1.22.0-2.1build1 |
| glibc | 2.41-12+deb13u6 | 2.39-0ubuntu8.13 |
| gcc / pkgconf / debhelper / lintian | 14.2.0 / 1.8.1-4 / 13.24.2 / 2.122.0+deb13u1 | |

Die Rust-Bindungen (`input` 0.10 mit `input-sys` 1.19, `libseat` 0.2.4,
`drm` 0.14.1, `gbm` 0.18, `xkbcommon` 0.9, `pixman` 0.2.1, `udev` 0.9.3)
bauen gegen diese Versionen ohne Feature-Änderung. Die Binaries brauchen
laut `dpkg-shlibdeps` mindestens libc6 2.39, libinput10 1.19.1, libseat1
0.5.0, libgbm1 21.3, libxkbcommon0 0.5.0 und libpam0g 1.4.0.

## Installationstest

`dev/deb/test-install.sh` (frischer Container, apt löst alle Abhängigkeiten
aus Debian) prüft: Dateien an ihren Orten, Conffiles, Benutzer und
Verzeichnis des Greeters, Dienst nicht aktiviert und kein
`display-manager.service`, Manpages, Lizenzdateien in jedem Paket,
`--help` der Programme, Greeter-Testmodus mit `orbit-greeter-cli`, ein
Headless-Bild des Compositors mit Pixman (`dist/deb-test/headless.png`),
Hintergründe und Cursor-Thema im Compositor-Log, `orbitctl state` über
IPC, `x-cursor-theme`, Icon-Cache, GSettings, `fc-list`/`fc-match`,
DNS over TLS über systemd-resolved, Zeit über chrony und NTS, `remove`,
`purge` mit Restliste, und das Upgrade N → N+1 mit geänderter Conffile.

chronyd kann in einem unprivilegierten Container die Uhr nicht stellen und
startet dort nicht; geprüft wird mit `chronyd -Q` (nur messen) einmal mit den
Quellen des Pakets und einmal nur mit der NTS-Zeile.

Ergebnis am 15.12.2026 (Stand b162aa6): alle 48 Prüfungen bestanden. Nach `purge` bleiben nur
der Benutzer `orbit-greeter` mit `/var/lib/orbit-greeter` und die
Testdateien des Testbenutzers.

| Paket | .deb | installiert |
|---|---|---|
| `orbit-compositor` (amd64) | 3,3 MiB | 11,6 MiB |
| `orbit-login` (amd64) | 1,1 MiB | 4,1 MiB |
| `orbit-portal` (amd64) | 1,0 MiB | 3,2 MiB |
| `orbit-theme-gtk-qt` | 64 KiB | 0,8 MiB |
| `orbit-theme-icons` | 17,4 MiB | 32,6 MiB |
| `orbit-theme-cursors` | 0,3 MiB | 4,6 MiB |
| `orbit-backgrounds` | 23,3 MiB | 28,9 MiB |
| `orbit-fonts` | 0,2 MiB | 0,9 MiB |
| `orbit-defaults` | 25 KiB | 56 KiB |
| `orbit-desktop` | 24 KiB | 41 KiB |

Ein frisches Debian 13 mit `orbit-desktop` samt Empfehlungen belegt
1,25 GiB (alle installierten Pakete im Container).
