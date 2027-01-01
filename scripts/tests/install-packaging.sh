#!/bin/sh
# Packaging and install checks with fixture binaries (no engine build).
# The package name is made from the binary's `version --json` answer, never
# matched against it; every refusal names its cause; install.sh verifies
# the download before it runs anything.
set -eu
umask 022
root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
need() { command -v "$1" >/dev/null 2>&1 || { echo "need $1 for $2" >&2; exit 2; }; }
need python3 'the fixture envelope'
need objdump 'the glibc floor leg'
tmp=$(mktemp -d /tmp/wefton-packaging.XXXXXX)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
append_pins() {
    printf 'WEFTON-GHA-PINS1' >> "$1"
    # shellcheck disable=SC2086
    python3 -c 'import struct,sys; sys.stdout.buffer.write(struct.pack("<QQ", *map(int, sys.argv[1:])))' $2 >> "$1"
}
# mock_wefton <path> <version> <commit12> <describe> <true|false> <engine-json> <sequence>
mock_wefton() {
    json="{\"version\":\"$2\",\"git\":{\"commit\":\"$3\",\"describe\":\"$4\"},\"browser\":{\"builtIn\":$5,\"engine\":$6},\"listSequence\":$7}"
    cat > "$1" <<EOF
#!/bin/sh
if [ "\${1-}" = version ] && [ "\${2-}" = --json ]; then printf '%s' '$json'; exit 0; fi
if [ "\${1-}" = version ]; then echo '$2; test fixture'; exit 0; fi
[ "\${1-}" = --version ] || exit 2
echo 'wefton $2'
exit 0
EOF
    chmod +x "$1"
}
make_envelope() {
    python3 - "$1" "$2" <<'EOF'
import base64, json, sys
payload = base64.b64encode(json.dumps({"sequence": int(sys.argv[2]), "schema": 1}).encode()).decode()
json.dump({"key_id": "mock-test", "payload": payload, "signature": "mock"}, open(sys.argv[1], 'w'))
EOF
}

# A scratch checkout: the script under test, the notices it stages, a
# version, an engine name, and a test envelope the mock verifier accepts.
mkdir -p "$tmp/mock/scripts" "$tmp/mock/assets" "$tmp/mock/crates/gateway" "$tmp/mock/crates/wefton/src" "$tmp/mock-tools"
cp "$root/scripts/package-release.sh" "$tmp/mock/scripts/"
mkdir -p "$tmp/mock/tools/release"
cp "$root/tools/release/release_package.py" "$tmp/mock/tools/release/"
cp "$root/scripts/check-floor-coverage.sh" "$tmp/mock/scripts/"
mkdir -p "$tmp/mock/crates/artifacts/data" "$tmp/mock/crates/contracts/assets" "$tmp/mock/tools/runtime-list"
cp "$root/crates/artifacts/data/reviewed_releases.json" "$tmp/mock/crates/artifacts/data/"
cp "$root/crates/contracts/assets/runtime-list-floor.json" "$tmp/mock/crates/contracts/assets/"
cp "$root/tools/runtime-list/clis.json" "$root/tools/runtime-list/floor.json" "$tmp/mock/tools/runtime-list/"
cp "$root/install.sh" "$tmp/mock/"
touch "$tmp/mock/NOTICE" "$tmp/mock/LICENSE" "$tmp/mock/crates/gateway/LICENSE" "$tmp/mock/crates/gateway/NOTICE"
cp "$root/crates/wefton/src/browser_embedded.rs" "$tmp/mock/crates/wefton/src/"
printf '[workspace.package]\nversion = "0.0.0-test"\n' > "$tmp/mock/Cargo.toml"
make_envelope "$tmp/mock/assets/runtime-list.envelope.json" 7
cat > "$tmp/mock-tools/cargo" <<'BIN'
#!/bin/sh
echo "$*" >> "${MOCK_CARGO_LOG-/dev/null}"
case "$*" in
    *check-notice*) last=; for a in "$@"; do case "$a" in --*) ;; *) last=$a;; esac; done; echo 'licence texts' > "$last" ;;
    *check-release-features*) exit 0 ;;
    *) echo '4567 1234' ;;
esac
BIN
chmod +x "$tmp/mock-tools/cargo"
mock_id() { env WEFTON_BUILD_COMMIT=abcdef012345 WEFTON_BUILD_DESCRIBE=v0.0.0-test "$@"; }

# A foreign envelope is refused by the real verifier, even in a scratch
# checkout (the Cargo wrapper points the real verifier at this checkout).
mkdir -p "$tmp/unsigned/scripts" "$tmp/unsigned/assets" "$tmp/unsigned-tools"
cp "$root/scripts/package-release.sh" "$tmp/unsigned/scripts/"
printf '[workspace.package]\nversion = "0.0.0-test"\n' > "$tmp/unsigned/Cargo.toml"
printf '{}\n' > "$tmp/unsigned/assets/runtime-list.envelope.json"
mkdir -p "$tmp/release/bin"
mock_wefton "$tmp/release/bin/wefton" 0.0.0-test abcdef012345 v0.0.0-test false null 7
cat > "$tmp/unsigned-tools/cargo" <<'BIN'
#!/bin/sh
command=$1
shift
exec "$REAL_CARGO" "$command" --manifest-path "$REAL_MANIFEST" "$@"
BIN
chmod +x "$tmp/unsigned-tools/cargo"
if mock_id REAL_CARGO=$(command -v cargo) REAL_MANIFEST="$root/Cargo.toml" PATH="$tmp/unsigned-tools:$PATH" \
    "$tmp/unsigned/scripts/package-release.sh" "$tmp/release" "$tmp/unsigned-dist" >"$tmp/unsigned.log" 2>&1; then
    echo 'packaging accepted an unsigned runtime list' >&2
    exit 1
fi
grep -q 'runtime_list_rejected' "$tmp/unsigned.log"
test ! -e "$tmp/unsigned-dist/SHA256SUMS"
# A scratch checkout with no asset at all must also be refused.
mkdir -p "$tmp/noasset/scripts"
cp "$root/scripts/package-release.sh" "$tmp/noasset/scripts/"
if "$tmp/noasset/scripts/package-release.sh" "$tmp/release" "$tmp/noasset-dist" >"$tmp/noasset.log" 2>&1; then
    echo 'packaging accepted a missing runtime list' >&2
    exit 1
fi
grep -q 'runtime_list_rejected' "$tmp/noasset.log"
test ! -e "$tmp/noasset-dist/SHA256SUMS"

# The happy path: the release folder is just called `release`; the package
# name is made from the binary's answer.
mkdir -p "$tmp/ok/release/bin"
mock_wefton "$tmp/ok/release/bin/wefton" 0.0.0-test abcdef012345 v0.0.0-test false null 7
cat "$tmp/mock/assets/runtime-list.envelope.json" >> "$tmp/ok/release/bin/wefton"
append_pins "$tmp/ok/release/bin/wefton" '4567 1234'
# A verified envelope and matching binary cannot publish against a drifting floor.
cp -R "$tmp/mock" "$tmp/bad-floor"
printf '\n' >> "$tmp/bad-floor/tools/runtime-list/floor.json"
if mock_id WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/bad-floor/scripts/package-release.sh" "$tmp/ok/release" "$tmp/bad-floor-dist" >"$tmp/bad-floor.log" 2>&1; then
    echo 'packaging accepted a drifting follower floor' >&2
    exit 1
