#!/bin/sh
# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Runs a command on a private session bus with a disposable GNOME Keyring.
# Nothing of the calling session is reachable: own HOME, runtime directory
# and bus, no display and no real keyring.
#
#   dev/kryorbit/isolated.sh [--no-keyring] <command> [args...]
set -eu
keyring=1
if [ "${1:-}" = --no-keyring ]; then
    keyring=0
    shift
fi
[ $# -gt 0 ] || { sed -n '3,8p' "$0"; exit 2; }
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export HOME="$tmp" XDG_RUNTIME_DIR="$tmp/run" XDG_DATA_HOME="$tmp/data"
export XDG_CONFIG_HOME="$tmp/config" XDG_STATE_HOME="$tmp/state" XDG_CACHE_HOME="$tmp/cache"
export KRYORBIT_TEST_KEYRING="$keyring"
mkdir -m 700 "$XDG_RUNTIME_DIR"
unset WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS DBUS_STARTER_ADDRESS ORBIT_SOCKET \
    GNOME_KEYRING_CONTROL SSH_AUTH_SOCK
# A bus without service files: nothing can be activated behind our back.
cat >"$tmp/bus.conf" <<CONF
<busconfig><type>session</type><listen>unix:path=$XDG_RUNTIME_DIR/bus</listen>
<auth>EXTERNAL</auth><policy context="default"><allow send_destination="*" eavesdrop="true"/>
<allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
CONF
dbus-run-session --config-file="$tmp/bus.conf" -- sh -eu -c '
export KRYORBIT_DISPOSABLE_BUS="$DBUS_SESSION_BUS_ADDRESS"
if [ "$KRYORBIT_TEST_KEYRING" = 1 ]; then
    printf %s dummy-fixture | gnome-keyring-daemon --foreground --unlock --components=secrets \
        --control-directory="$XDG_RUNTIME_DIR/ring" >/dev/null 2>&1 &
    pid=$!
    trap "kill $pid 2>/dev/null || true" EXIT
    n=0
    until busctl --user status org.freedesktop.secrets >/dev/null 2>&1; do
        n=$((n + 1)); [ "$n" -lt 50 ] || { echo "keyring did not start" >&2; exit 1; }
        sleep 0.1
    done
fi
"$@"' sh "$@"
