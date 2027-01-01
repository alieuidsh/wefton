#!/bin/sh
# Build the Linux x86_64 release from a commit and package it.
# Usage: scripts/build-release.sh <commit> <output-dir> [tag] [--without-browser] [--test-list <key> <pins>] [--test-envelope <file>]
#
# One road into a package: a commit. The commit is written with
# `git archive` into a fresh folder whose parent folders hold no
# `.cargo/config`, `.cargo/config.toml` or `rust-toolchain*`, and both
# `scripts/build-inner.sh` and `scripts/package-release.sh` OF THAT
# FOLDER are run through the same `clean_room` (`env -i` with a single
# written list of variables). `build-inner.sh` produces only the program
# in the stage folder, never a package or a name; `package-release.sh`
# packages what `build-inner.sh` wrote there.
#
# What proves a release to a stranger is the attestation of the workflow,
# not this script.
set -eu
CDPATH=

usage() { echo 'usage: build-release.sh <commit> <output-dir> [tag] [--without-browser] [--test-list <key> <pins>] [--test-envelope <file>]' >&2; exit 2; }
refuse() { echo "refusing to build the release: $1" >&2; exit 1; }

abspath() {
    (cd -- "$(dirname -- "$1")" && printf '%s/%s\n' "$(pwd)" "$(basename -- "$1")")
}

check_clean_parents() {
    d=$(cd -- "$1" && pwd) || refuse "cannot resolve build folder $1"
    while :; do
        p=$d; [ "$p" = / ] && p=
        for cfg in "$p/.cargo/config" "$p/.cargo/config.toml"; do
            if [ -e "$cfg" ] || [ -L "$cfg" ]; then
                refuse "parent folder holds Cargo config: $cfg"
            fi
        done
        for tc in "$p"/rust-toolchain*; do
            if [ -e "$tc" ] || [ -L "$tc" ]; then
                refuse "parent folder holds toolchain override: $tc"
            fi
        done
        [ "$d" = / ] && break
        next=$(dirname -- "$d")
        [ "$next" = "$d" ] && break
        d=$next
    done
}

[ "$#" -ge 2 ] || usage
commit_arg=$1 out=$2
shift 2
tag=
with_browser=yes
test_key=
test_pins=
test_envelope=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --without-browser) with_browser=no; shift ;;
        --test-list)
            [ "$#" -ge 3 ] || usage
            test_key=$2 test_pins=$3
            shift 3
            ;;
        --test-envelope)
            [ "$#" -ge 2 ] || usage
            test_envelope=$2
            shift 2
            ;;
        -*) usage ;;
        *) [ -z "$tag" ] || usage; tag=$1; shift ;;
    esac
done
if [ -z "$test_key" ]; then
    [ -z "${WEFTON_RELEASE_TEST_KEY+x}" ] || refuse 'WEFTON_RELEASE_TEST_KEY is set without --test-list'
    [ -z "${WEFTON_RELEASE_TEST_PINS+x}" ] || refuse 'WEFTON_RELEASE_TEST_PINS is set without --test-list'
    [ -z "${WEFTON_RELEASE_TEST_ENVELOPE+x}" ] || refuse 'WEFTON_RELEASE_TEST_ENVELOPE is set without --test-list'
    [ -z "$test_envelope" ] || refuse '--test-envelope needs --test-list <key> <pins>'
else
    case "${test_key%%:*}" in *test*) :;; *)
        echo 'runtime_list_rejected: A test key id must say "test"' >&2
        exit 1
        ;;
    esac
    [ -n "$test_pins" ] || refuse 'a test list needs test pins as `<repository> <owner>`'
    if [ -z "$test_envelope" ] && [ -n "${WEFTON_RELEASE_TEST_ENVELOPE+x}" ]; then
        refuse 'WEFTON_RELEASE_TEST_ENVELOPE is set without --test-envelope'
    fi
fi
mkdir -p -- "$out"
out=$(cd -- "$out" && pwd)

# The source of the build: a fresh folder holding exactly the commit,
# under parents with no Cargo config or toolchain override.
full=$(git rev-parse "$commit_arg^{commit}" 2>/dev/null) || refuse "no such commit: $commit_arg"
case "$full" in
    *[!0-9a-f]* | "") refuse "no such commit: $commit_arg" ;;
