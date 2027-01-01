#!/bin/sh
# Parse the entire script before doing any work, even when piped to sh.
wefton_install() {
set -eu
CDPATH=
archive= sums= version= local_files=no prefix=${HOME:?}/.local
while [ "$#" -gt 0 ]; do
 case "$1" in
  --archive) [ "$#" -ge 2 ] || { echo 'missing value for --archive / --archive 缺少值' >&2; exit 2; }; local_files=yes; archive=$2; shift 2;;
  --sums) [ "$#" -ge 2 ] || { echo 'missing value for --sums / --sums 缺少值' >&2; exit 2; }; local_files=yes; sums=$2; shift 2;;
  --version)
    [ "$#" -ge 2 ] || { echo 'missing value for --version / --version 缺少值' >&2; exit 2; }
    case "$2" in
      v[0-9]*) ;;
      *) echo 'expected a release tag like v0.1.1 / 請指定如 v0.1.1 的版本標籤' >&2; exit 2;;
    esac
    case "$2" in *[!a-zA-Z0-9.+-]*) echo 'invalid version / 版本無效' >&2; exit 2;; esac
    version=$2; shift 2;;
  --prefix) [ "$#" -ge 2 ] || { echo 'missing value for --prefix / --prefix 缺少值' >&2; exit 2; }; prefix=$2; shift 2;;
  *) echo "unknown argument: $1 / 未知參數：$1" >&2; exit 2;;
 esac
done
if [ "$local_files" = yes ]; then
    [ -n "$archive" ] && [ -n "$sums" ] || { echo 'archive and sums required / 必須提供壓縮檔與校驗檔' >&2; exit 2; }
    [ -z "$version" ] || { echo 'use --version only for downloads / --version 僅適用於下載' >&2; exit 2; }
fi
tmp=$(mktemp -d)
new= rec_c= rec_e=
cleanup() { rm -rf "$tmp"; [ -z "$new" ] || rm -f -- "$new"; [ -z "$rec_c" ] || rm -f -- "$rec_c"; [ -z "$rec_e" ] || rm -f -- "$rec_e"; }
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
have_arch=$(uname -m 2>/dev/null) || have_arch=
case "$have_arch" in
 x86_64|amd64) have_arch=x86_64;;
 aarch64|arm64) have_arch=aarch64;;
esac
if [ "$local_files" = no ]; then
    case "$(uname -s):$have_arch" in
        Linux:x86_64|Linux:aarch64) ;;
        *) echo "unsupported Linux processor or system ($have_arch) / 不支援此處理器或系統 ($have_arch)" >&2; exit 1;;
    esac
    releases=https://github.com/alieuidsh/wefton/releases
    base=$releases/latest/download
    if [ -n "$version" ]; then base=$releases/download/$version; fi
    download() {
        # Older curl versions only enforce max-filesize with Content-Length.
        # Also cap writes for chunked responses and check the resulting size.
        if (ulimit -f "$(( $2 / 512 ))" && curl -q -fsSL --proto '=https' --proto-redir '=https' \
            --connect-timeout 15 --max-time 300 --max-redirs 5 --max-filesize "$2" \
            --output "$tmp/$1" "$base/$1"); then
            [ "$(wc -c < "$tmp/$1")" -le "$2" ] && return 0
            echo "download too large: $1 / 下載檔案過大：$1" >&2
        else
            case $? in
                22) echo "cannot download $1: release or file unavailable at $base / 無法下載 $1：找不到版本或檔案，請檢查 $base" >&2;;
                *) echo "cannot download $1: check network, HTTPS and disk space / 無法下載 $1：請檢查網路、HTTPS 與磁碟空間" >&2;;
            esac
        fi
        exit 1
    }
    download SHA256SUMS 1048576
    sums=$tmp/SHA256SUMS
    asset=$(LC_ALL=C awk -v cpu="$have_arch" -v ver="${version#v}" '
        NF == 2 {
            sub(/^\*/, "", $2)
            if ($2 ~ ("^wefton-[0-9][a-zA-Z0-9.+-]*-" cpu "-unknown-linux-gnu[.]tar[.]gz$") &&
                (ver == "" || $2 == "wefton-" ver "-" cpu "-unknown-linux-gnu.tar.gz")) {
                name=$2
                count++
            }
        }
        END { if (count != 1 || length(name) > 255) exit 1; print name }
    ' "$sums") || { echo "expected one Linux archive for processor $have_arch in this release / 此版本應有一個適用於 $have_arch 處理器的 Linux 壓縮檔" >&2; exit 1; }
    download "$asset" 2147483648
    archive=$tmp/$asset
fi
default_prefix=${HOME:?}/.local
prefix=${prefix%/}
expected=$(awk -v f="$(basename "$archive")" '$2==f || $2=="*"f {print $1}' "$sums")
[ -n "$expected" ] || { echo 'archive absent from sums / 校驗檔中找不到壓縮檔' >&2; exit 1; }
command -v sync >/dev/null 2>&1 || { echo 'not installing: sync is missing, refusing without it / 未安裝：缺少 sync，拒絕繼續' >&2; exit 1; }
command -v flock >/dev/null 2>&1 || { echo 'not installing: flock is missing, refusing without it / 未安裝：缺少 flock，拒絕繼續' >&2; exit 1; }
# The processor and the C library are checked before anything is staged
# or replaced. The expected processor comes from the archive's own
# target triple, so a future triple is checked the same way.
name0=${archive##*/}
case "$name0" in
 *-aarch64-*|*-arm64-*) want_arch=aarch64;;
 *) want_arch=x86_64;;
