#!/bin/sh
# Fetch the approved prebuilt V8 files into a new folder.
# Usage: scripts/fetch-v8-inputs.sh <dest-dir> [<base-url>]
#
# Everything lands in one new temporary folder beside the target; every file
# is checked there (name, size, sha256 against engine/rusty-v8-pins.txt),
# then ONE rename publishes the folder. An existing target that already
# holds the verified files is kept; any other existing target is refused.
# Downloads are https only (loopback http for tests), with time and size
# limits. Prints the two RUSTY_V8_* exports the release build needs.
set -eu
CDPATH=

[ "$#" -ge 1 ] && [ "$#" -le 2 ] || { echo 'usage: fetch-v8-inputs.sh <dest-dir> [<base-url>]' >&2; exit 2; }
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
dest=$1

parent=$(cd -- "$(dirname -- "$dest")" 2>/dev/null && pwd) || {
    echo "refusing to fetch: no parent folder for $dest" >&2
    exit 1
}
dest=$parent/$(basename -- "$dest")

refuse() { echo "refusing to fetch: $1" >&2; exit 1; }

pins=$root/engine/rusty-v8-pins.txt
[ -f "$pins" ] || refuse 'no pins file (engine/rusty-v8-pins.txt)'
pin() {
    value=$(awk -v key="$1" '$1==key{print $2}' "$pins")
    [ -n "$value" ] || refuse "no pin for $1"
    printf '%s' "$value"
}
default_base=$(pin url)
file_archive=$(pin file-archive)
file_bindings=$(pin file-bindings)
want_packed=$(pin sha-archive-packed)
size_packed=$(pin size-archive-packed)
want_archive=$(pin archive)
size_archive=$(pin size-archive)
want_bindings=$(pin bindings)
size_bindings=$(pin size-bindings)
for size in "$size_packed" "$size_archive" "$size_bindings"; do
    case "$size" in *[!0-9]* | "") refuse 'a pinned size is not a number' ;; esac
done

base=${2:-$default_base}
case "$base" in
    https://*) proto='=https' redir='=https' ;;
    http://*)
        rest=${base#http://}
        case "$rest" in
            "[::1]"*) host='[::1]' ;;
            *) host=${rest%%[:/]*} ;;
        esac
        case "$host" in
            localhost | "[::1]") : ;;
            127.*) case "$host" in *[!0-9.]*) refuse 'the base URL must be https (loopback http is for tests)' ;; esac ;;
            *) refuse 'the base URL must be https (loopback http is for tests)' ;;
        esac
        proto='=http,https' redir='=http,https' ;;
    *) refuse 'the base URL must be https (loopback http is for tests)' ;;
esac

hash_of() {
    got=$(sha256sum "$1") || refuse "cannot hash $1"
    printf '%s' "${got%% *}"
}
verified() {
    # verified <dir>: the dir holds exactly the approved unpacked files.
    [ -f "$1/librusty_v8.a" ] && [ -f "$1/src_binding.rs" ] || return 1
    [ "$(wc -c < "$1/librusty_v8.a")" = "$size_archive" ] || return 1
    [ "$(wc -c < "$1/src_binding.rs")" = "$size_bindings" ] || return 1
    [ "$(hash_of "$1/librusty_v8.a")" = "$want_archive" ] || return 1
    [ "$(hash_of "$1/src_binding.rs")" = "$want_bindings" ] || return 1
}

if [ -e "$dest" ] || [ -L "$dest" ]; then
    if [ -d "$dest" ] && [ ! -L "$dest" ] && verified "$dest"; then
        echo "already verified: $dest" >&2
        echo "export RUSTY_V8_ARCHIVE='$dest/librusty_v8.a'"
        echo "export RUSTY_V8_SRC_BINDING_PATH='$dest/src_binding.rs'"
        exit 0
    fi
    refuse "$dest already exists and is not the verified inputs"
fi

tmp=$(mktemp -d "$parent/.fetch-v8.XXXXXX") || refuse 'cannot make a temporary folder'
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

fetch() {
    # fetch <name> <size>: download one pinned file with time and size limits.
    curl -fsSL --proto "$proto" --proto-redir "$redir" \
        --connect-timeout 15 --max-time 600 --max-filesize "$(($2 + 1048576))" \
        --retry 3 --retry-all-errors -o "$tmp/$1" "$base/$1" || refuse "cannot fetch $1"
    [ "$(wc -c < "$tmp/$1")" = "$2" ] || refuse "$1 has the wrong size"
}
check() {
    # check <file> <want>: the sha256 of a downloaded or unpacked file.
    [ "$(hash_of "$tmp/$1")" = "$2" ] || refuse "$1 failed its sha256 check"
}

fetch "$file_archive" "$size_packed"
fetch "$file_bindings" "$size_bindings"
check "$file_archive" "$want_packed"
check "$file_bindings" "$want_bindings"
gzip -dc "$tmp/$file_archive" > "$tmp/librusty_v8.a" || refuse 'cannot unpack the archive'
[ "$(wc -c < "$tmp/librusty_v8.a")" = "$size_archive" ] || refuse 'the unpacked archive has the wrong size'
[ "$(hash_of "$tmp/librusty_v8.a")" = "$want_archive" ] || refuse 'the unpacked archive failed its sha256 check'
mv -T -- "$tmp/$file_bindings" "$tmp/src_binding.rs" || refuse 'cannot lay out the bindings'
[ "$(wc -c < "$tmp/src_binding.rs")" = "$size_bindings" ] || refuse 'the bindings have the wrong size'
[ "$(hash_of "$tmp/src_binding.rs")" = "$want_bindings" ] || refuse 'the bindings failed their sha256 check'
rm -f -- "$tmp/$file_archive"
verified "$tmp" || refuse 'the fetched folder failed its own check'
mv -T -- "$tmp" "$dest" || refuse "cannot publish $dest"
trap - EXIT HUP INT TERM
echo "fetched and verified: $dest" >&2
echo "export RUSTY_V8_ARCHIVE='$dest/librusty_v8.a'"
echo "export RUSTY_V8_SRC_BINDING_PATH='$dest/src_binding.rs'"