esac
case "${#full}" in 40 | 64) :;; *) refuse "no such commit: $commit_arg" ;; esac
fresh=$(mktemp -d)
archive_work=
cleanup() {
    rm -rf "$fresh"
    [ -z "$archive_work" ] || rm -rf "$archive_work"
}
trap cleanup EXIT HUP INT TERM
archive_work=$(mktemp -d) || refuse 'cannot make a private archive workspace'
check_clean_parents "$fresh"
# Git's global and info/attributes files can silently remove or rewrite files
# from an archive.  Use a private empty Git directory and the selected
# repository's object store: only attributes in the commit can affect it.
objects=$(git rev-parse --path-format=absolute --git-path objects) || refuse 'cannot find the object store'
object_format=$(git rev-parse --show-object-format) || refuse 'cannot find the object format'
env -i PATH="$PATH" HOME="$fresh" GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null \
    GIT_ATTR_NOSYSTEM=1 git init -q --bare --template= --object-format="$object_format" "$archive_work/git" \
    || refuse 'cannot initialize the archive repository'
# To a file, then unpacked: no pipe hides a failure of either side.
env -i PATH="$PATH" HOME="$fresh" GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null \
    GIT_ATTR_NOSYSTEM=1 GIT_NO_LAZY_FETCH=1 GIT_OBJECT_DIRECTORY="$objects" \
    git --git-dir="$archive_work/git" archive --format=tar "$full" > "$archive_work/source.tar" \
    || refuse "cannot archive $full"
tar -xf "$archive_work/source.tar" -C "$fresh" || refuse "cannot unpack $full"
rm -f "$archive_work/source.tar"
commit=$full
date=$(git show -s --format=%ad --date=short "$full") || refuse "cannot read $full"
if [ -n "$tag" ]; then middle="tag: $tag"; else middle=; fi
printf '%s|%s|%s\n' "$commit" "$middle" "$date" > "$fresh/build-info.txt"
[ -f "$fresh/scripts/build-inner.sh" ] || refuse 'the source has no inner build script'
[ -f "$fresh/scripts/package-release.sh" ] || refuse 'the source has no packaging script'
[ -f "$fresh/assets/runtime-list.envelope.json" ] || {
    echo 'runtime_list_rejected: the signed runtime list is not in the commit (assets/runtime-list.envelope.json)' >&2
    exit 1
}

# build.rs embeds the asset from the source tree. For a test package,
# give it and the verifier the same private copy of the selected bytes.
if [ -n "$test_envelope" ]; then
    [ ! -L "$fresh/assets" ] || refuse 'the assets folder is a symlink'
    python3 -I - "$test_envelope" "$fresh/assets/runtime-list.envelope.json" <<'PY' || refuse 'cannot stage the test envelope'
import os, stat, sys

try:
    with os.fdopen(os.open(sys.argv[1], os.O_RDONLY | os.O_NONBLOCK), 'rb') as source:
        if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
            sys.exit('expected a regular test envelope file')
        data = source.read(4194305)
        if len(data) > 4194304:
            sys.exit('the test envelope is over 4 MiB')
    os.unlink(sys.argv[2])
    with open(sys.argv[2], 'xb') as asset:
        asset.write(data)
except OSError as error:
    sys.exit(f'cannot copy test envelope: {error.strerror}')
PY
    test_envelope=$fresh/assets/runtime-list.envelope.json
fi

# The V8 inputs travel into the fresh folder and are checked there, once;
# the build uses the checked copies, never the caller's paths.
v8_archive=
v8_bindings=
if [ "$with_browser" = yes ]; then
    [ -n "${RUSTY_V8_ARCHIVE-}" ] && [ -f "${RUSTY_V8_ARCHIVE-}" ] || {
        echo 'the engine build needs RUSTY_V8_ARCHIVE pointing at the approved unpacked librusty_v8.a (see engine/rusty-v8-pins.txt)' >&2
        exit 1
    }
    [ -n "${RUSTY_V8_SRC_BINDING_PATH-}" ] && [ -f "${RUSTY_V8_SRC_BINDING_PATH-}" ] || {
        echo 'the engine build needs RUSTY_V8_SRC_BINDING_PATH pointing at the approved src_binding.rs (see engine/rusty-v8-pins.txt)' >&2
        exit 1
    }
    mkdir -p "$fresh/vendor-v8"
    cp -- "${RUSTY_V8_ARCHIVE}" "$fresh/vendor-v8/librusty_v8.a"
    cp -- "${RUSTY_V8_SRC_BINDING_PATH}" "$fresh/vendor-v8/src_binding.rs"
    want_archive=$(awk '$1=="archive"{print $2}' "$fresh/engine/rusty-v8-pins.txt")
    want_bindings=$(awk '$1=="bindings"{print $2}' "$fresh/engine/rusty-v8-pins.txt")
    got_archive=$(sha256sum "$fresh/vendor-v8/librusty_v8.a") || refuse 'cannot hash the V8 archive'
    got_archive=${got_archive%% *}
    got_bindings=$(sha256sum "$fresh/vendor-v8/src_binding.rs") || refuse 'cannot hash the V8 bindings'
    got_bindings=${got_bindings%% *}
    [ "$got_archive" = "$want_archive" ] || refuse 'RUSTY_V8_ARCHIVE is not the approved archive (engine/rusty-v8-pins.txt)'
    [ "$got_bindings" = "$want_bindings" ] || refuse 'RUSTY_V8_SRC_BINDING_PATH is not the approved bindings (engine/rusty-v8-pins.txt)'
    v8_archive=$fresh/vendor-v8/librusty_v8.a
    v8_bindings=$fresh/vendor-v8/src_binding.rs
