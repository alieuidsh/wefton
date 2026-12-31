#!/bin/sh
# Check a packaged build: scripts/release-check.sh <archive> [--only <check>]
set -eu
[ "$#" -ge 1 ] || { echo 'usage: release-check.sh <archive> [--only <check>]... [--report <file>]' >&2; exit 2; }
exec python3 "$(dirname -- "$0")/../tools/release/release_check.py" "$@"
