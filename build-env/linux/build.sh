#!/usr/bin/env bash
set -euo pipefail

usage() { echo 'usage: build.sh [--repo <path>] [--workdir <dir>] [--require-all] <commit>' >&2; exit 2; }
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo=''
workdir=''
require_all=''
while (($#)); do
  case "$1" in
    --repo) (($# >= 2)) || usage; repo=$2; shift 2 ;;
    --workdir) (($# >= 2)) || usage; workdir=$2; shift 2 ;;
    --require-all) require_all=' --require-all'; shift ;;
    --*) usage ;;
    *) break ;;
  esac
done
(($# == 1)) || usage
repo=${repo:-$(git -C "$script_dir" rev-parse --show-toplevel)}
repo=$(cd -- "$repo" && pwd)
workdir=${workdir:-${WEFTON_BUILD_ROOT:-"$repo/../build"}}
if ! sha=$(git -C "$repo" rev-parse --verify "$1^{commit}" 2>/dev/null); then
  echo "unknown commit: $1" >&2; exit 2
fi
mkdir -p -- "$workdir/$sha"
workdir=$(cd -- "$workdir" && pwd)
clone="$workdir/$sha/src"
if [[ -e "$clone" ]]; then
  if [[ $(git -C "$clone" rev-parse HEAD 2>/dev/null || :) != "$sha" ]]; then
    echo 'reused clone has the wrong HEAD' >&2; exit 2
  fi
  if [[ -n $(git -C "$clone" status --porcelain) ]]; then
    echo 'reused clone is dirty' >&2; exit 2
  fi
else
  git clone --no-hardlinks --quiet "$repo" "$clone"
  git -C "$clone" checkout --quiet --detach "$sha"
fi
podman=${PODMAN:-podman}
image=wefton-builder:rust-1.99.1
host_clone=$clone
case $(uname -s) in
  MINGW*|MSYS*) export MSYS_NO_PATHCONV=1; host_clone=$(cygpath -m "$clone") ;;
esac
if ! "$podman" image exists "$image"; then
  "$podman" build -t "$image" -f "$host_clone/build-env/linux/Containerfile" "$host_clone/build-env/linux"
fi
common=(--rm --cpus=2 --memory=4g --memory-swap=4g --pids-limit=512
  -v "$host_clone:/src:ro" -v wefton-cargo-registry:/usr/local/cargo/registry -w /src
  -e GIT_CONFIG_COUNT=1 -e GIT_CONFIG_KEY_0=safe.directory -e GIT_CONFIG_VALUE_0=/src)
log="$workdir/$sha/phase2.log"
: > "$log"
phase1_exit=0
start=$SECONDS
"$podman" run "${common[@]}" "$image" cargo fetch --locked || phase1_exit=$?
phase1_seconds=$((SECONDS-start))
phase2_exit=NOT_RUN
phase2_seconds=0
if ((phase1_exit == 0)); then
  start=$SECONDS
  phase2_exit=0
  "$podman" run "${common[@]}" --network=none -v /target \
    -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS=2 -e RUST_TEST_THREADS=2 -e CARGO_NET_OFFLINE=true \
    "$image" nice -n 19 sh -c "set -e; rustc -Vv; cargo run --quiet --frozen -p xtask -- check --frozen$require_all; cargo build --frozen -p wefton --release --features pdf; /target/release/wefton --version; echo \"binary-bytes \$(wc -c < /target/release/wefton)\"" > "$log" 2>&1 || phase2_exit=$?
  phase2_seconds=$((SECONDS-start))
fi
lock_hash=$(sha256sum "$clone/Cargo.lock" 2>/dev/null | awk '{print $1}') || lock_hash=unknown
lock_hash=${lock_hash:-unknown}
image_id=$("$podman" image inspect --format '{{.Id}}' "$image" 2>/dev/null) || image_id=unknown
image_id=${image_id:-unknown}
rustc=$(grep -m1 '^release:' "$log" || :); rustc=${rustc:-unknown}
version=$(grep -m1 '^wefton ' "$log" || :); version=${version:-unknown}
bytes=$(sed -n 's/^binary-bytes //p' "$log" | head -n 1 || :); bytes=${bytes:-unknown}
record="$workdir/$sha/record.txt"
{
  echo "sha: $sha"
  echo "date_utc: $(date -u '+%Y-%m-%dT%H:%M:%SZ')"
  echo "cargo_lock_sha256: $lock_hash"
  echo "image_id: $image_id"
  echo "phase1_exit: $phase1_exit"
  echo "phase1_seconds: $phase1_seconds"
  echo "phase2_exit: $phase2_exit"
  echo "phase2_seconds: $phase2_seconds"
  echo "rustc: $rustc"
  echo "wefton_version: $version"
  echo "binary_bytes: $bytes"
  echo 'phase2_tail:'
  tail -n 60 "$log"
} > "$record"
echo "$record"
if ((phase1_exit != 0)); then exit "$phase1_exit"; fi
exit "$phase2_exit"
