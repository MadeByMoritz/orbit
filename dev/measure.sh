#!/bin/sh
# SPDX-License-Identifier: LicenseRef-MOL-1.0
# Measure the running dev instance: RSS, idle CPU over 30 s, wake-ups and
# start-up time. Usage: dev/measure.sh [seconds]
set -eu
. "$(dirname -- "$0")/env.sh"

secs=${1:-30}
pid=$(dev_pid) || { echo "keine Dev-Instanz" >&2; exit 1; }
hz=$(getconf CLK_TCK)

cpu_ticks() { awk '{ print $14 + $15 }' "/proc/$pid/stat"; }
switches() { awk '/^(voluntary|nonvoluntary)_ctxt_switches/ { s += $2 } END { print s }' "/proc/$pid/status"; }

t0=$(cpu_ticks)
w0=$(switches)
sleep "$secs"
t1=$(cpu_ticks)
w1=$(switches)

rss=$(awk '/^VmRSS/ { print $2 }' "/proc/$pid/status")
start=$(sed -n 's/.*first frame presented elapsed_ms=\([0-9]*\).*/\1/p' "$LOG_FILE" | head -n 1)
cpu=$(awk -v d="$((t1 - t0))" -v hz="$hz" -v s="$secs" 'BEGIN { printf "%.2f", d / hz / s * 100 }')

echo "PID:                     $pid"
echo "RSS:                     $((rss / 1024)) MiB ($rss KiB)"
echo "CPU im Leerlauf (${secs} s):  $cpu % ($((t1 - t0)) Ticks bei $hz Hz)"
echo "Kontextwechsel (${secs} s):   $((w1 - w0))"
echo "Start bis erstes Frame:  ${start:-?} ms"
