#!/bin/sh
# Assemble the signed release archive from a staged release folder.
# Usage: scripts/package-release.sh <release-dir> <output-dir>
#
# The release folder holds bin/wefton (built and stripped); this script asks
# it `version --json` and compares the answer as a WHOLE with what the tree
# expects (the Cargo.toml version, the commit, the engine and its version,
# the signed list's sequence): equal or no package. The package name is made
# from that answer, never matched against it. The tree carries the signed
# runtime list, the commit (build-info.txt), and the authoritative notices;
# TEST MODE packages with a test key and a test envelope instead, and the
# name ends in -test.
set -eu
CDPATH=

[ "$#" -eq 2 ] || { echo 'usage: package-release.sh <release-dir> <output-dir>' >&2; exit 2; }
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
src=$1
out=$2
refuse() { echo "refusing to package: $1" >&2; exit 1; }

test_mode=no
if [ -n "${WEFTON_RELEASE_TEST_KEY-}" ]; then
    test_mode=yes
    case "${WEFTON_RELEASE_TEST_KEY%%:*}" in *test*) :;; *)
        echo 'runtime_list_rejected: A test key id must say "test" / 測試金鑰代號須含 test' >&2
        exit 1
        ;;
    esac
    [ -n "${WEFTON_RELEASE_TEST_PINS-}" ] || {
        echo 'runtime_list_rejected: A test key needs WEFTON_RELEASE_TEST_PINS as `<repository> <owner>` / 測試金鑰需要 WEFTON_RELEASE_TEST_PINS' >&2
        exit 1
    }
    echo "TEST MODE: the test list and the test key ${WEFTON_RELEASE_TEST_KEY%%:*} (never the real ones)" >&2
    asset=${WEFTON_RELEASE_TEST_ENVELOPE-$root/assets/runtime-list.envelope.json}
else
    asset=$root/assets/runtime-list.envelope.json
fi
[ -f "$asset" ] || {
    echo 'runtime_list_rejected: The signed list is not in the tree (assets/runtime-list.envelope.json)' >&2
    exit 1
}

# The commit the tree was built from: the build identity baked into the
# binary (git form), else the commit file the tree carries (archive form).
if [ -n "${WEFTON_BUILD_COMMIT-}" ] && [ -n "${WEFTON_BUILD_DESCRIBE-}" ]; then
    id_form=git
    id_commit=$WEFTON_BUILD_COMMIT
    id_describe=$WEFTON_BUILD_DESCRIBE
    id_tag=
    id_date=
else
    [ -f "$root/build-info.txt" ] || refuse 'the tree carries no commit (no build-info.txt and no baked build identity)'
    IFS= read -r info < "$root/build-info.txt" || refuse 'cannot read build-info.txt'
    id_form=archive
    id_commit=${info%%|*}
    rest=${info#*|}
    middle=${rest%%|*}
    id_date=${rest#*|}
    case "$id_commit" in *[!0-9a-f]* | "") refuse 'build-info.txt names no commit' ;; esac
    case "${#id_commit}" in 40 | 64) :;; *) refuse 'build-info.txt names no commit' ;; esac
    case "$id_date" in ????-??-??) :;; *) refuse 'build-info.txt carries no date' ;; esac
    case "$middle" in
        "tag: "*) id_tag=${middle#"tag: "} ;;
        *) id_tag= ;;
    esac
    id_describe=
fi
case "$id_commit" in *[!0-9a-f]* | "") refuse 'no commit to compare the binary against' ;; esac

[ -f "$src/bin/wefton" ] || refuse 'the release folder has no bin/wefton'
bin=$src/bin/wefton

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

# The shipped list: at most 4 MiB, verified before anything else reads it.
snapshot=$tmp/runtime-list.json
head -c 4194305 "$asset" > "$snapshot" || refuse 'cannot read the signed list'
[ "$(wc -c < "$snapshot")" -le 4194304 ] || refuse 'the signed list is over 4 MiB'
expected=$(cd "$root" && cargo run --quiet --locked --offline -p wefton-contracts --example check_release_runtime_list -- "$snapshot") || exit 1

# Check first-use coverage of the compiled floor and its follower copy
# before staging. These source files are independent of the verified snapshot.
"$root/scripts/check-floor-coverage.sh" "$root/tools/runtime-list/clis.json" \
    "$root/crates/contracts/assets/runtime-list-floor.json" "$root/tools/runtime-list/floor.json" \
    "$root/crates/artifacts/data/reviewed_releases.json"

