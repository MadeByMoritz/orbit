#!/bin/sh
# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Start the compositor headless with test windows and write a PNG to
# dist/shots/. Usage: dev/shot.sh [name] [WxH] [scale]
set -eu
. "$(dirname -- "$0")/env.sh"

name=${1:-desktop}
size=${2:-1600x900}
scale=${3:-1}
cd "$REPO"
cargo build --release --bin orbit-comp --bin orbitctl --bin komet
mkdir -p dist/shots
install_dev_fonts
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

cat >"$tmp/welcome.sh" <<'SH'
printf '\n  PinkStarOS Desktop\n\n  Super+Enter        Terminal\n  Super+Pfeile       Fokus\n  Super+Shift+Pfeile Verschieben\n  Super+1 bis 9      Desktop\n'
exec sleep 60
SH
cat >"$tmp/text.sh" <<'SH'
printf 'Fenster, Kacheln und Rahmen\n\n'
printf 'Der schnelle braune Fuchs springt über den faulen Hund.\n'
printf 'ÄÖÜ äöü ß 0123456789 {}[]()<>=+-*/\n'
exec sleep 60
SH
cat >"$tmp/colors.sh" <<'SH'
for i in 0 1 2 3 4 5 6 7; do printf '\033[4%sm    \033[0m' "$i"; done
printf '\n'
for i in 0 1 2 3 4 5 6 7; do printf '\033[10%sm    \033[0m' "$i"; done
printf '\n'
exec sleep 60
SH

# Test windows in Komet; foot only stands in when Komet was not built.
if [ -x "$REPO/target/release/komet" ]; then
    term="$REPO/target/release/komet"
    run="-e sh"
else
    term="foot -c $FOOT_CONFIG"
    run="sh"
fi

# A private socket and config keep the run away from a live session.
ORBIT_SOCKET="$tmp/comp.sock" "$COMP" --headless --size "$size" --scale "$scale" \
    --config "$tmp/compositor.toml" \
    --spawn "$term --title Willkommen $run $tmp/welcome.sh" \
    --spawn "$term --title Text $run $tmp/text.sh" \
    --spawn "$term --title Farben $run $tmp/colors.sh" \
    --screenshot "dist/shots/$name.png" --screenshot-delay 2500 \
    >"$tmp/log" 2>&1 || { tail -n 30 "$tmp/log" >&2; exit 1; }
echo "dist/shots/$name.png"
