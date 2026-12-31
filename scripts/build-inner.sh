#!/bin/sh
# Fetch locked crates and build the stripped Linux x86_64 wefton binary
# into <stage-dir>/bin/wefton. Makes programs only, never a package or a
# package name; scripts/build-release.sh calls this under `env -i` and
# runs scripts/package-release.sh on what was written here.
# Usage: scripts/build-inner.sh <source-dir> <stage-dir> [tag] <yes|no> [test-key] [test-pins]
set -eu
CDPATH=

usage() { echo 'usage: build-inner.sh <source-dir> <stage-dir> <tag> <yes|no> [test-key] [test-pins]' >&2; exit 2; }
refuse() { echo "refusing to build the release: $1" >&2; exit 1; }

[ "$#" -ge 4 ] || usage
fresh=$1 stage=$2 tag=$3 with_browser=$4 test_key=${5-} test_pins=${6-}
case "$with_browser" in yes | no) :;; *) usage ;; esac
cd -- "$fresh"
[ "$(uname -m)" = x86_64 ] || refuse 'only x86_64 releases are built'
version=$(awk '/^\[/{s=$0} s=="[workspace.package]" && $1=="version"{gsub(/"/,"",$3); print $3}' Cargo.toml)
[ -n "$version" ] || refuse 'no version in Cargo.toml'
if [ -n "$tag" ] && [ "$tag" != "v$version" ]; then
    refuse "the tag does not match Cargo version $version"
fi

# Fetch locked crates in this clean environment before the offline build.
cargo fetch --locked --manifest-path "$fresh/Cargo.toml" || refuse 'cannot fetch the locked crates'
if [ "$with_browser" = yes ]; then
    cargo fetch --locked --manifest-path "$fresh/engine/Cargo.toml" || refuse 'cannot fetch the locked engine crates'
fi

if [ -n "$test_key" ]; then
    export WEFTON_RELEASE_TEST_KEY="$test_key" WEFTON_RELEASE_TEST_PINS="$test_pins"
fi
target=x86_64-unknown-linux-gnu
if [ "$with_browser" = yes ]; then
    (cd engine && cargo build --locked --release --offline --target "$target") || refuse 'the engine build failed'
    binary=$fresh/engine/target/$target/release/wefton
else
    cargo build --locked --release --offline --target "$target" -p wefton --features pdf || refuse 'the no-browser build failed'
    binary=$fresh/target/$target/release/wefton
fi
[ -f "$binary" ] || refuse 'the build produced no binary'
text=$("$binary" --version) || refuse 'the built wefton does not run'
case "$text" in *"$version"*) :;; *) refuse 'version text mismatch';; esac
# The mode must agree with the binary: an engine build whose engine did
# not link in is refused here, never staged under another name.
json=$("$binary" version --json) || refuse 'the built wefton does not answer version --json'
case "$json" in
    *'"builtIn": true'*)
        [ "$with_browser" = yes ] || refuse 'a no-browser build linked the engine in'
        ;;
    *'"builtIn": false'*)
        [ "$with_browser" = no ] || refuse 'the release binary has no browser linked in'
        ;;
    *) refuse 'cannot tell from `wefton version --json` whether the engine is built in' ;;
esac
mkdir -p "$stage/bin"
install -m 0755 "$binary" "$stage/bin/wefton"
strip "$stage/bin/wefton" || refuse 'cannot strip the binary'