esac
[ "$have_arch" = "$want_arch" ] || { echo "not installing: this release is built for $want_arch, this machine reports ${have_arch:-unknown} / 未安裝：此版本為 $want_arch 建置，此機器為 ${have_arch:-未知}" >&2; exit 1; }
case "$(ldd --version 2>&1 | head -n 1)" in
 *musl*) echo 'not installing: this release needs glibc, this machine uses musl / 未安裝：此版本需要 glibc，此機器使用 musl' >&2; exit 1;;
esac
name=${archive##*/}
top=${name%.tar.gz}
case "$top" in '' | . | .. | *[!a-zA-Z0-9._-]*) echo 'invalid archive name / 壓縮檔名稱無效' >&2; exit 1;; esac
[ "$top" != "$name" ] || { echo 'archive name must end in .tar.gz / 壓縮檔名稱必須以 .tar.gz 結尾' >&2; exit 1; }
# Hash and read only this private snapshot, even if the download is replaced.
snapshot=$tmp/package.tar.gz
[ -f "$archive" ] && head -c 2147483649 -- "$archive" > "$snapshot" || { echo 'cannot copy the archive / 無法複製壓縮檔' >&2; exit 1; }
[ "$(wc -c < "$snapshot")" -le 2147483648 ] || { echo 'archive exceeds size limit / 壓縮檔超過大小上限' >&2; exit 1; }
actual=$(sha256sum "$snapshot") || { echo 'cannot hash the archive / 無法計算壓縮檔雜湊' >&2; exit 1; }
actual=${actual%% *}
[ "$actual" = "$expected" ] || { echo 'checksum mismatch / 校驗碼不符' >&2; exit 1; }
member=$top/bin/wefton
missing() { echo "archive must contain exactly one regular file at $member / 壓縮檔必須在 $member 包含一個一般檔案" >&2; exit 1; }
# Check the tar entry type, including hard links. Write the selected member
# to a new file without letting tar create any archive-supplied pathname.
(ulimit -f 16 && LC_ALL=C TAR_OPTIONS= timeout --foreground 300 tar -tvzf "$snapshot" --no-recursion -- "$member") > "$tmp/entry" || missing
[ "$(wc -l < "$tmp/entry")" -eq 1 ] && sed -n '1p' "$tmp/entry" | grep -q '^-' || missing
bin=$tmp/wefton
(ulimit -f 1048576 && TAR_OPTIONS= timeout --foreground 300 tar -xOzf "$snapshot" --no-recursion -- "$member") > "$bin" || missing
[ "$(wc -c < "$bin")" -le 536870912 ] || { echo 'program exceeds size limit / 程式超過大小上限' >&2; exit 1; }
# The program must start here before it replaces anything: an old glibc
# (or any other loader mismatch) fails now, with the old program standing.
chmod 755 "$bin" || { echo 'cannot prepare the program / 無法準備程式' >&2; exit 1; }
(TMPDIR="$tmp" timeout --foreground 30 "$bin" --version </dev/null >/dev/null 2>&1) || { echo "not installing: the program does not start here (needs $want_arch Linux with compatible glibc, yours may be too old); the old program stands / 未安裝：程式在此無法啟動（需要 $want_arch Linux 與相容的 glibc，您的版本可能過舊）；舊程式仍在" >&2; exit 1; }
mkdir -p "$prefix/bin" "$prefix/share/wefton"
# The default share dir doubles as the data directory (logins, audit
# data); setup expects it at 0700, so it is born private. A custom
# prefix keeps the user's modes: the data directory is not there.
if [ "$prefix" = "$default_prefix" ]; then
    chmod 700 "$prefix/share/wefton"
