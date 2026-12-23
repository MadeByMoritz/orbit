# SPDX-License-Identifier: LicenseRef-MOL-1.0
# shellcheck shell=sh
# Shared settings of the dev scripts. Sourced, not executed.

REPO=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
export PATH="$HOME/.cargo/bin:$PATH"

# Link with mold when it is installed; the flags must match between
# builds, otherwise cargo rebuilds everything.
if command -v mold >/dev/null 2>&1 && command -v clang >/dev/null 2>&1; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold"
fi

: "${XDG_RUNTIME_DIR:=/run/user/$(id -u)}"
export XDG_RUNTIME_DIR
RUN_DIR="$XDG_RUNTIME_DIR/pinkstaros"
PID_FILE="$RUN_DIR/dev.pid"
LOG_FILE="$RUN_DIR/dev.log"
# The dev session has its own IPC socket: a real login of the same user
# owns comp.sock, and nothing sent to the dev session may land there.
DEV_SOCKET="$RUN_DIR/dev-comp.sock"
COMP="$REPO/target/release/orbit-comp"
CTL="$REPO/target/release/orbitctl"
DEV_VT=7

# Ask for the sudo password once. Without a terminal it is read from stdin.
sudo_auth() {
    if [ -t 0 ]; then
        sudo -v
    else
        sudo -S -p '' -v
    fi
}

# PID of the running dev instance, if the PID file points to a live
# orbit-comp process (never matched by name, only by the saved PID).
dev_pid() {
    [ -f "$PID_FILE" ] || return 1
    pid=$(cat "$PID_FILE")
    [ -n "$pid" ] && [ -r "/proc/$pid/comm" ] || return 1
    [ "$(cat "/proc/$pid/comm")" = "orbit-comp" ] || return 1
    echo "$pid"
}

FOOT_CONFIG="$REPO/dev/foot.ini"

# Make the Moritz fonts known to fontconfig for the dev session, so that
# foot and other clients use them. Only the user's font directory and a
# conf.d entry are touched.
install_dev_fonts() {
    fonts="${XDG_DATA_HOME:-$HOME/.local/share}/fonts/pinkstaros"
    confd="${XDG_CONFIG_HOME:-$HOME/.config}/fontconfig/conf.d"
    mkdir -p "$fonts" "$confd"
    changed=0
    for f in "$REPO"/assets/fonts/*.ttf "$REPO"/assets/fonts/*.otf "$REPO/assets/fonts/MOL1.0.txt"; do
        if ! cmp -s "$f" "$fonts/$(basename "$f")"; then
            cp "$f" "$fonts/"
            changed=1
        fi
    done
    if ! cmp -s "$REPO/assets/fonts/60-moritz-fonts.conf" "$confd/60-moritz-fonts.conf"; then
        cp "$REPO/assets/fonts/60-moritz-fonts.conf" "$confd/"
        changed=1
    fi
    if [ $changed -eq 1 ] && command -v fc-cache >/dev/null 2>&1; then
        fc-cache -f "$fonts" >/dev/null 2>&1 || true
    fi
}

# Desktop entries of our own programs, pointing at the binaries of this
# checkout, so the start menu and the places open them rather than
# whatever else is installed. Only files named pinkstaros-* in the user's
# applications directory are written; programs not built yet are skipped.
install_dev_desktop_files() {
    # Programs are started from the directory given, by default the build
    # output of this checkout.
    bindir=${1:-$REPO/target/release}
    apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
    mkdir -p "$apps"
    for src in "$REPO"/packaging/*/pinkstaros-*.desktop; do
        [ -f "$src" ] || continue
        bin=$(sed -n 's/^Exec=\([^ ]*\).*/\1/p' "$src" | head -n 1)
        [ -n "$bin" ] && [ -x "$bindir/$bin" ] || continue
        dst="$apps/$(basename "$src")"
        # Exec quotes the path, so a checkout with spaces in its name works.
        sed -e "s|^Exec=$bin|Exec=\"$bindir/$bin\"|" \
            -e "s|^TryExec=$bin\$|TryExec=$bindir/$bin|" \
            "$src" >"$dst.tmp"
        mv "$dst.tmp" "$dst"
    done
}