# The binary embeds exactly the verified list, with the installation's pins.
WEFTON_SNAPSHOT="$snapshot" WEFTON_BINARY="$bin" WEFTON_PINS="$expected" python3 <<'EOF' || exit 1
import base64, os, struct, sys

snapshot = open(os.environ['WEFTON_SNAPSHOT'], 'rb').read()
binary = open(os.environ['WEFTON_BINARY'], 'rb').read()
if snapshot not in binary:
    sys.stderr.write('runtime_list_rejected: The staged wefton does not embed the verified runtime list\n')
    sys.exit(1)
want = struct.pack('<QQ', *[int(p) for p in os.environ['WEFTON_PINS'].split()])
marker = b'WEFTON-GHA-PINS1'
if binary.count(marker) != 1 or marker + want not in binary:
    sys.stderr.write('runtime_list_rejected: The staged wefton does not hold the verified workflow pins\n')
    sys.exit(1)
EOF

# The whole answer, compared as a whole: the Cargo version, the commit in
# its one true form, the engine and its version, the list sequence. Equal
# or no package; the package name is made from the answer.
version=$(awk '/^\[/{s=$0} s=="[workspace.package]" && $1=="version"{gsub(/"/,"",$3); print $3}' "$root/Cargo.toml")
[ -n "$version" ] || refuse 'no version in Cargo.toml'
actual=$("$bin" version --json) || refuse 'the staged wefton does not answer version --json'
WEFTON_ACTUAL="$actual" WEFTON_VERSION="$version" WEFTON_FORM="$id_form" \
WEFTON_COMMIT="$id_commit" WEFTON_DESCRIBE="$id_describe" WEFTON_TAG="$id_tag" \
WEFTON_DATE="$id_date" WEFTON_TEST="$test_mode" WEFTON_ROOT="$root" \
WEFTON_SNAPSHOT="$snapshot" python3 <<'EOF' > "$tmp/name" || exit 1
import base64, json, os, re, sys

def refuse(why):
    sys.stderr.write(f'refusing to package: {why}\n')
    sys.exit(1)

try:
    actual = json.loads(os.environ['WEFTON_ACTUAL'])
except ValueError:
    refuse('`wefton version --json` is not JSON')
if actual.get('version') != os.environ['WEFTON_VERSION']:
    refuse('the binary reports another version than the tree')
commit = os.environ['WEFTON_COMMIT']
if os.environ['WEFTON_FORM'] == 'git':
    if actual.get('git') != {'commit': commit[:12], 'describe': os.environ['WEFTON_DESCRIBE']}:
        refuse('the binary reports another commit than the build')
    if 'sourceArchive' in actual:
        refuse('the binary reports two sources')
else:
    want = {'commit': commit[:7], 'date': os.environ['WEFTON_DATE']}
    tag = os.environ['WEFTON_TAG']
    if tag:
        want['tag'] = tag
    if actual.get('sourceArchive') != want:
        refuse('the binary reports another source archive than the tree')
    if 'git' in actual:
        refuse('the binary reports two sources')
if 'browser' not in actual:
    refuse('the binary does not say whether the browser is built in')
browser = actual['browser'] or {}
if browser.get('builtIn'):
    try:
        embedded = open(os.path.join(os.environ['WEFTON_ROOT'], 'crates/wefton/src/browser_embedded.rs')).read()
        engine = re.search(r'ENGINE_NAME:\s*&\s*str\s*=\s*"([^"]+)"', embedded).group(1)
    except (OSError, AttributeError):
        refuse('the tree names no engine for the built-in browser')
    if browser.get('engine') != engine:
        refuse('the binary reports another engine than the tree')
    suffix = ''
else:
    if browser.get('engine') is not None:
        refuse('the binary says no browser but names an engine')
    suffix = '-no-browser'
snapshot = json.load(open(os.environ['WEFTON_SNAPSHOT']))
sequence = json.loads(base64.b64decode(snapshot['payload']))['sequence']
if actual.get('listSequence') != sequence:
    refuse('the binary embeds another signed list than the tree verifies')
if os.environ['WEFTON_TEST'] == 'yes':
    suffix += '-test'
print(f"wefton-{actual['version']}-x86_64-unknown-linux-gnu{suffix}", end='')
EOF
name=$(cat "$tmp/name")
[ -n "$name" ] || refuse 'no package name'

