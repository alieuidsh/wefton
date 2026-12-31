#!/usr/bin/env bash
set -euo pipefail
{ printf '%s' "${1-}"; shift || :; printf '\t%s' "$@"; printf '\n'; } >> "$FAKE_LOG"
# Reconstruct the call from the last log line for dispatch.
line=$(tail -n 1 "$FAKE_LOG")
case "$line" in
  $'image\texists\t'*) exit "${FAKE_IMAGE_EXISTS:-0}" ;;
  $'image\tinspect\t'*) if ((${FAKE_INSPECT_EXIT:-0})); then exit "$FAKE_INSPECT_EXIT"; fi; echo 'sha256:fakeimage' ;;
  $'build\t'*) exit 0 ;;
  $'run\t'*'cargo fetch --locked'*) exit "${FAKE_FETCH_EXIT:-0}" ;;
  $'run\t'*$'\tcargo\tfetch\t--locked'*) exit "${FAKE_FETCH_EXIT:-0}" ;;
  $'run\t'*'--network=none'*) printf 'release: 1.99.1\nwefton 0.1.0\nbinary-bytes 123\n'; exit "${FAKE_PHASE2_EXIT:-0}" ;;
  *) echo "fake-podman: unexpected $line" >&2; exit 99 ;;
esac