fi

# The short list the empty environment is built from: the tools, the homes
# cargo needs (both fetch and build run inside build-inner.sh), the two
# checked V8 files, and the path-scrubbing flags. No identity travels in
# the environment: build.rs reads build-info.txt.
cargo_bin=$(command -v cargo) || refuse 'no cargo to fetch and build'
case "$cargo_bin" in */*) :;; *) refuse 'no cargo to fetch and build' ;; esac
cargo_dir=$(dirname -- "$cargo_bin")
rustc_bin=$(command -v rustc) || refuse 'no rustc to build'
case "$rustc_bin" in */*) :;; *) refuse 'no rustc to build' ;; esac
rustc_dir=$(dirname -- "$rustc_bin")
if [ "$rustc_dir" = "$cargo_dir" ]; then
    build_path="$cargo_dir:/usr/bin:/bin"
else
    build_path="$cargo_dir:$rustc_dir:/usr/bin:/bin"
fi
rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
[ -d "$rustup_home" ] || refuse "no rustup home at $rustup_home"
rustup_home=$(abspath "$rustup_home")
fetch_home=$fresh/cargo-home
stage=$fresh/out-stage
mkdir -p "$fetch_home" "$fresh/home" "$stage"
remap="--remap-path-prefix=$fetch_home=/cargo --remap-path-prefix=$fresh=/wefton --remap-path-prefix=$rustup_home=/rustup"
cmap="-ffile-prefix-map=$fetch_home=/cargo -ffile-prefix-map=$fresh=/wefton -ffile-prefix-map=$rustup_home=/rustup"
clean_room() {
    _script=$1
    shift
    # The single allow-list for both build-inner.sh and package-release.sh:
    #   PATH: cargo, rustc and standard tools (/usr/bin:/bin)
    #   HOME: isolated empty home so user configs cannot leak in
    #   CARGO_HOME: the one fresh cache populated by build-inner.sh
    #   RUSTUP_HOME: installed Rust toolchain home
    #   RUSTY_V8_ARCHIVE: hash-verified copy of librusty_v8.a in $fresh
    #   RUSTY_V8_SRC_BINDING_PATH: hash-verified copy of src_binding.rs in $fresh
    #   RUSTFLAGS: path-scrubbing flags for Rust outputs
    #   CFLAGS: path-scrubbing flags for C outputs
    #   CXXFLAGS: path-scrubbing flags for C++ outputs
    #   WEFTON_RELEASE_TEST_KEY: only from --test-list on the command line
    #   WEFTON_RELEASE_TEST_PINS: only from --test-list on the command line
    #   WEFTON_RELEASE_TEST_ENVELOPE: only from --test-envelope on the command line
    # Commit identity is never taken from the caller: this script writes
    # $fresh/build-info.txt from the resolved commit, and both build.rs and
    # package-release.sh read that file (setting WEFTON_BUILD_COMMIT or
    # WEFTON_BUILD_DESCRIBE flips both to git form and refuses the archive).
    set -- sh "$_script" "$@"
    if [ -n "$test_envelope" ]; then
        set -- "WEFTON_RELEASE_TEST_ENVELOPE=$test_envelope" "$@"
    fi
    if [ -n "$test_key" ]; then
        set -- \
            "WEFTON_RELEASE_TEST_KEY=$test_key" \
            "WEFTON_RELEASE_TEST_PINS=$test_pins" \
            "$@"
    fi
    env -i \
        PATH="$build_path" \
        HOME="$fresh/home" \
        CARGO_HOME="$fetch_home" \
        RUSTUP_HOME="$rustup_home" \
        RUSTY_V8_ARCHIVE="$v8_archive" \
        RUSTY_V8_SRC_BINDING_PATH="$v8_bindings" \
        RUSTFLAGS="$remap" \
        CFLAGS="$cmap" \
        CXXFLAGS="$cmap" \
        "$@"
}
clean_room "$fresh/scripts/build-inner.sh" "$fresh" "$stage" "$tag" "$with_browser" "$test_key" "$test_pins"
# Package only what build-release.sh had build-inner.sh write into $stage,
# inside the exact same clean room.
clean_room "$fresh/scripts/package-release.sh" "$stage" "$out"
