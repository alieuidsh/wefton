#!/bin/sh
# Exercise installer refusals through its public command line.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

expect_refusal() {
    english=$1 chinese=$2
    shift 2
    if sh "$root/install.sh" "$@" >"$tmp/out" 2>&1; then
        echo "installer accepted invalid input: $english" >&2
        exit 1
    fi
    grep -Fq -- "$english" "$tmp/out"
    grep -Fq -- "$chinese" "$tmp/out"
}

expect_refusal 'unknown argument' '未知參數' --unknown
expect_refusal 'archive and sums required' '必須提供壓縮檔與校驗檔' --archive only.tar.gz
expect_refusal 'missing value for --archive' '--archive 缺少值' --archive
expect_refusal 'missing value for --sums' '--sums 缺少值' --sums
expect_refusal 'missing value for --prefix' '--prefix 缺少值' --prefix
printf 'wrong  absent.tar.gz\n' > "$tmp/sums"
expect_refusal 'archive absent from sums' '校驗檔中找不到壓縮檔' --archive "$tmp/other.tar.gz" --sums "$tmp/sums"
printf 'wrong  bad@name.tar.gz\n' > "$tmp/sums"
expect_refusal 'invalid archive name' '壓縮檔名稱無效' --archive "$tmp/bad@name.tar.gz" --sums "$tmp/sums"
printf 'wrong  not-a-tar\n' > "$tmp/sums"
expect_refusal 'archive name must end in .tar.gz' '壓縮檔名稱必須以 .tar.gz 結尾' --archive "$tmp/not-a-tar" --sums "$tmp/sums"
printf 'wrong  test.tar.gz\n' > "$tmp/sums"
expect_refusal 'cannot copy the archive' '無法複製壓縮檔' --archive "$tmp/test.tar.gz" --sums "$tmp/sums"
printf 'package' > "$tmp/test.tar.gz"
expect_refusal 'checksum mismatch' '校驗碼不符' --archive "$tmp/test.tar.gz" --sums "$tmp/sums"
echo 'install-errors: ok'
python3 "$root/scripts/tests/install-download.py"
