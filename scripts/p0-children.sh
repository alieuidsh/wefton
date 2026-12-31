#!/bin/sh
# After a full `cargo test` run, list leftover processes
# carrying the per-run marker (WEFTON_P0_MARKER). Reports 0 when clean.
# Usage: scripts/p0-children.sh
# Exit 0 with "p0-children: 0" when none remain; exit 1 listing only the
# PID of each leftover otherwise.
set -u
marker="WEFTON_P0_MARKER"
count=0
for dir in /proc/[0-9]*; do
    pid=${dir#/proc/}
    # Match a NUL-delimited environment entry. Redirect errors first so a
    # process disappearing during the scan does not emit a diagnostic.
    if grep -zq "^${marker}=" 2>/dev/null < "$dir/environ"; then
        printf 'leftover pid %s\n' "$pid"
        count=$((count + 1))
    fi
done
echo "p0-children: $count"
if [ "$count" -ne 0 ]; then
    exit 1
fi
exit 0