fi
grep -q 'The follower floor twin differs from the compiled floor' "$tmp/bad-floor.log"
test ! -e "$tmp/bad-floor-dist/SHA256SUMS"
mock_id MOCK_CARGO_LOG="$tmp/ok-calls.log" WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock/scripts/package-release.sh" "$tmp/ok/release" "$tmp/ok-dist" >"$tmp/ok.log" 2>&1
madename=wefton-0.0.0-test-x86_64-unknown-linux-gnu-no-browser-test
test -f "$tmp/ok-dist/$madename.tar.gz"
test -f "$tmp/ok-dist/SHA256SUMS"
test -f "$tmp/ok-dist/runtime-list.json"
test -f "$tmp/ok-dist/install.sh"
grep -q 'not looked at' "$tmp/ok.log"
# A no-browser package leaves the engine legs out: engine-only texts are
# not rendered and the engine binary is not asked.
grep -q 'check-notice --texts .* --without-browser' "$tmp/ok-calls.log"
grep -q 'check-notice --verify-texts .* --without-browser' "$tmp/ok-calls.log"
grep -q -- '--engine-bin' "$tmp/ok-calls.log" && { echo 'packaging asked the engine of a no-browser binary' >&2; exit 1; }
# A user downloads the archive, SHA256SUMS and install.sh from the release
# (downloads lose the executable bit), checks both files as the READMEs say,
# and only then installs with the shipped script.
cmp "$root/install.sh" "$tmp/ok-dist/install.sh"
test -x "$tmp/ok-dist/install.sh"
grep -q '^[0-9a-f]\{64\}  install.sh$' "$tmp/ok-dist/SHA256SUMS"
(cd "$tmp/ok-dist" && sha256sum -c SHA256SUMS >/dev/null)
mkdir "$tmp/download"
mockball=$madename.tar.gz
for f in "$mockball" SHA256SUMS install.sh; do cp "$tmp/ok-dist/$f" "$tmp/download/"; done
chmod -x "$tmp/download/install.sh"
(cd "$tmp/download" && sha256sum --ignore-missing -c SHA256SUMS) > "$tmp/download-check.log"
grep -qx "$mockball: OK" "$tmp/download-check.log"
grep -qx 'install.sh: OK' "$tmp/download-check.log"
(cd "$tmp/download" && sh install.sh --archive "$mockball" --sums SHA256SUMS --prefix "$tmp/download-prefix") > "$tmp/first-install.log"
if grep -q 'When all running turns finish' "$tmp/first-install.log"; then
    echo 'first install reported an update' >&2
    exit 1
fi
"$tmp/download-prefix/bin/wefton" --version | grep -q 'wefton 0.0.0-test'
grep -q 'wefton setup' "$tmp/first-install.log"
# An update must tell a person how to restart a runner after its turn ends.
(cd "$tmp/download" && sh install.sh --archive "$mockball" --sums SHA256SUMS --prefix "$tmp/download-prefix") > "$tmp/update-guidance.log"
grep -q 'Updated wefton' "$tmp/update-guidance.log"
grep -q 'No further setup is needed' "$tmp/update-guidance.log"
if grep -q 'wefton setup' "$tmp/update-guidance.log"; then
    echo 'upgrade repeated first-install instructions' >&2
    exit 1
fi
grep -q 'When all running turns finish' "$tmp/update-guidance.log"
grep -Fqx "'$tmp/download-prefix/bin/wefton' runner stop --keep-auto-start --project \"\$PROJECT\" && '$tmp/download-prefix/bin/wefton' runner start --project \"\$PROJECT\"" "$tmp/update-guidance.log"
# The printed command must work from another directory, even with a quote in
# a relative prefix. Replace the fixture with a recorder before running it.
(umask 0002; cd "$tmp/download" && sh install.sh --archive "$mockball" --sums SHA256SUMS --prefix "../prefix'quoted") >/dev/null
(umask 0002; cd "$tmp/download" && sh install.sh --archive "$mockball" --sums SHA256SUMS --prefix "../prefix'quoted") > "$tmp/quoted-update.log"
cat > "$tmp/prefix'quoted/bin/wefton" <<'BIN'
#!/bin/sh
printf '%s\n' "$*" >> "$UPDATEWALK_TRACE"
BIN
chmod +x "$tmp/prefix'quoted/bin/wefton"
grep ' runner stop ' "$tmp/quoted-update.log" > "$tmp/quoted-command"
(cd / && PROJECT=project_test UPDATEWALK_TRACE="$tmp/trace" sh "$tmp/quoted-command")
printf '%s\n' 'runner stop --keep-auto-start --project project_test' 'runner start --project project_test' > "$tmp/expected-trace"
cmp "$tmp/expected-trace" "$tmp/trace"
# A changed install.sh fails that check, so the documented flow stops before
# running it.
mkdir "$tmp/download-bad"
for f in "$mockball" SHA256SUMS install.sh; do cp "$tmp/download/$f" "$tmp/download-bad/"; done
echo '# changed after release' >> "$tmp/download-bad/install.sh"
if (cd "$tmp/download-bad" && sha256sum --ignore-missing -c SHA256SUMS) > "$tmp/download-bad.log" 2>&1; then
    echo 'a changed install.sh passed the checksum check' >&2
    exit 1
fi
grep -q '^install.sh: FAILED' "$tmp/download-bad.log"

# A binary that does not embed the verified list is refused.
mkdir -p "$tmp/bad/release/bin"
mock_wefton "$tmp/bad/release/bin/wefton" 0.0.0-test abcdef012345 v0.0.0-test false null 7
if mock_id WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock/scripts/package-release.sh" "$tmp/bad/release" "$tmp/bad-dist" >"$tmp/bad.log" 2>&1; then
    echo 'packaging accepted a binary that does not embed the runtime list' >&2
    exit 1
fi
grep -q 'runtime_list_rejected' "$tmp/bad.log"
grep -q 'does not embed the verified runtime list' "$tmp/bad.log"
test ! -e "$tmp/bad-dist/install.sh"
test ! -e "$tmp/bad-dist/SHA256SUMS"
# A release with no wefton binary is refused.
mkdir -p "$tmp/nobin/release"
if mock_id WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock/scripts/package-release.sh" "$tmp/nobin/release" "$tmp/nobin-dist" >"$tmp/nobin.log" 2>&1; then
    echo 'packaging accepted a release with no wefton binary' >&2
    exit 1
fi
grep -q 'has no bin/wefton' "$tmp/nobin.log"
test ! -e "$tmp/nobin-dist/SHA256SUMS"
# All these binaries carry the correct snapshot. None may be packaged:
# the embedded workflow IDs must equal the verified pins, exactly once.
mkdir -p "$tmp/pins/release/bin"
for ids in missing '0 1234' '4567 0' '4568 1234' '4567 1235' duplicate; do
    candidate="$tmp/pins/release/bin/wefton"
    mock_wefton "$candidate" 0.0.0-test abcdef012345 v0.0.0-test false null 7
    cat "$tmp/mock/assets/runtime-list.envelope.json" >> "$candidate"
    case "$ids" in
        missing) ;;
        duplicate) append_pins "$candidate" '0 0'; append_pins "$candidate" '4567 1234' ;;
        *) append_pins "$candidate" "$ids" ;;
    esac
    if mock_id WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
        PATH="$tmp/mock-tools:$PATH" "$tmp/mock/scripts/package-release.sh" "$tmp/pins/release" "$tmp/pins-dist" >"$tmp/pins.log" 2>&1; then
        echo "packaging accepted invalid workflow IDs ($ids)" >&2
        exit 1
    fi
    grep -q 'does not hold the verified workflow pins' "$tmp/pins.log"
    test ! -e "$tmp/pins-dist/SHA256SUMS"
done
# Each part of the whole answer is compared: a version, a commit, an
# engine, or a list that is not the tree's refuses the package.
mkdir -p "$tmp/mismatch/release/bin"
candidate="$tmp/mismatch/release/bin/wefton"
mock_wefton "$candidate" 9.9.9 abcdef012345 v0.0.0-test false null 7
cat "$tmp/mock/assets/runtime-list.envelope.json" >> "$candidate"
append_pins "$candidate" '4567 1234'
if mock_id WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock/scripts/package-release.sh" "$tmp/mismatch/release" "$tmp/mismatch-dist" >"$tmp/mismatch.log" 2>&1; then
    echo 'packaging accepted another version than the tree' >&2
    exit 1
fi
grep -q 'another version than the tree' "$tmp/mismatch.log"
mock_wefton "$candidate" 0.0.0-test 000000000000 v0.0.0-test false null 7
cat "$tmp/mock/assets/runtime-list.envelope.json" >> "$candidate"
append_pins "$candidate" '4567 1234'
if mock_id WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock/scripts/package-release.sh" "$tmp/mismatch/release" "$tmp/mismatch-dist" >"$tmp/mismatch.log" 2>&1; then
    echo 'packaging accepted another commit than the build' >&2
    exit 1
