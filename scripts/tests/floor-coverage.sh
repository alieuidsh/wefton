#!/bin/sh
# The packed floor must cover every first-release runtime, by name.
set -eu
root=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
gate="$root/scripts/check-floor-coverage.sh"
clis="$root/tools/runtime-list/clis.json"
floor="$root/crates/contracts/assets/runtime-list-floor.json"
twin="$root/tools/runtime-list/floor.json"
reviewed="$root/crates/artifacts/data/reviewed_releases.json"
# The shipped files pass together.
"$gate" "$clis" "$floor" "$twin" "$reviewed"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
# A floor without google.agy is refused, naming it.
python3 - "$floor" "$tmp/noagy.json" <<'PYTHON'
import json
import sys
floor = json.load(open(sys.argv[1]))
floor['clis'] = [b for b in floor['clis'] if b['runtime_id'] != 'google.agy']
json.dump(floor, open(sys.argv[2], 'w'))
PYTHON
if out=$("$gate" "$clis" "$tmp/noagy.json" "$tmp/noagy.json" "$reviewed" 2>&1); then
    echo 'floor without google.agy passed' >&2
    exit 1
fi
case "$out" in
    *google.agy*) ;;
    *) echo "refusal does not name the runtime: $out" >&2; exit 1 ;;
esac
# A block with no versions is refused the same way.
python3 - "$floor" "$tmp/noversions.json" <<'PYTHON'
import json
import sys
floor = json.load(open(sys.argv[1]))
for block in floor['clis']:
    if block['runtime_id'] == 'pi.pi':
        block['versions'] = []
json.dump(floor, open(sys.argv[2], 'w'))
PYTHON
if out=$("$gate" "$clis" "$tmp/noversions.json" "$tmp/noversions.json" "$reviewed" 2>&1); then
    echo 'floor with a version-less pi.pi passed' >&2
    exit 1
fi
case "$out" in
    *pi.pi*) ;;
    *) echo "refusal does not name the runtime: $out" >&2; exit 1 ;;
esac
# Versions without usable evidence do not count: empty platforms for
# every version are refused, naming a runtime that needs them.
python3 - "$floor" "$tmp/noplatforms.json" <<'PYTHON'
import json
import sys
floor = json.load(open(sys.argv[1]))
for block in floor['clis']:
    for version in block.get('versions', []):
        version['platforms'] = []
json.dump(floor, open(sys.argv[2], 'w'))
PYTHON
printf '[]\n' >"$tmp/noreviewed.json"
if out=$("$gate" "$clis" "$tmp/noplatforms.json" "$tmp/noplatforms.json" "$tmp/noreviewed.json" 2>&1); then
    echo 'floor with no platform evidence passed' >&2
    exit 1
fi
case "$out" in
    *openai.codex*) ;;
    *) echo "refusal does not name the runtime: $out" >&2; exit 1 ;;
esac
# A bare floor version counts only when that version has a reviewed artifact.
python3 - "$reviewed" "$tmp/other-version.json" <<'PYTHON'
import json
import sys
rows = json.load(open(sys.argv[1]))
for row in rows:
    if row['runtime_id'] == 'pi.pi':
        row['version'] = '1.9.0'
json.dump(rows, open(sys.argv[2], 'w'))
PYTHON
if out=$("$gate" "$clis" "$floor" "$twin" "$tmp/other-version.json" 2>&1); then
    echo 'floor without a reviewed pi.pi artifact at the floor version passed' >&2
    exit 1
fi
case "$out" in
    *pi.pi*) ;;
    *) echo "refusal does not name the runtime: $out" >&2; exit 1 ;;
esac
# A drifted twin is refused.
if "$gate" "$clis" "$floor" "$tmp/noagy.json" "$reviewed" 2>/dev/null; then
    echo 'drifted floor twin passed' >&2
    exit 1
fi
echo 'floor coverage gate: ok'
