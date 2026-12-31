#!/bin/sh
# CI setup wrapper for the runtime-list candidate probe.
#
# The pipeline adapter appends the product's candidate-probe selection, so
# this script receives the wefton binary as its first argument followed by
# probe flags: setup.sh <wefton-binary> --candidate-probe ...
# It runs the probe and nothing else; the candidate job is read-only.
#
# Dry run (no token, no build needed):
#   DRY_RUN=1 setup.sh <wefton-binary> [args...]
#   setup.sh --dry-run <wefton-binary> [args...]
# prints the command that would run and exits 0 without executing anything.
set -eu

dry_run=0
if [ "${DRY_RUN:-0}" = "1" ]; then
  dry_run=1
elif [ "${1:-}" = "--dry-run" ]; then
  dry_run=1
  shift
fi

if [ "$dry_run" = "1" ]; then
  echo "setup.sh dry run: would exec: $*"
  exit 0
fi

if [ "$#" -lt "1" ]; then
  echo "setup.sh: a wefton binary path is required" >&2
  exit 2
fi

binary="$1"
shift
if [ ! -x "$binary" ]; then
  echo "setup.sh: not executable: $binary" >&2
  exit 2
fi
# The candidate job has no installed data folder. Use a private,
# disposable sandbox selection, never the runner's own setup answers.
umask 077
probe=$(mktemp -d)
trap 'rm -rf -- "$probe"' EXIT
export HOME="$probe" TMPDIR="$probe"
printf '%s\n' '{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","network":"none"}' > "$probe/sandbox.json"
if [ "${RUNTIME_ID:-}" = pi.pi ]; then
  # Offline test fixture only. No API route, network, sign-in or billing.
  printf '%s\n' '{"answers":{"allowApiKeyModels":"on"}}' > "$probe/context.json"
fi
"$binary" setup --data-dir "$probe" "$@"