# A release name promises the floor: the oldest glibc the install guide
# names. A test or no-browser name promises nothing and skips this.
case "$name" in *-test | *-no-browser) :;; *)
    dynsym=$tmp/dynsym
    objdump -T "$bin" > "$dynsym" 2>/dev/null || refuse 'cannot read the binary'
    needed=$(grep -o 'GLIBC_[0-9.]*' "$dynsym" | sed 's/GLIBC_//' | sort -Vu | tail -n 1)
    [ -n "$needed" ] || refuse 'the binary needs an unknown glibc'
    later=$(printf '%s\n%s\n' "$needed" 2.36 | sort -V | tail -n 1)
    [ "$later" = 2.36 ] || refuse "the binary needs glibc $needed, above the promised 2.36"
    ;;
esac

# The stage: the binary plus the authoritative notices, named by the answer.
stage=$tmp/pkg
mkdir -p "$stage/$name/THIRD-PARTY" "$stage/$name/bin"
install -m 0755 "$bin" "$stage/$name/bin/wefton"
cp -- "$root/NOTICE" "$stage/$name/NOTICE" || refuse 'cannot stage NOTICE'
cp -- "$root/LICENSE" "$stage/$name/LICENSE" || refuse 'cannot stage LICENSE'
cp -- "$root/crates/gateway/LICENSE" "$stage/$name/THIRD-PARTY/oxllm-LICENSE" || refuse 'cannot stage the oxllm licence'
cp -- "$root/crates/gateway/NOTICE" "$stage/$name/THIRD-PARTY/oxllm-NOTICE" || refuse 'cannot stage the oxllm notice'
case "$name" in
    *-no-browser | *-no-browser-test) without_browser=--without-browser ;;
    *) without_browser= ;;
esac
(cd "$root" && cargo run --quiet --locked --offline -p xtask -- check-notice --texts "$stage/$name/THIRD-PARTY/crates-LICENSES.txt" $without_browser) || exit 1
(cd "$root" && cargo run --quiet --locked --offline -p xtask -- check-notice --verify-texts "$stage/$name/THIRD-PARTY/crates-LICENSES.txt" $without_browser) || exit 1
# The engine check asks the packed program for its engine; a no-browser
# binary has none, so its package skips that leg (the notices still run).
case "$name" in
    *-no-browser | *-no-browser-test) echo 'check-release-features: SKIP engine binary (a no-browser binary has no engine)' >&2 ;;
    *) (cd "$root" && cargo run --quiet --locked --offline -p xtask -- check-release-features --engine-bin "$stage/$name/bin/wefton") || exit 1 ;;
esac

# Scan every package with the public rules and, when present, the
# maintainer's additional words.
cp -- "$root/install.sh" "$stage/install.sh" || refuse 'cannot stage install.sh'
cp -- "$snapshot" "$stage/runtime-list.json" || refuse 'cannot stage the list'
strings "$bin" > "$stage/scan-strings.txt" || refuse 'cannot read the program strings'
(cd "$stage" && python3 "$root/tools/release/leak_scan.py" --root "$root" --scan-paths "$name" install.sh runtime-list.json scan-strings.txt --strings-lists scan-strings.txt) || exit 1

# The archive carries the commit's date (or the caller's epoch for tests).
mtime=0
if [ -n "${SOURCE_DATE_EPOCH-}" ]; then
    mtime=$SOURCE_DATE_EPOCH
elif [ -f "$root/build-info.txt" ]; then
    if IFS= read -r info < "$root/build-info.txt"; then
        case "${info##*|}" in
            ????-??-??) mtime=$(date -u -d "${info##*|}" +%s) || mtime=0 ;;
        esac
    fi
fi
# To a file, then compressed: no pipe hides a failure of either side.
python3 "$root/tools/release/release_package.py" "$stage" "$name" "$tmp/package.tar" "$mtime" || refuse 'cannot archive the package'
gzip -n -9 "$tmp/package.tar" || refuse 'cannot compress the package'
mkdir -p -- "$out"
mv -T -- "$tmp/package.tar.gz" "$out/$name.tar.gz" || refuse 'cannot publish the archive'
cp -- "$stage/runtime-list.json" "$out/runtime-list.json" || refuse 'cannot publish the list'
cp -- "$stage/install.sh" "$out/install.sh" || refuse 'cannot publish the installer'
(cd "$out" && sha256sum "$name.tar.gz" runtime-list.json install.sh > SHA256SUMS) || refuse 'cannot write SHA256SUMS'
echo "packaged $name" >&2