fi
grep -q 'another commit than the build' "$tmp/mismatch.log"
mock_wefton "$candidate" 0.0.0-test abcdef012345 v0.0.0-test true '"evil 9.9 (built in)"' 7
cat "$tmp/mock/assets/runtime-list.envelope.json" >> "$candidate"
append_pins "$candidate" '4567 1234'
if mock_id WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock/scripts/package-release.sh" "$tmp/mismatch/release" "$tmp/mismatch-dist" >"$tmp/mismatch.log" 2>&1; then
    echo 'packaging accepted another engine than the tree' >&2
    exit 1
fi
grep -q 'another engine than the tree' "$tmp/mismatch.log"
mock_wefton "$candidate" 0.0.0-test abcdef012345 v0.0.0-test false null 999
cat "$tmp/mock/assets/runtime-list.envelope.json" >> "$candidate"
append_pins "$candidate" '4567 1234'
if mock_id WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock/scripts/package-release.sh" "$tmp/mismatch/release" "$tmp/mismatch-dist" >"$tmp/mismatch.log" 2>&1; then
    echo 'packaging accepted another signed list than the tree' >&2
    exit 1
fi
grep -q 'another signed list than the tree' "$tmp/mismatch.log"
# The archive form: the tree carries build-info.txt, the binary answers
# sourceArchive. Without a tag neither side names one, and that agrees.
mock_wefton_archive() {
    if [ -n "$4" ]; then tagfield=",\"tag\":\"$4\""; else tagfield=; fi
    json="{\"version\":\"$2\",\"sourceArchive\":{\"commit\":\"$3\",\"date\":\"$5\"$tagfield},\"browser\":{\"builtIn\":$6,\"engine\":$7},\"listSequence\":$8}"
    cat > "$1" <<EOF
#!/bin/sh
if [ "\${1-}" = version ] && [ "\${2-}" = --json ]; then printf '%s' '$json'; exit 0; fi
if [ "\${1-}" = version ]; then echo '$2; test fixture'; exit 0; fi
[ "\${1-}" = --version ] || exit 2
echo 'wefton $2'
exit 0
EOF
    chmod +x "$1"
}
rm -rf "$tmp/mock-archive"
cp -r "$tmp/mock" "$tmp/mock-archive"
printf '%s||2026-01-02\n' '1234567890abcdef1234567890abcdef12345678' > "$tmp/mock-archive/build-info.txt"
mkdir -p "$tmp/arch/release/bin"
mock_wefton_archive "$tmp/arch/release/bin/wefton" 0.0.0-test 1234567 '' 2026-01-02 false null 7
cat "$tmp/mock/assets/runtime-list.envelope.json" >> "$tmp/arch/release/bin/wefton"
append_pins "$tmp/arch/release/bin/wefton" '4567 1234'
WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock-archive/scripts/package-release.sh" "$tmp/arch/release" "$tmp/arch-dist" >"$tmp/arch.log" 2>&1
test -f "$tmp/arch-dist/wefton-0.0.0-test-x86_64-unknown-linux-gnu-no-browser-test.tar.gz"
printf '%s|tag: v9.9.9|2026-01-02\n' '1234567890abcdef1234567890abcdef12345678' > "$tmp/mock-archive/build-info.txt"
mock_wefton_archive "$tmp/arch/release/bin/wefton" 0.0.0-test 1234567 v9.9.9 2026-01-02 false null 7
cat "$tmp/mock/assets/runtime-list.envelope.json" >> "$tmp/arch/release/bin/wefton"
append_pins "$tmp/arch/release/bin/wefton" '4567 1234'
WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock-archive/scripts/package-release.sh" "$tmp/arch/release" "$tmp/arch-tag-dist" >"$tmp/arch-tag.log" 2>&1
test -f "$tmp/arch-tag-dist/wefton-0.0.0-test-x86_64-unknown-linux-gnu-no-browser-test.tar.gz"
mock_wefton_archive "$tmp/arch/release/bin/wefton" 0.0.0-test 0000000 v9.9.9 2026-01-02 false null 7
cat "$tmp/mock/assets/runtime-list.envelope.json" >> "$tmp/arch/release/bin/wefton"
append_pins "$tmp/arch/release/bin/wefton" '4567 1234'
if WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock-archive/scripts/package-release.sh" "$tmp/arch/release" "$tmp/arch-bad-dist" >"$tmp/arch-bad.log" 2>&1; then
    echo 'packaging accepted another source archive than the tree' >&2
    exit 1
fi
grep -q 'another source archive than the tree' "$tmp/arch-bad.log"
# A browser binary whose engine the tree names packages without
# -no-browser; the shipped-program check runs on the packed file.
engine=$(sed -n 's/.*ENGINE_NAME[^"]*"\([^"]*\)".*/\1/p' "$root/crates/wefton/src/browser_embedded.rs")
[ -n "$engine" ] || { echo 'cannot read the engine name' >&2; exit 1; }
mkdir -p "$tmp/engine/release/bin"
mock_wefton "$tmp/engine/release/bin/wefton" 0.0.0-test abcdef012345 v0.0.0-test true "\"$engine\"" 7
cat "$tmp/mock/assets/runtime-list.envelope.json" >> "$tmp/engine/release/bin/wefton"
append_pins "$tmp/engine/release/bin/wefton" '4567 1234'
mock_id MOCK_CARGO_LOG="$tmp/engine-calls.log" WEFTON_RELEASE_TEST_KEY='mock-test-key:abc' WEFTON_RELEASE_TEST_PINS='4567 1234' \
    PATH="$tmp/mock-tools:$PATH" "$tmp/mock/scripts/package-release.sh" "$tmp/engine/release" "$tmp/engine-dist" >"$tmp/engine.log" 2>&1
test -f "$tmp/engine-dist/wefton-0.0.0-test-x86_64-unknown-linux-gnu-test.tar.gz"
# A browser package keeps both legs: whole texts and the engine binary.
grep -q -- '--engine-bin' "$tmp/engine-calls.log"
grep -q -- '--without-browser' "$tmp/engine-calls.log" && { echo 'packaging dropped the engine texts of a browser binary' >&2; exit 1; }
# A bare name promises the glibc floor: a binary the floor tools cannot
# read is refused instead of packaged as a release.
if mock_id PATH="$tmp/mock-tools:$PATH" "$tmp/mock/scripts/package-release.sh" "$tmp/engine/release" "$tmp/bare-dist" >"$tmp/bare.log" 2>&1; then
    echo 'packaging skipped the floor check for a bare name' >&2
    exit 1
fi
grep -q 'cannot read the binary' "$tmp/bare.log"
test ! -e "$tmp/bare-dist/SHA256SUMS"

# install.sh must leave the future data directory private: with the default
# prefix it creates ~/.local/share/wefton, which setup expects at 0700.
umask 022
HOME="$tmp/home-default" "$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" >/dev/null
[ "$(stat -c %a "$tmp/home-default/.local/share/wefton")" = 700 ] || { echo 'default share dir is not private' >&2; exit 1; }
# A custom prefix is left at the user's modes: the data directory is not there.
"$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$tmp/prefix-mode" >/dev/null
[ "$(stat -c %a "$tmp/prefix-mode/share/wefton")" = 755 ] || { echo 'custom prefix mode changed' >&2; exit 1; }
# Printed setup guidance must preserve shell-sensitive install prefixes.
odd_prefix="$tmp/a'b;\$(false) space"
"$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$odd_prefix" >"$tmp/odd-prefix.log"
next_line=$(sed -n 's/^Next: //p' "$tmp/odd-prefix.log")
assignment=${next_line%% \&\&*}
round_trip=$(PATH=/usr/bin:/bin sh -c "$assignment; printf '%s' \"\$PATH\"")
[ "$round_trip" = "$odd_prefix/bin:/usr/bin:/bin" ] || { echo 'printed PATH lost prefix' >&2; exit 1; }
# A tampered archive fails the checksum before anything is installed.
mkdir "$tmp/download-tampered"
for f in "$mockball" SHA256SUMS install.sh; do cp "$tmp/download/$f" "$tmp/download-tampered/"; done
printf 'tampered' | dd of="$tmp/download-tampered/$mockball" bs=1 seek=10 conv=notrunc status=none
if "$root/install.sh" --archive "$tmp/download-tampered/$mockball" --sums "$tmp/download-tampered/SHA256SUMS" --prefix "$tmp/bad-prefix" >"$tmp/tampered.log" 2>&1; then
    echo 'install passed a tampered archive' >&2
    exit 1
