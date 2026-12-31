#!/bin/sh
# THE FIRST USE: the packed floor must hold at least one accepted version of
# every first-release runtime, or a fresh install cannot set that runtime up.
# Refuses by name; also refuses when the follower's twin floor drifts from
# the compiled one.
set -eu
[ "$#" -eq 4 ] || { echo 'usage: check-floor-coverage.sh <clis.json> <floor.json> <twin-floor.json> <reviewed-releases.json>' >&2; exit 2; }
python3 - "$1" "$2" "$3" "$4" <<'PYTHON'
import json
import sys

def read_list(path):
    limit = 4 * 1024 * 1024
    with open(path, 'rb') as source:
        data = source.read(limit + 1)
    if len(data) > limit:
        sys.exit('runtime_list_rejected: Floor coverage input is over 4 MiB / 基礎清單涵蓋率的輸入超過 4 MiB')
    return data

clis = json.loads(read_list(sys.argv[1]))['clis']
expected = [row['runtime_id'] for row in clis]
# First-use setup can also fetch a floor version from the compiled reviewed
# table. The follower's discovery method does not determine setup coverage.
reviewed_versions = {(row['runtime_id'], row['version'])
                     for row in json.loads(read_list(sys.argv[4]))
                     if row.get('artifacts')}
floor_text = read_list(sys.argv[2])
floor = json.loads(floor_text)
covered = {block['runtime_id'] for block in floor.get('clis', [])
           if any(version.get('platforms')
                  or (block['runtime_id'], version['version']) in reviewed_versions
                  for version in block.get('versions', []))}
missing = [rid for rid in expected if rid not in covered]
if missing:
    names = ', '.join(missing)
    sys.exit('runtime_list_rejected: The packed floor holds no accepted version of {} / 打包的基礎清單缺少以下執行階段的可接受版本：{}'.format(names, names))
if read_list(sys.argv[3]) != floor_text:
    sys.exit('runtime_list_rejected: The follower floor twin differs from the compiled floor / 跟隨器用的基礎清單副本與編譯內嵌的不一致')
PYTHON
