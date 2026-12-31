#!/bin/sh
# The fresh-install rehearsal: from nothing to working.
# One command, no root, no network beyond its own 127.0.0.1 stub server.
# Needs bwrap, nsenter, git, cargo (warm cache) and python3 on PATH.
# Passes only when every leg of its release list is seen.
# Usage: sh scripts/tests/fresh-rehearsal.sh [--only LEG...] [--report FILE]
#          [--table FILE] [--hand-record FILE...] [--package ARCHIVE] [--network-dir DIR]
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
exec python3 "$root/tools/release/fresh_rehearsal.py" "$@"
