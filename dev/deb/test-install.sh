#!/bin/sh
# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Installation test of the PinkStarOS packages in a fresh Debian 13 container.
#
#   dev/deb/test-install.sh <debs of version N> [<debs of version N+1>]
#
# Recreates the container orbit-trixie-test (images:debian/13), installs
# every .deb of the first directory with apt (dependencies from Debian),
# checks files, programs, a headless frame of the compositor (Pixman),
# themes, fonts, DNS and time defaults, then removes and purges everything
# and checks what is left. With a second directory it installs N again and
# upgrades to N+1. The container is stopped at the end, not deleted.
# Results: dist/deb-test/ (report.txt, screenshot, logs).
#
# Every check is reported as [ok] or [FEHLER]; the exit status is 1 when one
# of them failed.
set -eu

REPO=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
CT=${CONTAINER:-orbit-trixie-test}
IMAGE=images:debian/13
[ $# -ge 1 ] || { echo "usage: $0 <debs N> [<debs N+1>]" >&2; exit 2; }
DEBS_N=$(CDPATH= cd -- "$1" && pwd)
DEBS_NEXT=${2:+$(CDPATH= cd -- "$2" && pwd)}
OUT=$REPO/dist/deb-test
rm -rf "$OUT"
mkdir -p "$OUT"
REPORT=$OUT/report.txt
: >"$REPORT"
FAILED=0

say() { printf '%s\n' "$*" | tee -a "$REPORT"; }
in_ct() { incus exec "$CT" -- "$@"; }
# check <description> <shell code run as root in the container>
check() {
    desc=$1
    shift
    if in_ct sh -c "$1" >>"$OUT/checks.log" 2>&1; then
        say "[ok] $desc"
    else
        say "[FEHLER] $desc"
        FAILED=1
    fi
}

push_debs() {
    in_ct rm -rf "/root/$2"
    in_ct mkdir -p "/root/$2"
    for f in "$1"/*.deb; do
        incus file push "$f" "$CT/root/$2/"
    done
}

install_all() {
    in_ct sh -c "DEBIAN_FRONTEND=noninteractive apt-get install -y /root/$1/*.deb" \
        >"$OUT/apt-install-$1.log" 2>&1
}

pkg_names() { in_ct sh -c "for f in /root/$1/*.deb; do dpkg-deb -f \"\$f\" Package; done"; }

say "== Container $CT"
incus delete --force "$CT" >/dev/null 2>&1 || true
incus launch "$IMAGE" "$CT" >/dev/null
i=0
until in_ct getent hosts deb.debian.org >/dev/null 2>&1; do
    i=$((i + 1))
    [ $i -lt 60 ] || { echo "kein Netz im Container" >&2; exit 1; }
    sleep 1
done
in_ct sh -c 'apt-get update -qq'
push_debs "$DEBS_N" n

say "== Paketgrößen (Datei / installiert)"
for f in "$DEBS_N"/*.deb; do
    size=$(stat -c %s "$f")
    inst=$(dpkg-deb -f "$f" Installed-Size)
    printf '%-44s %8s KiB  %8s KiB\n' "$(basename "$f")" $((size / 1024)) "$inst" | tee -a "$REPORT"
done

say "== Installation (apt, Version N)"
if install_all n; then say "[ok] apt install aller Pakete"; else say "[FEHLER] apt install (siehe apt-install-n.log)"; FAILED=1; fi
in_ct sh -c 'dpkg-query -W -f="\${Installed-Size}\n" | awk "{s+=\$1} END {print s}"' >"$OUT/installed-total-kib.txt"
say "Gesamt installiert im Container inkl. Debian-Abhängigkeiten: $(cat "$OUT/installed-total-kib.txt") KiB"
check "dpkg --audit sauber" 'test -z "$(dpkg --audit)"'

say "== Dateien"
check "Compositor und orbitctl in /usr/bin" 'test -x /usr/bin/orbit-comp && test -x /usr/bin/orbitctl'
check "Session-Datei" 'grep -Fxq "Exec=orbit-session" /usr/share/wayland-sessions/pinkstaros.desktop'
check "greeterd in /usr/sbin, CLI in /usr/bin" 'test -x /usr/sbin/orbit-greeterd && test -x /usr/bin/orbit-greeter-cli'
check "AccountsService" 'test -x /usr/libexec/accounts-daemon'
if [ -f "$REPO/crates/orbit-lock/src/bin/orbit-auth.rs" ]; then
    check "Grafische Anmeldung und Sperrbildschirm" 'test -x /usr/bin/orbit-auth && test -x /usr/bin/orbit-lock && test -f /etc/pam.d/orbit-lock'
fi
check "PAM-Dienste" 'test -f /etc/pam.d/orbit-login && test -f /etc/pam.d/orbit-greeter'
check "greeter.toml als Conffile" 'test -f /etc/pinkstaros/greeter.toml && dpkg-query -W -f="\${Conffiles}" orbit-login | grep -q /etc/pinkstaros/greeter.toml'
check "systemd-Unit, sysusers, tmpfiles" 'test -f /usr/lib/systemd/system/orbit-greeterd.service && test -f /usr/lib/sysusers.d/orbit-greeter.conf && test -f /usr/lib/tmpfiles.d/orbit-greeter.conf'
check "Systembenutzer orbit-greeter angelegt" 'getent passwd orbit-greeter | grep -q ":/var/lib/orbit-greeter:/usr/sbin/nologin$"'
check "Verzeichnis /var/lib/orbit-greeter" 'test "$(stat -c %U:%a /var/lib/orbit-greeter)" = orbit-greeter:750'
check "greeterd-Dienst NICHT aktiviert, nicht gestartet" 'test "$(systemctl is-enabled orbit-greeterd.service)" = disabled && ! systemctl is-active -q orbit-greeterd.service'
check "kein display-manager.service" '! systemctl cat display-manager.service >/dev/null 2>&1'
check "Manpages" 'for m in man1/orbit-comp.1 man1/orbitctl.1 man1/orbit-greeter-cli.1 man8/orbit-greeterd.8; do test -f /usr/share/man/$m.gz || exit 1; done'
check "THIRD-PARTY-LICENSES und CREDITS in jedem Paket" 'for p in $(dpkg-query -W -f="\${Package}\n" "orbit-*"); do test -f /usr/share/doc/$p/THIRD-PARTY-LICENSES.gz && ls /usr/share/doc/$p/CREDITS.md* >/dev/null && test -f /usr/share/doc/$p/copyright || { echo $p; exit 1; }; done'
check "Portal: Binary in libexec, .portal, portals.conf, D-Bus- und User-Unit" 'test -x /usr/libexec/orbit-portal && test -f /usr/share/xdg-desktop-portal/portals/pinkstaros.portal && test -f /usr/share/xdg-desktop-portal/pinkstaros-portals.conf && test -f /usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.pinkstaros.service && test -f /usr/lib/systemd/user/orbit-portal.service'
check "Kryorbit: Programm, User-Unit, Portal, Menüeintrag" 'test -x /usr/bin/kryorbit && test -f /usr/lib/systemd/user/kryorbit.service && test -f /usr/share/xdg-desktop-portal/portals/kryorbit.portal && test -f /usr/share/applications/org.pinkstaros.Kryorbit.desktop && grep -q "Secret=kryorbit;" /usr/share/xdg-desktop-portal/pinkstaros-portals.conf'
check "Kein Paket hängt von GNOME Keyring ab" '! dpkg-query -W -f="\${Depends} \${Recommends}\n" "orbit-*" kryorbit | grep -q gnome-keyring'
check "GTK-/Qt-Themen und Konfiguration" 'test -d /usr/share/themes/PinkStarOS/gtk-3.0 && test -d /usr/share/themes/PinkStarOS/gtk-4.0 && test -f /etc/xdg/gtk-3.0/settings.ini && test -f /etc/xdg/Kvantum/kvantum.kvconfig && ! test -e /usr/lib/environment.d/60-pinkstaros-theme.conf && dpkg-query -W -f="\${Conffiles}" orbit-theme-gtk-qt | grep -q /etc/xdg/gtk-3.0/settings.ini'
check "Dateimanager: Programm, Desktop-Datei, mimeapps" 'test -x /usr/bin/orbit-files && test -f /usr/share/applications/pinkstaros-files.desktop && test -f /usr/share/applications/pinkstaros-mimeapps.list'
check "Shell und Einstellungen" 'test -x /usr/bin/orbit-panel && test -x /usr/bin/orbit-notifyd && test -x /usr/bin/orbit-settings'
check "45 Hintergründe" 'test "$(ls /usr/share/backgrounds/pinkstaros/*.jpg | wc -l)" = 45'
check "Avatare" 'ls /usr/share/pinkstaros/avatars/*.png >/dev/null'

say "== Programme"
check "orbit-comp --help" 'orbit-comp --help | grep -q headless'
check "orbitctl --help" 'orbitctl --help | grep -q screenshot'
check "orbit-greeter-cli startet (ohne Daemon: Verbindungsfehler)" 'orbit-greeter-cli --socket /nonexistent users 2>&1 | grep -q nonexistent'
check "orbit-greeterd --help (Usage auf stderr)" 'orbit-greeterd --help 2>&1 | grep -q usage'
check "kryorbit --status ohne Tresor" 'kryorbit --status | grep -Fxq "vault: none"'
check "greeterd Testmodus + CLI: Benutzerliste" 'useradd -m tester 2>/dev/null || true; runuser -u tester -- sh -c "orbit-greeterd --test-mode --socket /tmp/g.sock & p=\$!; sleep 1; orbit-greeter-cli --socket /tmp/g.sock users; r=\$?; kill \$p; exit \$r" | grep -q alice'

check "Portal startet per D-Bus-Aktivierung und belegt seinen Namen" 'runuser -u tester -- dbus-run-session -- sh -c "dbus-send --session --print-reply --dest=org.freedesktop.impl.portal.desktop.pinkstaros /org/freedesktop/portal/desktop org.freedesktop.DBus.Peer.Ping && dbus-send --session --print-reply --dest=org.freedesktop.DBus / org.freedesktop.DBus.ListNames | grep -q org.freedesktop.impl.portal.desktop.pinkstaros"'

say "== Compositor headless (Pixman)"
in_ct sh -c 'useradd -m tester 2>/dev/null || true; install -d -o tester -m 700 /run/user/tester'
check "Bildschirmfoto 1280x720" 'runuser -u tester -- env XDG_RUNTIME_DIR=/run/user/tester ORBIT_LOG=info orbit-comp --headless --software --size 1280x720 --screenshot /tmp/shot.png --screenshot-delay 2500 >/tmp/comp.log 2>&1 && test -s /tmp/shot.png'
incus file pull "$CT/tmp/shot.png" "$OUT/headless.png" 2>/dev/null || true
check "Bildschirmfoto mit Leiste und Dateimanager" 'runuser -u tester -- env XDG_RUNTIME_DIR=/run/user/tester orbit-comp --headless --software --size 1280x720 --spawn orbit-panel --spawn orbit-files --screenshot /tmp/apps.png --screenshot-delay 4000 >/tmp/comp-apps.log 2>&1 && test -s /tmp/apps.png'
incus file pull "$CT/tmp/apps.png" "$OUT/headless-apps.png" 2>/dev/null || true
incus file pull "$CT/tmp/comp-apps.log" "$OUT/comp-apps.log" 2>/dev/null || true
incus file pull "$CT/tmp/comp.log" "$OUT/comp.log" 2>/dev/null || true
check "Hintergründe aus /usr/share/backgrounds gefunden" 'grep -q "pictures=45" /tmp/comp.log'
check "Cursor-Thema PinkStarOS geladen" 'grep -q "cursor theme" /tmp/comp.log && grep -q PinkStarOS /tmp/comp.log'
check "IPC: orbitctl state gegen laufenden Compositor" 'runuser -u tester -- sh -c "export XDG_RUNTIME_DIR=/run/user/tester; orbit-comp --headless --software >/tmp/comp2.log 2>&1 & p=\$!; for i in 1 2 3 4 5 6 7 8 9 10; do sleep 0.5; orbitctl state >/tmp/state.txt 2>&1 && break; done; orbitctl quit; wait \$p; grep -q HEADLESS-1 /tmp/state.txt"'

say "== Themen und Schriften"
check "Verzeichnis der Cursor-Alternative gehört zum Paket" 'dpkg-query -L orbit-theme-cursors | grep -qx /usr/share/icons/default'
check "x-cursor-theme zeigt auf PinkStarOS (Standard aus orbit-defaults)" 'update-alternatives --query x-cursor-theme | grep -q "^Value: /usr/share/pinkstaros/defaults/cursor.theme" && grep -q "^Inherits=PinkStarOS" /usr/share/icons/default/index.theme && test -f /usr/share/icons/PinkStarOS/cursors/left_ptr'
check "Icon-Thema mit Cache und index.theme" 'test -f /usr/share/icons/PinkStarOS/index.theme && test -f /usr/share/icons/PinkStarOS/icon-theme.cache && test -f /usr/share/icons/PinkStarOS/48x48/places/folder.png'
check "GSettings-Standard gtk-theme/icon-theme/cursor-theme" 'command -v gsettings >/dev/null || apt-get install -y -qq libglib2.0-bin >/dev/null; for k in gtk-theme icon-theme cursor-theme; do test "$(runuser -u tester -- gsettings get org.gnome.desktop.interface $k)" = "'"'"'PinkStarOS'"'"'" || exit 1; done'
check "fc-list zeigt Moritz Beat, Pulse, Code" 'fc-list | grep -q "Moritz Beat" && fc-list | grep -q "Moritz Pulse" && fc-list | grep -q "Moritz Code"'
check "fc-match sans-serif -> Moritz Beat, monospace -> Moritz Code" 'fc-match sans-serif | grep -q "Moritz Beat" && fc-match monospace | grep -q "Moritz Code"'
in_ct sh -c 'fc-list | grep -i moritz | sort' >"$OUT/fc-list.txt" 2>&1 || true

say "== DNS und Zeit"
check "resolved-Drop-in aktiv (DNS over TLS)" 'systemctl is-active -q systemd-resolved && resolvectl dns | grep -q "85.121.53.68#1.dns.frankfurt.moritzlabs.de" && resolvectl status | grep -q "+DNSOverTLS"'
check "Namensauflösung über DNS over TLS" 'resolvectl query --cache=no debian.org'
# chronyd cannot set the clock in an unprivileged container, the service
# stays down there. chronyd -Q only measures; each server line of the
# package file on its own (the test network has no IPv6, hence -4).
check "jede Quelle aus pinkstaros.sources liefert Zeit (inkl. NTS)" 'grep -q "^server nts.moritzlabs.de .*nts" /etc/chrony/sources.d/pinkstaros.sources && grep "^server" /etc/chrony/sources.d/pinkstaros.sources | while read -r line; do timeout 60 chronyd -4 -Q -t 45 "$line" 2>&1 | grep -q "System clock wrong by" || { echo "keine Zeit: $line"; exit 1; }; done'
# All lines at once, the way chronyd runs them: two names of one machine
# would leave the authenticated source without an IPv4 address, and next to
# an authenticated source chrony selects no other.
check "alle Quellen aus pinkstaros.sources zusammen stellen die Uhr (ohne IPv6)" 'set --; while read -r line; do case "$line" in server*) set -- "$@" "$line";; esac; done </etc/chrony/sources.d/pinkstaros.sources; timeout 80 chronyd -4 -Q -t 45 "$@" 2>&1 | grep -q "System clock wrong by"'
check "Uhr-Rettung: Programm, Dienst, Zeitgeber aktiviert, Auslöser für NetworkManager, chrony-Einstellung" 'test -x /usr/libexec/orbit-clock-rescue && test -f /usr/lib/systemd/system/orbit-clock-rescue.service && test "$(systemctl is-enabled orbit-clock-rescue.timer)" = enabled && test -x /usr/lib/NetworkManager/dispatcher.d/90-orbit-clock-rescue && grep -q "^nocerttimecheck 1" /etc/chrony/conf.d/pinkstaros.conf'
# The clock of the container is right: a name server accepts it and nothing
# is to be moved.
check "Uhr-Rettung im Probelauf: ein Nameserver nimmt die Uhr an, nichts wird gestellt" 'test -z "$(/usr/libexec/orbit-clock-rescue --dry-run)"'
check "Uhr-Rettung: Server mit falschem Namen zählt nicht" 'test -z "$(/usr/libexec/orbit-clock-rescue --dry-run --server 1.1.1.1#falsch.example.org)"'
check "Komet: Prompt-Haken steht einmal in /etc/bash.bashrc, Sicherung daneben" 'test "$(grep -c " # orbit-komet-su$" /etc/bash.bashrc)" = 1 && test -f /etc/bash.bashrc.before-orbit-komet && bash -n /etc/bash.bashrc'
in_ct sh -c 'resolvectl status; cat /etc/chrony/sources.d/pinkstaros.sources' >"$OUT/dns-time.txt" 2>&1 || true

say "== Entfernen"
PKGS=$(pkg_names n | tr '\n' ' ')
check "apt remove" "DEBIAN_FRONTEND=noninteractive apt-get remove -y $PKGS"
check "nach remove: Programme weg, Conffiles bleiben" 'test ! -e /usr/bin/orbit-comp && test ! -e /usr/share/icons/PinkStarOS && test -f /etc/pinkstaros/greeter.toml && test -f /etc/chrony/sources.d/pinkstaros.sources'
check "nach remove: Prompt-Haken wieder aus /etc/bash.bashrc" '! grep -q "orbit-komet-su" /etc/bash.bashrc && cmp -s /etc/bash.bashrc /etc/bash.bashrc.before-orbit-komet'
check "nach remove: Alternative und DNS-Drop-in weg" '! update-alternatives --query x-cursor-theme 2>/dev/null | grep -q pinkstaros && test ! -e /usr/lib/systemd/resolved.conf.d/50-pinkstaros-dns.conf'
check "dpkg --purge" "dpkg --purge $PKGS"
check "nach purge: nichts mehr im dpkg-Bestand" 'test -z "$(dpkg -l "orbit-*" 2>/dev/null | grep "^[a-z][a-z] ")"'
in_ct sh -c 'find / -xdev \( -path /proc -o -path /sys -o -path /root/n -o -path /root/next \) -prune -o \( -iname "*pinkstar*" -o -iname "*orbit*" \) -print 2>/dev/null' >"$OUT/leftovers.txt" || true
say "Reste nach purge (erwartet: Benutzer orbit-greeter samt /var/lib, Testdateien):"
sed 's/^/  /' "$OUT/leftovers.txt" | tee -a "$REPORT"
check "nach purge: /etc/pinkstaros und chrony-Quelle weg" 'test ! -e /etc/pinkstaros && test ! -e /etc/chrony/sources.d/pinkstaros.sources && test ! -e /etc/chrony/conf.d/pinkstaros.conf'

if [ -n "$DEBS_NEXT" ]; then
    say "== Upgrade N -> N+1"
    push_debs "$DEBS_NEXT" next
    v_n=$(in_ct sh -c 'dpkg-deb -f /root/n/orbit-desktop_*.deb Version')
    v_next=$(in_ct sh -c 'dpkg-deb -f /root/next/orbit-desktop_*.deb Version')
    say "N = $v_n, N+1 = $v_next"
    check "N wieder installieren" "DEBIAN_FRONTEND=noninteractive apt-get install -y /root/n/*.deb"
    in_ct sh -c 'echo "# lokale Änderung" >>/etc/pinkstaros/greeter.toml'
    check "apt install N+1 (Upgrade, geänderte Conffile behalten)" "DEBIAN_FRONTEND=noninteractive apt-get install -y -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold /root/next/*.deb"
    check "alle Pakete auf N+1" "test -z \"\$(dpkg-query -W -f='\${Package} \${Version}\n' 'orbit-*' | grep -v ' $v_next\$')\""
    check "lokale Conffile-Änderung erhalten" 'grep -q "lokale Änderung" /etc/pinkstaros/greeter.toml'
    check "nach Upgrade: Dienst weiter nicht aktiviert, Alternative gesetzt" 'test "$(systemctl is-enabled orbit-greeterd.service)" = disabled && update-alternatives --query x-cursor-theme | grep -q "^Value: /usr/share/pinkstaros/defaults/cursor.theme"'
    check "dpkg --audit nach Upgrade" 'test -z "$(dpkg --audit)"'
fi

say "== Container"
incus stop "$CT"
say "$CT gestoppt (nicht gelöscht)."
[ "$FAILED" -eq 0 ] && say "Alle Prüfungen bestanden." || say "Es gab Fehler, siehe $OUT/checks.log."
exit "$FAILED"
