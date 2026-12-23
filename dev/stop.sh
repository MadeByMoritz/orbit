#!/bin/sh
# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Stop the dev instance started by dev/show.sh and switch back to VT 1.
# Usage: dev/stop.sh [--keep-vt]
set -eu
. "$(dirname -- "$0")/env.sh"

if pid=$(dev_pid); then
    # Ask politely first, then by signal; only the saved PID is touched.
    ORBIT_SOCKET="$DEV_SOCKET" timeout 3 "$CTL" quit >/dev/null 2>&1 || true
    i=0
    while [ -d "/proc/$pid" ] && [ $i -lt 30 ]; do
        sleep 0.1
        i=$((i + 1))
    done
    if [ -d "/proc/$pid" ]; then
        kill -TERM "$pid" 2>/dev/null || true
        sleep 1
    fi
    if [ -d "/proc/$pid" ]; then
        kill -KILL "$pid" 2>/dev/null || true
    fi
    echo "orbit-comp ($pid) beendet"
fi
rm -f "$PID_FILE"
# The display is gone; services started later must not look for it.
if command -v systemctl >/dev/null 2>&1; then
    DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus" \
        systemctl --user unset-environment WAYLAND_DISPLAY 2>/dev/null || true
fi

if [ "${1:-}" != "--keep-vt" ]; then
    sudo_auth
    sudo chvt 1
fi
