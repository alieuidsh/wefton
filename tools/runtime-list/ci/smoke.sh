#!/bin/sh
# CI smoke check for one runtime-list candidate row.
#
# The pipeline runs this after the candidate probe with the candidate binary
# in RUNTIME_BINARY (plus RUNTIME_ID and RUNTIME_VERSION for reporting).
# The check is one `--version` call inside bubblewrap, the same sandbox
# family as the candidate probe: unshared namespaces (user, pid, net, ipc,
# uts, cgroup), read-only host binds, no network, `--die-with-parent` and
# `--new-session`. A non-zero exit fails the row.
#
# A vendor binary never runs as root and never sees sudo here: this script
# refuses uid 0, the sandbox maps only the calling user (set-user-id bits
# grant nothing inside a user namespace), the environment is cleared, and
# the workflow drops the runner's passwordless sudoers before any vendor
# step runs.
#
# Dry run (no token, no binary needed):
#   DRY_RUN=1 smoke.sh
#   smoke.sh --dry-run
# prints the check that would run and exits 0 without executing anything.
set -eu

dry_run=0
if [ "${DRY_RUN:-0}" = "1" ]; then
  dry_run=1
elif [ "${1:-}" = "--dry-run" ]; then
  dry_run=1
  shift
fi

if [ "$dry_run" = "1" ]; then
  echo "smoke.sh dry run: would check RUNTIME_BINARY='${RUNTIME_BINARY:-unset}' RUNTIME_ID='${RUNTIME_ID:-unset}' RUNTIME_VERSION='${RUNTIME_VERSION:-unset}' with --version inside bwrap"
  exit 0
fi

if [ -z "${RUNTIME_BINARY:-}" ]; then
  echo "smoke.sh: RUNTIME_BINARY is required" >&2
  exit 2
fi
if [ ! -x "$RUNTIME_BINARY" ]; then
  echo "smoke.sh: not executable: $RUNTIME_BINARY" >&2
  exit 2
fi
case "$RUNTIME_BINARY" in
  /*) ;;
  *) echo "smoke.sh: RUNTIME_BINARY must be an absolute path" >&2; exit 2 ;;
esac
if [ "$(id -u)" = "0" ]; then
  echo "smoke.sh: refusing to run a vendor binary as root" >&2
  exit 1
fi
if ! command -v bwrap >/dev/null 2>&1; then
  echo "smoke.sh: bwrap is required" >&2
  exit 1
fi
exec bwrap \
  --unshare-all \
  --die-with-parent \
  --new-session \
  --clearenv \
  --setenv PATH /usr/bin:/bin \
  --ro-bind /usr /usr \
  --ro-bind-try /bin /bin \
  --ro-bind-try /sbin /sbin \
  --ro-bind-try /lib /lib \
  --ro-bind-try /lib64 /lib64 \
  --ro-bind /etc /etc \
  --dev /dev \
  --proc /proc \
  --tmpfs /tmp \
  --dir /sandbox \
  --ro-bind "$RUNTIME_BINARY" /sandbox/binary \
  /sandbox/binary --version
