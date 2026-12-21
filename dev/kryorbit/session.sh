#!/bin/sh
# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Runs a command beside a whole desktop session of its own: systemd user
# manager, session bus with D-Bus activation, GNOME Keyring and orbit-session
# with a compositor that has no screen. Everything lives in a new directory
# below /tmp and is gone afterwards.
#
#   dev/kryorbit/session.sh [--no-keyring] <kryorbit> <orbit-session> <command> [args...]
set -eu
if [ "${KRYORBIT_SESSION:-}" != inside ]; then
    [ $# -ge 3 ] || { sed -n '3,9p' "$0"; exit 2; }
    exec systemd-run --user --quiet --pipe --wait --collect --property=Delegate=yes \
        --property=TimeoutStopSec=10 --working-directory="$PWD" \
        --setenv=KRYORBIT_SESSION=inside --setenv=PATH="$PATH" "$(realpath "$0")" "$@"
fi
keyring=1
if [ "$1" = --no-keyring ]; then
    keyring=0
    shift
fi
kryorbit=$(realpath "$1") session=$(realpath "$2")
shift 2
units=$(dirname "$0")/../../packaging/kryorbit
tmp=$(mktemp -d)
trap 'chmod -R u+rwx "$tmp/run/systemd" 2>/dev/null; rm -rf -- "$tmp"' EXIT
export HOME="$tmp" XDG_RUNTIME_DIR="$tmp/run" XDG_DATA_HOME="$tmp/data"
export XDG_CONFIG_HOME="$tmp/config" XDG_STATE_HOME="$tmp/state" XDG_CACHE_HOME="$tmp/cache"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
export KRYORBIT_DISPOSABLE_BUS="$DBUS_SESSION_BUS_ADDRESS"
unset WAYLAND_DISPLAY DISPLAY ORBIT_SOCKET GNOME_KEYRING_CONTROL SSH_AUTH_SOCK \
    NOTIFY_SOCKET INVOCATION_ID JOURNAL_STREAM MANAGERPID
mkdir -m 700 "$XDG_RUNTIME_DIR"
mkdir -p "$XDG_CONFIG_HOME/systemd/user" "$XDG_CONFIG_HOME/pinkstaros" "$XDG_DATA_HOME"
sed "s|^ExecStart=/usr/bin/kryorbit|ExecStart=$kryorbit|" "$units/kryorbit.service" \
    >"$XDG_CONFIG_HOME/systemd/user/kryorbit.service"
sockets=dbus.socket
[ "$keyring" = 0 ] || sockets="$sockets gnome-keyring-daemon.socket"
# Nothing else may start: PipeWire would reach for the real sound devices.
for unit in /etc/systemd/user/*.wants/* /usr/lib/systemd/user/*.wants/*; do
    unit=${unit##*/}
    case " $sockets gnome-keyring-daemon.service " in
        *" $unit "*) ;;
        *) ln -sf /dev/null "$XDG_CONFIG_HOME/systemd/user/$unit" ;;
    esac
done
printf '[Unit]\nRequires=%s\nAfter=%s\n' "$sockets" "$sockets" \
    >"$XDG_CONFIG_HOME/systemd/user/orbit-test.target"
cat >"$XDG_CONFIG_HOME/pinkstaros/session.toml" <<CONF
version = 1
autostart = false
part = []
compositor = ["orbit-comp", "--headless", "--software", "--size", "900x1000"]
CONF
printf 'version = 1\n[keyboard]\nlayouts = ["us"]\n' >"$XDG_CONFIG_HOME/pinkstaros/input.toml"
/usr/lib/systemd/systemd --user --unit=orbit-test.target >"$tmp/manager.log" 2>&1 &
manager=$!
n=0
until systemctl --user is-active --quiet orbit-test.target 2>/dev/null; do
    n=$((n + 1)); [ "$n" -lt 100 ] || { cat "$tmp/manager.log" >&2; exit 1; }
    sleep 0.1
done
if [ "$keyring" = 1 ]; then
    printf %s dummy-fixture | gnome-keyring-daemon --unlock >/dev/null
fi
"$session" >"$tmp/session.log" 2>&1 &
orbit=$!
n=0
until grep -q 'kryorbit.service' "$tmp/session.log"; do
    n=$((n + 1)); [ "$n" -lt 200 ] || { cat "$tmp/session.log" >&2; break; }
    sleep 0.1
done
export WAYLAND_DISPLAY="$(systemctl --user show-environment | sed -n 's/^WAYLAND_DISPLAY=//p')"
export ORBIT_SOCKET="$(systemctl --user show-environment | sed -n 's/^ORBIT_SOCKET=//p')"
export KRYORBIT_SESSION_LOG="$tmp/session.log"
code=0
"$@" || code=$?
kill "$orbit" 2>/dev/null || true
wait "$orbit" 2>/dev/null || true
systemctl --user exit 2>/dev/null || true
wait "$manager" 2>/dev/null || true
exit "$code"
