#!/bin/sh
# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Build the compositor, start it on VT 7 of the built-in screen and open a
# few test windows. Returns immediately; dev/stop.sh ends it again.
set -eu
. "$(dirname -- "$0")/env.sh"

cd "$REPO"
cargo build --release --bin orbit-comp --bin orbitctl --bin orbit-panel --bin orbit-notifyd --bin orbit-files --bin orbit-settings --bin komet

install_dev_fonts
install_dev_desktop_files
sudo_auth
"$REPO/dev/stop.sh" --keep-vt
# A real login on the dev VT owns the screen; starting next to it cannot
# work. Only its user may end it (log out there first).
if command -v loginctl >/dev/null 2>&1 &&
    loginctl list-sessions --no-legend 2>/dev/null | grep -qw "tty$DEV_VT"; then
    echo "Auf VT $DEV_VT läuft eine angemeldete Sitzung; dev/show.sh startet nicht daneben. Dort erst abmelden." >&2
    exit 1
fi
mkdir -p "$RUN_DIR"
: >"$LOG_FILE"

# openvt switches to VT 7 before the compositor starts, so seatd hands that
# VT to it. runuser drops back to the calling user with its groups (video
# and render, see dev/README.md). The wrapper shell stores its PID and
# replaces itself with the compositor, so the PID file names the compositor.
sudo openvt -c "$DEV_VT" -s -f -- runuser -u "$(id -un)" -- env -i \
    HOME="$HOME" USER="$(id -un)" LOGNAME="$(id -un)" \
    PATH="$REPO/target/release:/usr/local/bin:/usr/bin:/bin" LANG="${LANG:-C.UTF-8}" \
    XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" XDG_SESSION_TYPE=wayland \
    DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus" \
    XDG_CURRENT_DESKTOP=PinkStarOS XDG_SESSION_DESKTOP=PinkStarOS \
    XCURSOR_THEME=PinkStarOS XCURSOR_SIZE=24 \
    ORBIT_DEV_INJECT=1 ORBIT_SOCKET="$DEV_SOCKET" LIBSEAT_BACKEND=seatd RUST_LOG="${RUST_LOG:-info}" \
    sh -c 'echo $$ >"$1"; exec "$2" >>"$3" 2>&1' sh "$PID_FILE" "$COMP" "$LOG_FILE"

# Wait for the IPC socket.
i=0
until ORBIT_SOCKET="$DEV_SOCKET" "$CTL" state >/dev/null 2>&1; do
    i=$((i + 1))
    pid=$(cat "$PID_FILE" 2>/dev/null || true)
    if [ $i -gt 150 ] || { [ -n "$pid" ] && [ ! -d "/proc/$pid" ]; }; then
        echo "Compositor startet nicht, siehe $LOG_FILE" >&2
        tail -n 20 "$LOG_FILE" >&2
        exit 1
    fi
    sleep 0.1
done

ctl() { ORBIT_SOCKET="$DEV_SOCKET" "$CTL" "$@"; }

# Without a screen (another session holds the graphics card) the instance
# is useless: end it again instead of leaving it behind.
i=0
until grep -q "output connected" "$LOG_FILE"; do
    i=$((i + 1))
    if [ $i -gt 30 ] || grep -q "cannot set up output" "$LOG_FILE"; then
        echo "Kein Bildschirm für die Dev-Sitzung (Grafikkarte belegt?), siehe $LOG_FILE" >&2
        "$REPO/dev/stop.sh" --keep-vt
        exit 1
    fi
    sleep 0.1
done

# Services started over D-Bus (portals, keyring prompts) must find this
# display. Without it xdg-desktop-portal fails to start and every GTK or
# Chromium program waits for its time-out (25 s and more) before it opens.
wl=$(sed -n 's/.*listening for Wayland clients socket=\([A-Za-z0-9_-]*\).*/\1/p' "$LOG_FILE" | head -n 1)
if [ -n "$wl" ] && command -v dbus-update-activation-environment >/dev/null 2>&1; then
    DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus" \
        dbus-update-activation-environment --systemd \
        WAYLAND_DISPLAY="$wl" XDG_CURRENT_DESKTOP=PinkStarOS XDG_SESSION_TYPE=wayland || true
fi
# The shell: panel with start menu. Each part is restarted when it ends, so
# a crash of the shell never takes the windows with it.
# The notification and on-screen display service is kept alive the same way.
for part in orbit-notifyd orbit-panel; do
    bin="$REPO/target/release/$part"
    if [ -x "$bin" ]; then
        # The loop ends with the compositor, so nothing is left behind.
        ctl action spawn sh -c "while kill -0 $(dev_pid) 2>/dev/null; do '$bin'; sleep 1; done"
    fi
done
# Test windows in Komet, the desktop's own terminal; foot only stands in
# when Komet was not built.
KOMET="$REPO/target/release/komet"
term() {
    title=$1
    shift
    if [ -x "$KOMET" ]; then
        ctl action spawn "$KOMET" --title "$title" -e "$@"
    else
        ctl action spawn foot -c "$FOOT_CONFIG" --title "$title" -e "$@"
    fi
}
term "Willkommen" sh -c "printf '\n  PinkStarOS Desktop\n\n  Super+Enter  Terminal\n  Super+T      Kacheln an/aus\n  Super+Pfeile Fokus\n  Titelleiste ziehen: verschieben\n  Strg+Alt+F1  Textkonsole\n\n'; exec sh"
sleep 0.3
term "System" sh -c "uname -sr; echo; date; echo; exec sh"
sleep 0.3
term "Speicher" sh -c "free -h; echo; df -h /; exec sh"
echo "orbit-comp läuft auf VT $DEV_VT (PID $(dev_pid)), Log: $LOG_FILE"