fi
grep -q 'checksum mismatch' "$tmp/tampered.log"
test ! -e "$tmp/bad-prefix/bin/wefton"
# A target that is a folder, or a link to something else than a file, is
# refused with a sentence; a link to a file is replaced.
mkdir -p "$tmp/dir-prefix/bin"
mkdir "$tmp/dir-prefix/bin/wefton"
if "$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$tmp/dir-prefix" >"$tmp/dir-target.log" 2>&1; then
    echo 'install wrote over a folder' >&2
    exit 1
fi
grep -q 'is a folder' "$tmp/dir-target.log"
mkdir -p "$tmp/link-prefix/bin"
ln -s /tmp "$tmp/link-prefix/bin/wefton"
if "$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$tmp/link-prefix" >"$tmp/link-target.log" 2>&1; then
    echo 'install followed a link to a folder' >&2
    exit 1
fi
grep -q 'is a link to something else than a file' "$tmp/link-target.log"
mkdir -p "$tmp/filelink-prefix/bin"
echo old > "$tmp/filelink-prefix/bin/real-file"
ln -s real-file "$tmp/filelink-prefix/bin/wefton"
"$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$tmp/filelink-prefix" >/dev/null
[ -f "$tmp/filelink-prefix/bin/wefton" ] && [ ! -L "$tmp/filelink-prefix/bin/wefton" ]
mkdir -p "$tmp/record-prefix/bin" "$tmp/record-prefix/share/wefton"
printf '#!/bin/sh\necho old\n' > "$tmp/record-prefix/bin/wefton"
chmod +x "$tmp/record-prefix/bin/wefton"
recsum_before=$(sha256sum "$tmp/record-prefix/bin/wefton")
mkdir "$tmp/record-prefix/share/wefton/installed"
if "$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$tmp/record-prefix" >"$tmp/record-target.log" 2>&1; then
    echo 'install wrote over a folder record' >&2
    exit 1
fi
grep -q 'is a folder' "$tmp/record-target.log"
# A refused upgrade leaves the old program whole: same bytes, still runs.
recsum_after=$(sha256sum "$tmp/record-prefix/bin/wefton")
[ "${recsum_after%% *}" = "${recsum_before%% *}" ]
[ "$("$tmp/record-prefix/bin/wefton")" = old ]
[ -z "$(ls -a "$tmp/record-prefix/bin" | grep 'wefton.new' || true)" ]
# A read-only record folder refuses before anything old is touched.
"$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$tmp/ro-prefix" >/dev/null
rosum_before=$(sha256sum "$tmp/ro-prefix/bin/wefton")
chmod 555 "$tmp/ro-prefix/share/wefton"
if "$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$tmp/ro-prefix" >"$tmp/ro-record.log" 2>&1; then
    chmod 755 "$tmp/ro-prefix/share/wefton"
    echo 'install wrote with a read-only record folder' >&2
    exit 1
fi
chmod 755 "$tmp/ro-prefix/share/wefton"
grep -q 'cannot stage the install record' "$tmp/ro-record.log"
rosum_after=$(sha256sum "$tmp/ro-prefix/bin/wefton")
[ "${rosum_after%% *}" = "${rosum_before%% *}" ]
"$tmp/ro-prefix/bin/wefton" --version | grep -q 'wefton 0.0.0-test'
# A full disk refuses before anything is written: the old program stays
# byte-identical, still runs, and no half-written file is left behind.
"$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$tmp/old-prefix" >/dev/null
"$tmp/old-prefix/bin/wefton" --version | grep -q 'wefton 0.0.0-test'
oldsum=$(sha256sum "$tmp/old-prefix/bin/wefton")
oldsum=${oldsum%% *}
mkdir -p "$tmp/small-tools"
cat > "$tmp/small-tools/df" <<'BIN'
#!/bin/sh
echo 'Filesystem 1024-blocks Used Available Capacity Mounted'
echo 'mock 100 99 1 99% /mock'
BIN
chmod +x "$tmp/small-tools/df"
if (cd "$tmp/download" && PATH="$tmp/small-tools:$PATH" sh install.sh --archive "$mockball" --sums SHA256SUMS --prefix "$tmp/old-prefix") >"$tmp/nospace.log" 2>&1; then
    echo 'install passed on a full disk' >&2
    exit 1
fi
grep -q 'not enough free space' "$tmp/nospace.log"
newsum=$(sha256sum "$tmp/old-prefix/bin/wefton")
[ "${newsum%% *}" = "$oldsum" ]
"$tmp/old-prefix/bin/wefton" --version | grep -q 'wefton 0.0.0-test'
[ -z "$(ls -a "$tmp/old-prefix/bin" | grep 'wefton.new' || true)" ]
[ -z "$(ls -a "$tmp/old-prefix/share/wefton" | grep 'installed.new' || true)" ]
# Missing flock refuses with the reason before touching the prefix.
mkdir -p "$tmp/noflock-tools"
for tool in awk basename dirname find head install mkdir mktemp mv rm sed sha256sum sync tar wc df chmod tr readlink cp; do
    if p=$(command -v "$tool" 2>/dev/null); then
        ln -s "$p" "$tmp/noflock-tools/$tool"
    fi
done
if PATH="$tmp/noflock-tools" /bin/sh "$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$tmp/noflock-prefix" >"$tmp/noflock.log" 2>&1; then
    echo 'install passed without flock' >&2
    exit 1
fi
grep -q 'flock is missing' "$tmp/noflock.log"
test ! -e "$tmp/noflock-prefix/bin/wefton"

# A lock that cannot be acquired says another install is at work.
mkdir -p "$tmp/busyflock-tools"
cat > "$tmp/busyflock-tools/flock" <<'BIN'
#!/bin/sh
exit 1
BIN
chmod +x "$tmp/busyflock-tools/flock"
if PATH="$tmp/busyflock-tools:$PATH" sh "$root/install.sh" --archive "$tmp/download/$mockball" --sums "$tmp/download/SHA256SUMS" --prefix "$tmp/busyflock-prefix" >"$tmp/busyflock.log" 2>&1; then
    echo 'install passed while locked' >&2
    exit 1
fi
grep -q 'another install is at work' "$tmp/busyflock.log"
test ! -e "$tmp/busyflock-prefix/bin/wefton"