fi
target=$prefix/bin/wefton
record_dir=$(cd "$prefix/share/wefton" && pwd -P) || { echo 'cannot read the record folder / 無法讀取紀錄資料夾' >&2; exit 1; }
record=$record_dir/installed
hash_of() {
    if [ -f "$1" ]; then sha256sum "$1" | { read -r h _; printf '%s' "$h"; }; fi
}
check_file_slot() {
    if [ -L "$1" ]; then
        [ -f "$1" ] || { echo "not installing: $1 is a link to something else than a file / 未安裝：$1 是指向非檔案的連結" >&2; exit 1; }
    elif [ -e "$1" ]; then
        [ -f "$1" ] || { echo "not installing: $1 is a folder / 未安裝：$1 是資料夾" >&2; exit 1; }
    fi
}
lock_holder() {
    if command -v lsof >/dev/null 2>&1; then
        lsof -t -- "$1" 2>/dev/null | tr '\n' ' ' | sed 's/ $//'
        return
    fi
    for fd in /proc/[0-9]*/fd/*; do
        [ -L "$fd" ] || continue
        case "$(readlink -- "$fd" 2>/dev/null || true)" in
            "$1")
                p=${fd#/proc/}; p=${p%%/*}
                [ "$p" = "$$" ] || printf '%s ' "$p"
                ;;
        esac
    done | sed 's/ $//'
}
# (a) Exclusive lock on the record folder before anything is staged;
# each holder cleans only its own staged files (via the exit trap).
exec 9<"$record_dir" || { echo "not installing: cannot open $record_dir for locking / 未安裝：無法開啟 $record_dir 進行鎖定" >&2; exit 1; }
if ! flock -x -w 60 9; then
    who=$(lock_holder "$record_dir")
    echo "not installing: another install is at work (${who:-unknown holder}) / 未安裝：另一個安裝正在進行（${who:-未知程序}）" >&2
    exit 1
fi
# (b) Check everything and stage the new program beside the old one
# before anything standing is touched.
need_bytes=$(wc -c < "$bin")
avail_kb=$(df -Pk "$prefix/bin" 2>/dev/null | awk '{for (i=1;i<=NF;i++) if ($i ~ /%$/) print $(i-1)}')
case "$avail_kb" in ''|*[!0-9]*) echo 'cannot read free space / 無法讀取可用空間' >&2; exit 1;; esac
need_kb=$(( (need_bytes + 1023) / 1024 + 2048 ))
if [ "$need_kb" -gt "$avail_kb" ]; then
    echo "not enough free space in $prefix/bin (need ${need_kb}K, have ${avail_kb}K) / 空間不足（需要 ${need_kb}K，可用 ${avail_kb}K）" >&2
    exit 1
fi
check_file_slot "$target"
check_file_slot "$record"
new=$(mktemp "$prefix/bin/.wefton.new.XXXXXX") || { echo 'cannot stage the program / 無法暫存程式' >&2; exit 1; }
install -m 0755 "$bin" "$new" || { echo 'cannot stage the program / 無法暫存程式' >&2; exit 1; }
sum=$(hash_of "$new") || { echo 'cannot hash the staged program / 無法計算暫存程式雜湊' >&2; exit 1; }
[ -n "$sum" ] || { echo 'cannot hash the staged program / 無法計算暫存程式雜湊' >&2; exit 1; }
dir=$(cd "$prefix/bin" && pwd -P) || { echo 'cannot read the install folder / 無法讀取安裝資料夾' >&2; exit 1; }
new_line="$sum  $dir/wefton"
sync -- "$new" "$prefix/bin"
# (c) Replace the record in one rename with lines fitting the standing
# program plus the new line.
rec_c=$(mktemp "$record_dir/.installed.new.XXXXXX") || { echo 'cannot stage the install record / 無法暫存安裝紀錄' >&2; exit 1; }
old_sum=$(hash_of "$target")
{
    if [ -n "$old_sum" ] && [ -f "$record" ]; then
        while IFS= read -r line || [ -n "$line" ]; do
            case "$line" in
                "$old_sum  "*) [ "$line" = "$new_line" ] || printf '%s\n' "$line" ;;
            esac
        done < "$record"
    fi
    printf '%s\n' "$new_line"
} > "$rec_c" || { echo 'cannot stage the install record / 無法暫存安裝紀錄' >&2; exit 1; }
sync -- "$rec_c" "$record_dir"
mv -T -- "$rec_c" "$record" || { echo 'not installed: cannot write the install record; the old program stands / 未安裝：寫入安裝紀錄失敗，舊程式仍在' >&2; exit 1; }
rec_c=
sync -- "$record_dir"
# (d) Replace the program in one rename.
restart_guidance() {
    [ -n "$old_sum" ] || return 0
    echo 'When all running turns finish, set PROJECT to the project ID and run this for each running project:'
    echo '所有執行中的回合結束後，將 PROJECT 設為專案編號，並對每個執行中的專案執行：'
    quoted_target=$(printf '%s' "$dir/wefton" | sed "s/'/'\\\\''/g")
    printf "'%s' runner stop --keep-auto-start --project \"\$PROJECT\" && '%s' runner start --project \"\$PROJECT\"\n" "$quoted_target" "$quoted_target"
    echo 'Use the same data directory for both commands. / 兩個指令請使用相同的資料目錄。'
}
mv -Tf -- "$new" "$target" || {
    echo 'cannot replace the program; it may have changed. Run the same install command again. / 無法替換程式；程式可能已變更，請重新執行相同的安裝指令。' >&2
    restart_guidance
    exit 1
}
new=
sync -- "$prefix/bin"
if [ "$local_files" = yes ] && [ -z "$old_sum" ]; then
    echo "Installed wefton to $prefix/bin/wefton / 已安裝到 $prefix/bin/wefton"
elif [ "$local_files" = yes ]; then
    restart_guidance
fi
# (e) Replace the record in one rename with the new line alone.
rec_e=$(mktemp "$record_dir/.installed.new.XXXXXX") || { echo 'installed, but cannot finalize the install record; the standing program has its line / 已安裝，但無法收尾安裝紀錄；現行程式仍有其紀錄行' >&2; exit 1; }
printf '%s\n' "$new_line" > "$rec_e" || { echo 'installed, but cannot finalize the install record; the standing program has its line / 已安裝，但無法收尾安裝紀錄；現行程式仍有其紀錄行' >&2; exit 1; }
sync -- "$rec_e" "$record_dir"
mv -T -- "$rec_e" "$record" || { echo 'installed, but cannot finalize the install record; the standing program has its line / 已安裝，但無法收尾安裝紀錄；現行程式仍有其紀錄行' >&2; exit 1; }
rec_e=
sync -- "$record_dir"
if [ -n "$old_sum" ]; then
    echo "Updated wefton at $target. Your data and settings are unchanged. No further setup is needed."
    echo "已更新 $target。資料與設定維持不變，無需重新設定。"
    return 0
fi
case ":${PATH-}:" in
 *":$prefix/bin:"*) next='wefton setup';;
 *) case "$prefix" in
      *[!A-Za-z0-9_./-]*)
        escaped=$(printf '%s/bin' "$prefix" | sed "s/'/'\\\\''/g")
        next="export PATH='$escaped':\"\$PATH\"";;
      *) next="export PATH=\"$prefix/bin:\$PATH\"";;
    esac
    if [ "$local_files" = yes ]; then next="$next && wefton setup"; else printf '%s\n' "$next"; fi;;
esac
if [ "$local_files" = yes ]; then
    printf 'Next: %s\n下一步：%s\n' "$next" "$next"
else
    echo 'wefton setup'
fi
}
{ wefton_install "$@" </dev/null; }
