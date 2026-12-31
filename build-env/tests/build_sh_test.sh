#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
repo="$tmp/repo with space"
mkdir -p "$repo/build-env/linux"
git -C "$repo" init -q
printf 'lock\n' > "$repo/Cargo.lock"
printf 'FROM scratch\n' > "$repo/build-env/linux/Containerfile"
git -C "$repo" add .
git -C "$repo" -c user.name=t -c user.email=t@example.invalid commit -qm seed
sha=$(git -C "$repo" rev-parse HEAD)
export PODMAN="$root/build-env/tests/fake-podman.sh" FAKE_LOG="$tmp/calls"
script="$root/build-env/linux/build.sh"
work="$tmp/build dir"
pass=0; fail=0
check() { local name=$1; shift; if "$@"; then echo "PASS $name"; pass=$((pass+1)); else echo "FAIL $name"; fail=$((fail+1)); fi; }
contains() { grep -Fq -- "$2" "$1"; }
run_build() { bash "$script" --repo "$repo" --workdir "$work" "$@" > "$tmp/output" 2>&1; }
: > "$FAKE_LOG"
run_build --require-all "$sha"
grep -- '--network=none' "$FAKE_LOG" > "$tmp/phase2"
grep -F 'cargo' "$FAKE_LOG" | grep -F 'fetch' > "$tmp/fetch"
check one_offline_run test "$(wc -l < "$tmp/phase2")" -eq 1
for arg in --rm --cpus=2 --memory=4g --memory-swap=4g --pids-limit=512 :/src:ro wefton-cargo-registry:/usr/local/cargo/registry CARGO_TARGET_DIR=/target CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 CARGO_NET_OFFLINE=true GIT_CONFIG_VALUE_0=/src; do
  check "phase2_$arg" contains "$tmp/phase2" "$arg"
done
check phase2_target contains "$tmp/phase2" $'\t-v\t/target\t'
check phase2_nice contains "$tmp/phase2" $'nice\t-n\t19'
check phase2_check contains "$tmp/phase2" 'cargo run --quiet --frozen -p xtask -- check --frozen'
check phase2_require_all contains "$tmp/phase2" 'check --frozen --require-all'
check phase2_build contains "$tmp/phase2" 'cargo build --frozen -p wefton --release --features pdf'
for arg in --rm --cpus=2 --memory=4g --memory-swap=4g --pids-limit=512; do check "fetch_$arg" contains "$tmp/fetch" "$arg"; done
check fetch_command contains "$tmp/fetch" $'cargo\tfetch\t--locked'
check fetch_online bash -c '! grep -Fq -- --network=none "$1"' _ "$tmp/fetch"
record="$work/$sha/record.txt"
check record_exists test -f "$record"
for line in "sha: $sha" 'image_id: sha256:fakeimage' 'wefton_version: wefton 0.1.0' 'binary_bytes: 123' 'phase2_exit: 0'; do check "record_$line" contains "$record" "$line"; done
check source_mount_one_field awk -F '\t' -v expected="$work/$sha/src:/src:ro" '{for(i=1;i<=NF;i++) if ($i==expected) found=1} END {exit !found}' "$tmp/phase2"
status=0; FAKE_INSPECT_EXIT=3 run_build "$sha" || status=$?
check inspect_failure_exit test "$status" -eq 0
check inspect_failure_record contains "$record" 'image_id: unknown'
: > "$FAKE_LOG"
status=0; FAKE_FETCH_EXIT=7 run_build "$sha" || status=$?
check fetch_exit test "$status" -eq 7
check fetch_no_phase2 bash -c '! grep -Fq -- --network=none "$1"' _ "$FAKE_LOG"
check fetch_record contains "$record" 'phase2_exit: NOT_RUN'
status=0; FAKE_PHASE2_EXIT=5 run_build "$sha" || status=$?
check phase2_exit test "$status" -eq 5
check phase2_record contains "$record" 'phase2_exit: 5'
: > "$FAKE_LOG"
FAKE_IMAGE_EXISTS=1 run_build "$sha"
check image_build contains "$FAKE_LOG" 'build-env/linux/Containerfile'
printf 'dirty\n' > "$work/$sha/src/untracked"
status=0; run_build "$sha" || status=$?
check dirty_clone test "$status" -eq 2
status=0; run_build does-not-exist || status=$?
check unknown_commit test "$status" -eq 2
if ((fail)); then echo "build_sh_test: FAIL $fail of $((pass+fail))"; exit 1; fi
echo "build_sh_test: PASS $pass assertions"