# A full disk at each writing step, on a small tmpfs in a user namespace
# (the free-space check is told there is room, as if the disk filled
# after it ran): the step fails, the old program stays byte-identical
# and still runs, and no half-written file is left behind.
mkdir -p "$tmp/big-tools"
cat > "$tmp/big-tools/df" <<'BIN'
#!/bin/sh
echo 'Filesystem 1024-blocks Used Available Capacity Mounted'
echo 'mock 1000000 100 999900 1% /mock'
BIN
chmod +x "$tmp/big-tools/df"
if command -v unshare >/dev/null 2>&1 && unshare -rm true 2>/dev/null; then
    for leg in '0 cannot stage the program' '4 cannot stage the install record'; do
        free_kb=${leg%% *}
        want=${leg#* }
        mkdir -p "$tmp/tfs-mnt"
        if ! unshare -rm sh -c '
            mount -t tmpfs -o size=4M tmpfs "$0" || exit 2
            sh "$1" --archive "$2/$3" --sums "$2/SHA256SUMS" --prefix "$0/prefix" >/dev/null || exit 2
            oldsum=$(sha256sum "$0/prefix/bin/wefton"); oldsum=${oldsum%% *}
            oldrec=$(cat "$0/prefix/share/wefton/installed")
            avail=$(df -P -B1K "$0" | awk "NR==2{print \$4}")
            fill=$((avail - '"$free_kb"'))
            dd if=/dev/zero of="$0/fill" bs=1K count="$fill" status=none || exit 2
            if PATH="'"$tmp"'/big-tools:$PATH" sh "$1" --archive "$2/$3" --sums "$2/SHA256SUMS" --prefix "$0/prefix" >"$4" 2>&1; then
                echo "install passed on a full disk (free '"$free_kb"'K)" >&2
                exit 1
            fi
            grep -q "'"$want"'" "$4" || { echo "wrong step failed (free '"$free_kb"'K):"; cat "$4"; exit 1; }
            newsum=$(sha256sum "$0/prefix/bin/wefton"); newsum=${newsum%% *}
            [ "$newsum" = "$oldsum" ] || { echo "old program changed (free '"$free_kb"'K)" >&2; exit 1; }
            [ "$(cat "$0/prefix/share/wefton/installed")" = "$oldrec" ] || { echo "old record changed (free '"$free_kb"'K)" >&2; exit 1; }
            "$0/prefix/bin/wefton" --version | grep -q "wefton 0.0.0-test" || exit 1
            [ -z "$(ls -a "$0/prefix/bin" | grep "wefton.new" || true)" ] || exit 1
            [ -z "$(ls -a "$0/prefix/share/wefton" | grep "installed.new" || true)" ] || exit 1
            umount "$0"
        ' "$tmp/tfs-mnt" "$root/install.sh" "$tmp/download" "$mockball" "$tmp/tfs-leg.log"; then
            echo "tmpfs leg failed (free ${free_kb}K)" >&2
            exit 1
        fi
        rmdir "$tmp/tfs-mnt"
    done
else
    echo 'tmpfs legs: SKIP (no user namespaces here)'
fi
# Prepare two separately checksummed archives (A and B) for stop-and-race tests.
for letter in A B; do
    mkdir -p "$tmp/$letter/bin"
    printf '#!/bin/sh\necho %s\n' "$letter" > "$tmp/$letter/bin/wefton"
    chmod +x "$tmp/$letter/bin/wefton"
    tar -czf "$tmp/$letter.tar.gz" -C "$tmp" "$letter"
    (cd "$tmp" && sha256sum "$letter.tar.gz" > "$letter.sums")
done
# Keep an installed fixture process open across the replacement. This checks
# the installer at its entry point; the full runner walk needs real packages.
python3 - "$root/install.sh" "$tmp" <<'PY'
import os, pathlib, select, subprocess, sys

installer, root = sys.argv[1], pathlib.Path(sys.argv[2])
source = root / 'active-A'
(source / 'bin').mkdir(parents=True)
program = source / 'bin' / 'wefton'
program.write_text('#!/bin/sh\necho ready\nread answer\necho "finished:$answer"\n')
program.chmod(0o755)
subprocess.run(['tar', '-czf', str(root / 'active-A.tar.gz'), '-C', str(root), 'active-A'], check=True, timeout=60)
with (root / 'active-A.sums').open('w') as sums:
    subprocess.run(['sha256sum', 'active-A.tar.gz'], cwd=root, stdout=sums, check=True, timeout=60)
prefix = root / 'active-prefix'
def install(archive, sums):
    subprocess.run(['sh', installer, '--archive', str(root / archive), '--sums', str(root / sums), '--prefix', str(prefix)], check=True, stdout=subprocess.DEVNULL, timeout=120)
install('active-A.tar.gz', 'active-A.sums')
installed = prefix / 'bin' / 'wefton'
old = installed.stat()
child = subprocess.Popen([str(installed)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
try:
    if not select.select([child.stdout], [], [], 15)[0] or child.stdout.readline().strip() != 'ready':
        raise AssertionError('installed fixture did not start')
    install('B.tar.gz', 'B.sums')
    new = installed.stat()
    assert (old.st_dev, old.st_ino) != (new.st_dev, new.st_ino), 'replacement changed the open program in place'
    assert subprocess.check_output([str(installed)], text=True, timeout=15).strip() == 'B'
    out, err = child.communicate('work result\n', timeout=15)
    assert child.returncode == 0 and out.strip() == 'finished:work result', (child.returncode, out, err)
finally:
    if child.poll() is None and child.pid > 1:
        child.kill()
        child.wait(timeout=15)

# A default install shares its record folder with the data folder. Keep
# fixture data and a project file across A then B, without opening sign-ins.
home = root / 'keep-home'
data = home / '.local' / 'share' / 'wefton'
project = root / 'keep-project'
data.mkdir(parents=True)
project.mkdir()
data_file = data / 'wefton.db'
project_file = project / 'work.txt'
data_file.write_bytes(b'fixture data and held message')
project_file.write_bytes(b'fixture project')
env = dict(os.environ, HOME=str(home))
for archive, sums in [('active-A.tar.gz', 'active-A.sums'), ('B.tar.gz', 'B.sums')]:
    subprocess.run(['sh', installer, '--archive', str(root / archive), '--sums', str(root / sums)], env=env, check=True, stdout=subprocess.DEVNULL, timeout=120)
    assert data_file.exists() and data_file.read_bytes() == b'fixture data and held message', 'update changed fixture data'
    assert project_file.exists() and project_file.read_bytes() == b'fixture project', 'update changed fixture project'
PY
line_matches_standing() {
    _p=$1
    [ -f "$_p/bin/wefton" ] || return 0
    _h=$(sha256sum "$_p/bin/wefton"); _h=${_h%% *}
    _real=$(cd "$_p/bin" && pwd -P)/wefton
    grep -Fxq "$_h  $_real" "$_p/share/wefton/installed"
}
# Stop at each of steps (a)-(e), on a first install AND on an upgrade.
# Every stop uses a PATH wrapper that exits cleanly right after the step
# (no signals sent). At every stop the standing program matches a line
# in share/wefton/installed, and the next run cleans leftovers and finishes.
mkdir -p "$tmp/stop-tools"
cat > "$tmp/stop-tools/flock" <<'BIN'
#!/bin/sh
if [ "${STOP_AT-}" = a ]; then exit 91; fi
exec /usr/bin/flock "$@"
BIN
cat > "$tmp/stop-tools/mv" <<'BIN'
#!/bin/sh
case "$*" in
    */share/wefton/installed)
        n=0; [ -f "$STOP_COUNT" ] && n=$(cat "$STOP_COUNT")
        n=$((n + 1)); echo "$n" > "$STOP_COUNT"
        /bin/mv "$@" || exit $?
        if [ "$n" = 1 ] && [ "${STOP_AT-}" = c ]; then exit 93; fi
        if [ "$n" = 2 ] && [ "${STOP_AT-}" = e ]; then exit 95; fi
        exit 0
        ;;
    */bin/wefton)
        /bin/mv "$@" || exit $?
        if [ "${STOP_AT-}" = d ]; then exit 94; fi
        exit 0
        ;;
    *) exec /bin/mv "$@" ;;
