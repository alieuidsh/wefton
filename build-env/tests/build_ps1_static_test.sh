#!/usr/bin/env bash
set -uo pipefail
script="$(cd "$(dirname "$0")/.." && pwd)/windows/build.ps1"
pass=0
fail=0
check() {
    local name=$1
    shift
    if "$@"; then
        printf 'PASS %s\n' "$name"
        pass=$((pass + 1))
    else
        printf 'FAIL %s\n' "$name"
        fail=$((fail + 1))
    fi
}
no_matches() {
    local status
    "$@"
    status=$?
    [[ $status -eq 1 ]]
}
no_non_ascii() { no_matches env LC_ALL=C grep -nP '[^\x00-\x7F]' "$script"; }
no_forbidden() { sed '/^[[:space:]]*#/d' "$script" | no_matches grep -nE '&&|\|\||\?\?'; }
redirect_only_cmd() {
    sed '/^[[:space:]]*#/d; /\$cmdLine = .*start .*2>\&1/d' "$script" | no_matches grep -nF '2>&1'
}
contains() { grep -Fq -- "$1" "$script"; }
ordered() {
    local prior=0 line needle
    for needle in 'cargo fetch --locked' 'cargo run --quiet --frozen -p xtask -- check --frozen' 'cargo build --frozen -p wefton --release --features pdf' "\$versionExe + "; do
        line=$(grep -nF -- "$needle" "$script" | tail -n 1 | cut -d: -f1) || return 1
        [[ -n $line && $line -gt $prior ]] || return 1
        prior=$line
    done
}
cmd_exit() { grep -F '$cmdLine = ' "$script" | grep -Fq 'exit /b %^errorlevel%'; }
version_guard() {
    awk '/\$names\[\$i\].*Test-Path -LiteralPath \$versionExe/ { guard = NR }
         /\$steps\[\$names\[\$i\]\] = Run-Step/ { if (guard && guard < NR) found = 1 }
         END { exit !found }' "$script"
}
check ascii no_non_ascii
check forbidden_operators no_forbidden
check native_redirect redirect_only_cmd
for pattern in 'param(' '[Parameter(Mandatory' '[switch]$RequireAll' 'rustc -Vv' 'x86_64-pc-windows-msvc' '1.99.1' '--no-hardlinks' '--detach' 'status --porcelain' 'start' '/low' '/wait' '$LASTEXITCODE' 'CARGO_BUILD_JOBS' 'RUST_TEST_THREADS' 'CARGO_TARGET_DIR' 'CARGO_NET_OFFLINE' 'cargo fetch --locked' 'cargo run --quiet --frozen -p xtask -- check --frozen' 'cargo build --frozen -p wefton --release --features pdf' '--version' 'Get-FileHash' 'UBR' 'NOT_RUN' 'NOT_APPLICABLE' 'Get-Content' '-Tail 60'; do
    check "$pattern" contains "$pattern"
done
check step_order ordered
check cmd_exit cmd_exit
check version_guard version_guard
total=$((pass + fail))
if (( fail )); then
    printf 'build_ps1_static_test: FAIL %s of %s\n' "$fail" "$total"
    exit 1
fi
printf 'build_ps1_static_test: PASS %s checks\n' "$total"
