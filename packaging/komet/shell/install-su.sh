#!/bin/sh
# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Run as root on Debian. No shell is restarted.
#   install-su.sh [install|remove]
# The package orbit-komet runs this when it is set up and when it is
# removed. Run from a source tree it copies the hook to /usr/local first.
set -eu
[ "$(id -u)" = 0 ] || exit 1
rc=/etc/bash.bashrc
here=$(cd "$(dirname "$0")" && pwd)
if [ "$here" = /usr/share/orbit/komet ]; then
    # Installed by the package: the hook is the file beside this script.
    hook=$here/su.bash
    copy=no
else
    hook=/usr/local/share/orbit/komet-su.bash
    copy=yes
fi
line="if [ -n \"\${BASH_VERSION:-}\" ] && [ -r $hook ]; then . $hook; fi # orbit-komet-su"
[ -f "$rc" ] || { echo "install-su.sh: $rc is missing, nothing done" >&2; exit 0; }
case "${1-install}" in
install)
    src=$here/su.bash
    bash -n "$src"
    if [ "$copy" = yes ]; then
        install -D -o root -g root -m 0644 "$src" "$hook"
    fi
    if ! grep -Fxq "$line" "$rc"; then
        [ -e /etc/bash.bashrc.before-orbit-komet ] || cp -a "$rc" /etc/bash.bashrc.before-orbit-komet
        # A line of an earlier installation may name another place.
        sed -i '/ # orbit-komet-su$/d' "$rc"
        printf '%s\n' "$line" >> "$rc"
    fi
    ;;
remove)
    sed -i '/ # orbit-komet-su$/d' "$rc"
    if [ "$copy" = yes ]; then
        rm -f "$hook"
    fi
    ;;
*) exit 2;;
esac
bash -n "$rc"