esac
BIN
chmod +x "$tmp/stop-tools/flock" "$tmp/stop-tools/mv"
for mode in first upgrade; do
    for step in a c d e; do
        p="$tmp/stop-$mode-$step"
        if [ "$mode" = upgrade ]; then
            sh "$root/install.sh" --archive "$tmp/A.tar.gz" --sums "$tmp/A.sums" --prefix "$p" >/dev/null
        fi
        : > "$tmp/stop-$mode-$step.cnt"
        rc=0
        (umask 0002; STOP_AT=$step STOP_COUNT="$tmp/stop-$mode-$step.cnt" PATH="$tmp/stop-tools:$PATH" \
            sh "$root/install.sh" --archive "$tmp/B.tar.gz" --sums "$tmp/B.sums" --prefix "$p") >"$tmp/stop-$mode-$step.log" 2>&1 || rc=$?
        case "$step:$rc" in
            a:1) grep -q 'another install is at work' "$tmp/stop-$mode-$step.log" ;;
            c:1) grep -q 'cannot write the install record' "$tmp/stop-$mode-$step.log" ;;
            d:1) grep -q 'cannot replace the program' "$tmp/stop-$mode-$step.log" ;;
            e:1) grep -q 'cannot finalize the install record' "$tmp/stop-$mode-$step.log" ;;
            *) echo "stop leg $mode/$step did not stop as planned (rc=$rc)" >&2; cat "$tmp/stop-$mode-$step.log" >&2; exit 1 ;;
        esac
        if ! line_matches_standing "$p"; then
            echo "stop leg $mode/$step left standing program without matching record line" >&2
            exit 1
        fi
        if [ "$step" = c ] && [ "$mode" = upgrade ]; then
            [ "$(wc -l < "$p/share/wefton/installed")" -eq 2 ] || { echo "upgrade step c did not keep old+new lines" >&2; exit 1; }
            [ "$("$p/bin/wefton")" = A ]
        fi
        if [ "$step" = d ] && [ "$mode" = upgrade ]; then
            [ "$(wc -l < "$p/share/wefton/installed")" -eq 2 ] || { echo "upgrade step d did not keep old+new lines" >&2; exit 1; }
            [ "$("$p/bin/wefton")" = B ]
            grep -q 'may have changed' "$tmp/stop-$mode-$step.log" || {
                echo 'replace failure falsely claimed the old program stands' >&2
                exit 1
            }
            grep -q 'When all running turns finish' "$tmp/stop-$mode-$step.log" || {
                echo 'replace failure omitted restart guidance' >&2
                exit 1
            }
        fi
        if [ "$step" = e ]; then
            [ "$(wc -l < "$p/share/wefton/installed")" -eq 1 ] || { echo "step e did not collapse record to one line" >&2; exit 1; }
            [ "$("$p/bin/wefton")" = B ]
            if [ "$mode" = upgrade ]; then
                grep -q 'When all running turns finish' "$tmp/stop-$mode-$step.log" || {
                    echo 'upgrade replaced the program without restart guidance' >&2
                    exit 1
                }
            fi
        fi
        # Next run needs to know nothing and finishes cleanly. It cleans only
        # its own staged files, never another holder's leftover files.
        echo leftover > "$p/bin/.wefton.new.OLD"
        echo leftover > "$p/share/wefton/.installed.new.OLD"
        sh "$root/install.sh" --archive "$tmp/B.tar.gz" --sums "$tmp/B.sums" --prefix "$p" >/dev/null
        [ "$("$p/bin/wefton")" = B ]
        [ "$(wc -l < "$p/share/wefton/installed")" -eq 1 ]
        line_matches_standing "$p"
        [ -f "$p/bin/.wefton.new.OLD" ]
        [ -f "$p/share/wefton/.installed.new.OLD" ]
        [ -z "$(ls -a "$p/bin" | grep 'wefton.new' | grep -v '\.OLD$' || true)" ]
        [ -z "$(ls -a "$p/share/wefton" | grep 'installed.new' | grep -v '\.OLD$' || true)" ]
    done
done
# Interleaving: A pauses right before flock (before staging);
# B runs to completion; then A resumes. Because A locks before staging and
# B never deletes another holder's staged files, both exit 0 and the record
# matches the standing program A.
python3 - "$root/install.sh" "$tmp" <<'PY'
import hashlib, os, pathlib, subprocess, sys, time
installer, p = sys.argv[1], pathlib.Path(sys.argv[2])
prefix = p / 'race-prestage-prefix'
tools = p / 'race-prestage-tools'
tools.mkdir()
flock = tools / 'flock'
flock.write_text('''#!/bin/sh
if [ "${RUN_ID-}" = A ]; then
    touch "$CONTROL/pre.ready"
    n=0
    while [ ! -e "$CONTROL/pre.go" ] && [ "$n" -lt 300 ]; do sleep .1; n=$((n + 1)); done
fi
exec /usr/bin/flock "$@"
''')
flock.chmod(0o755)
def start(letter):
    env = os.environ.copy()
    env.update(PATH=str(tools) + ':' + env['PATH'], RUN_ID=letter, CONTROL=str(p))
    return subprocess.Popen(
        ['sh', installer, '--archive', str(p / f'{letter}.tar.gz'), '--sums', str(p / f'{letter}.sums'), '--prefix', str(prefix)],
        env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
a = start('A')
for _ in range(300):
    if (p / 'pre.ready').exists():
        break
    time.sleep(0.05)
else:
    raise SystemExit('A did not reach flock pause point')
# A must not have staged anything before acquiring the lock.
staged = [f for f in (prefix / 'bin').glob('.wefton.new.*')]
assert not staged, staged
b = start('B')
bo, be = b.communicate(timeout=30)
assert b.returncode == 0, (b.returncode, bo, be)
(p / 'pre.go').touch()
ao, ae = a.communicate(timeout=30)
assert a.returncode == 0, (a.returncode, ao, ae)
prog = (prefix / 'bin/wefton').read_bytes()
rec_lines = (prefix / 'share/wefton/installed').read_text().splitlines()
assert len(rec_lines) == 1, rec_lines
assert rec_lines[0].split()[0] == hashlib.sha256(prog).hexdigest(), (rec_lines, hashlib.sha256(prog).hexdigest())
assert subprocess.check_output([str(prefix / 'bin/wefton')], text=True).strip() == 'A'
PY
# Concurrent installs with the reviewer's interleaving: B pauses under
# the lock right before its first record rename (step c); A runs while B
# holds the lock and must wait without touching the standing program or
# record. When B resumes and finishes, A proceeds and finishes. Both
# exit 0 and the record matches the standing program.
python3 - "$root/install.sh" "$tmp" <<'PY'
import hashlib, os, pathlib, subprocess, sys, time
installer, p = sys.argv[1], pathlib.Path(sys.argv[2])
prefix = p / 'race-prefix'
subprocess.check_call(['sh', installer, '--archive', str(p / 'A.tar.gz'), '--sums', str(p / 'A.sums'), '--prefix', str(prefix)],
                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
tools = p / 'race-tools'
tools.mkdir()
mv = tools / 'mv'
mv.write_text('''#!/bin/sh
if [ "${RUN_ID-}" = B ]; then
    case "$*" in
        */share/wefton/installed)
            if [ ! -e "$CONTROL/B.done-once" ]; then
                touch "$CONTROL/B.done-once"
                touch "$CONTROL/B.ready"
                n=0
                while [ ! -e "$CONTROL/B.go" ] && [ "$n" -lt 600 ]; do sleep .05; n=$((n + 1)); done
            fi
            ;;
    esac
fi
exec /bin/mv "$@"
''')
mv.chmod(0o755)
def start(letter):
    env = os.environ.copy()
    env.update(PATH=str(tools) + ':' + env['PATH'], RUN_ID=letter, CONTROL=str(p))
    return subprocess.Popen(
        ['sh', installer, '--archive', str(p / f'{letter}.tar.gz'), '--sums', str(p / f'{letter}.sums'), '--prefix', str(prefix)],
        env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
b = start('B')
for _ in range(200):
    if (p / 'B.ready').exists():
        break
    time.sleep(0.05)
else:
    raise SystemExit('B did not reach pause point')
a = start('A')
time.sleep(0.5)
# A must still be waiting on flock while B holds the lock.
if a.poll() is not None:
    raise SystemExit(f'A finished while B held the lock (rc={a.returncode})')
(p / 'B.go').touch()
br = b.wait(timeout=30)
ar = a.wait(timeout=30)
assert br == 0 and ar == 0, (ar, br)
prog = (prefix / 'bin/wefton').read_bytes()
rec_lines = (prefix / 'share/wefton/installed').read_text().splitlines()
assert len(rec_lines) == 1, rec_lines
assert rec_lines[0].split()[0] == hashlib.sha256(prog).hexdigest(), (rec_lines, hashlib.sha256(prog).hexdigest())
out = subprocess.check_output([str(prefix / 'bin/wefton')], text=True).strip()
assert out == 'A', out
PY
# A failed program rename at step (d) leaves the old program AND its
# matching line in the record (no backup needed to restore).
"$root/install.sh" --archive "$tmp/A.tar.gz" --sums "$tmp/A.sums" --prefix "$tmp/mvfail-prefix" >/dev/null
mvfail_old_sum=$(sha256sum "$tmp/mvfail-prefix/bin/wefton"); mvfail_old_sum=${mvfail_old_sum%% *}
mkdir -p "$tmp/failmv"
cat > "$tmp/failmv/mv" <<'BIN'
#!/bin/sh
case "$*" in
    */bin/wefton) exit 1 ;;
    *) exec /bin/mv "$@" ;;
esac
BIN
chmod +x "$tmp/failmv/mv"
if PATH="$tmp/failmv:$PATH" "$root/install.sh" --archive "$tmp/B.tar.gz" --sums "$tmp/B.sums" --prefix "$tmp/mvfail-prefix" >"$tmp/mvfail.log" 2>&1; then
    echo 'install passed a failed program rename' >&2
    exit 1
fi
grep -q 'it may have changed' "$tmp/mvfail.log"
mvfail_new_sum=$(sha256sum "$tmp/mvfail-prefix/bin/wefton"); mvfail_new_sum=${mvfail_new_sum%% *}
[ "$mvfail_new_sum" = "$mvfail_old_sum" ]
line_matches_standing "$tmp/mvfail-prefix"
[ "$("$tmp/mvfail-prefix/bin/wefton")" = A ]
[ -z "$(ls -a "$tmp/mvfail-prefix/bin" | grep 'wefton.new' || true)" ]
# A good install leaves no half-written file behind either.
[ -z "$(ls -a "$tmp/download-prefix/bin" | grep 'wefton.new' || true)" ]
[ -z "$(ls -a "$tmp/download-prefix/share/wefton" | grep 'installed.new' || true)" ]
test -f "$tmp/download-prefix/share/wefton/installed"

# The release script refuses fast, before any build: no such commit, no V8
# files, no signed list in the source, a stranger folder without its file.
need git 'the release refusal legs'
tiny=$tmp/tiny-repo
git init -q "$tiny"
(cd "$tiny" && git -c user.email=t@t -c user.name=t commit -q --allow-empty -m empty)
if "$root/scripts/build-release.sh" deadbeefdeadbeefdeadbeefdeadbeefdeadbeef "$tmp/tiny-dist" >"$tmp/tiny-bad.log" 2>&1; then
    echo 'the release script accepted a missing commit' >&2
    exit 1
fi
grep -q 'no such commit' "$tmp/tiny-bad.log"
mkdir -p "$tiny/scripts" "$tiny/assets"
cp "$root/scripts/build-inner.sh" "$root/scripts/package-release.sh" "$tiny/scripts/"
printf '{}\n' > "$tiny/assets/runtime-list.envelope.json"
(cd "$tiny" && git add -A && git -c user.email=t@t -c user.name=t commit -q -m tiny)
if env -u RUSTY_V8_ARCHIVE -u RUSTY_V8_SRC_BINDING_PATH \
    sh -c 'cd "$1" && shift && exec "$@"' sh "$tiny" "$root/scripts/build-release.sh" HEAD "$tmp/tiny-dist" >"$tmp/tiny-v8.log" 2>&1; then
    echo 'the release script built without the V8 files' >&2
    exit 1
fi
grep -q 'RUSTY_V8_ARCHIVE' "$tmp/tiny-v8.log"
rm "$tiny/assets/runtime-list.envelope.json"
(cd "$tiny" && git add -A && git -c user.email=t@t -c user.name=t commit -q -m noasset)
if sh -c 'cd "$1" && shift && exec "$@"' sh "$tiny" "$root/scripts/build-release.sh" HEAD "$tmp/tiny-dist" >"$tmp/tiny-asset.log" 2>&1; then
    echo 'the release script built without the signed list' >&2
    exit 1
fi
grep -q 'not in the commit' "$tmp/tiny-asset.log"
mkdir -p "$tmp/stranger"
if "$root/scripts/build-release.sh" "$tmp/stranger" "$tmp/tiny-dist" >"$tmp/stranger.log" 2>&1; then
    echo 'the release script accepted a folder without its commit file' >&2
    exit 1
fi
grep -q 'no such commit' "$tmp/stranger.log"
# A folder carrying a commit file is a folder, not a commit: the
# source-folder route is gone, whatever identity it asserts.
mkdir -p "$tmp/stranger-info"
printf '%s||2026-01-01\n' '0000000000000000000000000000000000000000' > "$tmp/stranger-info/build-info.txt"
echo 'modified source' > "$tmp/stranger-info/source-marker"
if "$root/scripts/build-release.sh" "$tmp/stranger-info" "$tmp/tiny-dist" >"$tmp/stranger-info.log" 2>&1; then
    echo 'the release script built from a source folder' >&2
    exit 1
fi
grep -q 'no such commit' "$tmp/stranger-info.log"
# --inner and WEFTON_BUILD_INNER are gone completely.
if WEFTON_BUILD_INNER=yes "$root/scripts/build-release.sh" --inner "$tmp/stranger-info" "$tmp/tiny-dist" '' no >"$tmp/inner.log" 2>&1; then
    echo 'the release script accepted --inner with WEFTON_BUILD_INNER' >&2
    exit 1
fi
grep -q 'usage: build-release.sh' "$tmp/inner.log"
# Parent folders holding .cargo/config, .cargo/config.toml or
# rust-toolchain* are refused with the file's name.
for badcfg in '.cargo/config' '.cargo/config.toml' 'rust-toolchain' 'rust-toolchain.toml'; do
    badroot="$tmp/badparent-$(echo "$badcfg" | tr '/.' '__')"
    mkdir -p "$badroot/sub" "$(dirname "$badroot/$badcfg")"
    touch "$badroot/$badcfg"
    if TMPDIR="$badroot/sub" sh -c 'cd "$1" && shift && exec "$@"' sh "$tiny" "$root/scripts/build-release.sh" HEAD "$tmp/tiny-dist" --without-browser >"$tmp/badparent.log" 2>&1; then
        echo "build-release.sh allowed parent $badcfg" >&2
        exit 1
    fi
    grep -q "$badroot/$badcfg" "$tmp/badparent.log"
done
# The build's cargo home and environment are isolated for BOTH fetch and
# build: build-inner.sh of the archived commit runs under env -i, and the
# fresh folder is gone after a failed build.
need cargo 'the cargo-home isolation leg'
isorepo=$tmp/iso-repo
git init -q "$isorepo"
printf '[workspace.package]\nversion = "0.0.0-test"\n\n[workspace]\n' > "$isorepo/Cargo.toml"
(cd "$isorepo" && cargo generate-lockfile --offline -q)
mkdir -p "$isorepo/scripts" "$isorepo/assets"
cp "$root/scripts/package-release.sh" "$root/scripts/build-inner.sh" "$root/scripts/build-release.sh" "$isorepo/scripts/"
printf '{}\n' > "$isorepo/assets/runtime-list.envelope.json"
(cd "$isorepo" && git add -A && git -c user.email=t@t -c user.name=t commit -q -m iso)
mkdir -p "$tmp/isobin" "$tmp/evil-cargo" "$tmp/isotmp"
printf '[build]\nrustc = "/nonexistent/evil-rustc"\n' > "$tmp/evil-cargo/config.toml"
cat > "$tmp/isobin/cargo" <<'BIN'
#!/bin/sh
case "$*" in
    *fetch*)
        echo "FETCH_CARGO_HOME=$CARGO_HOME"
        if [ -e "$CARGO_HOME/config.toml" ]; then echo FETCH-HAS-CONFIG; else echo FETCH-NO-CONFIG; fi
        echo "FETCH_CALLER_FLAG=${CALLER_FLAG-}"
        exit 0
        ;;
esac
echo "CARGO_HOME=$CARGO_HOME"
if [ -e "$CARGO_HOME/config.toml" ]; then echo HAS-CONFIG; else echo NO-CONFIG; fi
echo "CALLER_FLAG=${CALLER_FLAG-}"
echo "COMMIT=${WEFTON_BUILD_COMMIT-}"
echo "DESCRIBE=${WEFTON_BUILD_DESCRIBE-}"
echo "REVISION=${WEFTON_BUILD_REVISION-}"
echo "INNER=${WEFTON_BUILD_INNER-}"
exit 1
BIN
chmod +x "$tmp/isobin/cargo"
if TMPDIR="$tmp/isotmp" CALLER_FLAG=present CARGO_HOME="$tmp/evil-cargo" PATH="$tmp/isobin:$PATH" \
    sh -c 'cd "$1" && shift && exec "$@"' sh "$isorepo" "$root/scripts/build-release.sh" HEAD "$tmp/iso-dist" --without-browser >"$tmp/iso.log" 2>&1; then
    echo 'the isolation leg built' >&2
    exit 1
fi
grep -q 'the no-browser build failed' "$tmp/iso.log"
grep -q 'FETCH-NO-CONFIG' "$tmp/iso.log"
grep -q '^FETCH_CALLER_FLAG=$' "$tmp/iso.log"
grep 'FETCH_CARGO_HOME=' "$tmp/iso.log" | grep -q 'evil-cargo' && { echo 'fetch saw the caller cargo home' >&2; exit 1; }
grep -q '^NO-CONFIG$' "$tmp/iso.log"
grep 'CARGO_HOME=' "$tmp/iso.log" | grep -q 'evil-cargo' && { echo 'the build saw the caller cargo home' >&2; exit 1; }
grep -q '^CALLER_FLAG=$' "$tmp/iso.log"
grep -q '^COMMIT=$' "$tmp/iso.log"
grep -q '^DESCRIBE=$' "$tmp/iso.log"
grep -q '^REVISION=$' "$tmp/iso.log"
grep -q '^INNER=$' "$tmp/iso.log"
[ -z "$(ls -A "$tmp/isotmp")" ]
# Running build-inner.sh by hand produces only a program (never a package or name).
grep -v '^[[:space:]]*#' "$root/scripts/build-inner.sh" | grep -q 'package-release.sh' && { echo 'build-inner.sh calls package-release.sh' >&2; exit 1; }
# Turned-round reproduction: both build-inner.sh AND
# package-release.sh run through the same clean_room, print the exact
# same fresh CARGO_HOME, and see no CALLER_FLAG or caller identity/test vars.
bothrepo=$tmp/both-iso-repo
mkdir -p "$bothrepo/scripts" "$bothrepo/assets"
printf '{}\n' > "$bothrepo/assets/runtime-list.envelope.json"
cat > "$bothrepo/scripts/build-inner.sh" <<'BIN'
printf 'inner caller=%s cargo_home=%s commit=%s describe=%s test_key=%s test_env=%s\n' \
    "${CALLER_FLAG-}" "$CARGO_HOME" "${WEFTON_BUILD_COMMIT-}" "${WEFTON_BUILD_DESCRIBE-}" \
    "${WEFTON_RELEASE_TEST_KEY-}" "${WEFTON_RELEASE_TEST_ENVELOPE-}"
mkdir -p "$2/bin"
cat "$1/assets/runtime-list.envelope.json" > "$2/bin/wefton"
BIN
cat > "$bothrepo/scripts/package-release.sh" <<'BIN'
if [ -n "${WEFTON_RELEASE_TEST_ENVELOPE-}" ]; then
    cmp "$1/bin/wefton" "$WEFTON_RELEASE_TEST_ENVELOPE" || exit 1
    cat "$1/bin/wefton"
fi
printf 'package caller=%s cargo_home=%s commit=%s describe=%s test_key=%s test_env=%s\n' \
    "${CALLER_FLAG-}" "$CARGO_HOME" "${WEFTON_BUILD_COMMIT-}" "${WEFTON_BUILD_DESCRIBE-}" \
    "${WEFTON_RELEASE_TEST_KEY-}" "${WEFTON_RELEASE_TEST_ENVELOPE-}"
BIN
git init -q "$bothrepo"
(cd "$bothrepo" && git add -A && git -c user.name=Test -c user.email=test@example.invalid commit -qm fixture)
mkdir -p "$tmp/both-caller-cargo" "$tmp/both-tmp"
TMPDIR="$tmp/both-tmp" CALLER_FLAG=present CARGO_HOME="$tmp/both-caller-cargo" \
    WEFTON_BUILD_COMMIT=deadbeef WEFTON_BUILD_DESCRIBE=fake \
    sh -c 'cd "$1" && shift && exec "$@"' sh "$bothrepo" "$root/scripts/build-release.sh" HEAD "$tmp/both-out" --without-browser >"$tmp/both-iso.log" 2>&1
inner_line=$(grep '^inner ' "$tmp/both-iso.log")
pkg_line=$(grep '^package ' "$tmp/both-iso.log")
inner_home=$(printf '%s\n' "$inner_line" | sed 's/.*cargo_home=\([^ ]*\).*/\1/')
pkg_home=$(printf '%s\n' "$pkg_line" | sed 's/.*cargo_home=\([^ ]*\).*/\1/')
[ -n "$inner_home" ] && [ "$inner_home" = "$pkg_home" ] || { echo "CARGO_HOME mismatch: $inner_line | $pkg_line" >&2; exit 1; }
case "$inner_home" in *both-caller-cargo*) echo "clean room leaked caller CARGO_HOME" >&2; exit 1 ;; esac
printf '%s\n' "$inner_line" | grep -q 'caller= .* commit= describe= test_key= test_env=$' || { echo "inner env leak: $inner_line" >&2; exit 1; }
printf '%s\n' "$pkg_line" | grep -q 'caller= .* commit= describe= test_key= test_env=$' || { echo "package env leak: $pkg_line" >&2; exit 1; }
# Test env vars without CLI flags are refused by name.
for tv in WEFTON_RELEASE_TEST_KEY WEFTON_RELEASE_TEST_PINS WEFTON_RELEASE_TEST_ENVELOPE; do
    if env "$tv=x" sh -c 'cd "$1" && shift && exec "$@"' sh "$bothrepo" "$root/scripts/build-release.sh" HEAD "$tmp/both-out" --without-browser >"$tmp/tv.log" 2>&1; then
        echo "build-release.sh allowed $tv without --test-list" >&2
        exit 1
    fi
    grep -q "$tv" "$tmp/tv.log"
done
# WEFTON_RELEASE_TEST_ENVELOPE without --test-envelope is refused even with --test-list.
if WEFTON_RELEASE_TEST_ENVELOPE="$bothrepo/assets/runtime-list.envelope.json" \
    sh -c 'cd "$1" && shift && exec "$@"' sh "$bothrepo" "$root/scripts/build-release.sh" HEAD "$tmp/both-out" --without-browser --test-list 't-test:abc' '1 2' >"$tmp/tve.log" 2>&1; then
    echo "build-release.sh allowed WEFTON_RELEASE_TEST_ENVELOPE without --test-envelope" >&2
    exit 1
fi
grep -q 'WEFTON_RELEASE_TEST_ENVELOPE' "$tmp/tve.log"
# With --test-list and --test-envelope on the command line, both enter the clean room.
printf '{"sequence":42}\n' > "$tmp/test-env.json"
CALLER_FLAG=present CARGO_HOME="$tmp/both-caller-cargo" \
    sh -c 'cd "$1" && shift && exec "$@"' sh "$bothrepo" "$root/scripts/build-release.sh" HEAD "$tmp/both-out" --without-browser --test-list 't-test:abc' '1 2' --test-envelope "$tmp/test-env.json" >"$tmp/both-test.log" 2>&1
grep -q 'package caller= .* test_key=t-test:abc test_env=.*/assets/runtime-list\.envelope\.json$' "$tmp/both-test.log"
grep -Fxq '{"sequence":42}' "$tmp/both-test.log"
grep -Fxq '{}' "$bothrepo/assets/runtime-list.envelope.json"
if (cd "$bothrepo" && "$root/scripts/build-release.sh" HEAD "$tmp/both-out" --without-browser \
    --test-list 't-test:abc' '1 2' --test-envelope missing.json) >"$tmp/missing-env.log" 2>&1; then
    echo 'build accepted a missing test envelope' >&2
    exit 1
fi
grep -q 'cannot copy test envelope' "$tmp/missing-env.log"
truncate -s 4194305 "$tmp/test-env.json"
if (cd "$bothrepo" && "$root/scripts/build-release.sh" HEAD "$tmp/both-out" --without-browser \
    --test-list 't-test:abc' '1 2' --test-envelope ../test-env.json) >"$tmp/over.log" 2>&1; then
    echo 'build accepted an oversized test envelope' >&2
    exit 1
fi
grep -q 'test envelope is over 4 MiB' "$tmp/over.log"
echo 'install-packaging: PASS'
