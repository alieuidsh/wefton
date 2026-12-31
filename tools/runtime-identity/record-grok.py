#!/usr/bin/env python3
"""Record the SHA-256 of a local Grok executable."""
import base64
import hashlib
import json
import pathlib
import sys

if len(sys.argv) != 2:
    sys.exit('usage: python3 tools/runtime-identity/record-grok.py APPROVED_LOCAL_FILE')
path = pathlib.Path(sys.argv[1])
if not path.is_file() or path.is_symlink():
    sys.exit('approved file must be a regular, non-symlink file')
digest = hashlib.sha256()
artifact_digest = hashlib.sha512()
with path.open('rb') as source:
    for chunk in iter(lambda: source.read(1024 * 1024), b''):
        digest.update(chunk)
        artifact_digest.update(chunk)
table = pathlib.Path(__file__).resolve().parents[2] / 'crates/transports/data/reviewed_runtimes.json'
rows = json.loads(table.read_text())
matches = [row for row in rows if row['runtime_id'] == 'xai.grok' and row['os'] == 'linux' and row['arch'] == 'x86_64']
if len(matches) != 1:
    sys.exit('expected exactly one Linux x86_64 Grok identity')
releases = json.loads((table.parents[2] / 'artifacts/data/reviewed_releases.json').read_text())
release_matches = [r for r in releases if r['runtime_id'] == 'xai.grok']
if len(release_matches) != 1 or matches[0]['runtime_version'] != release_matches[0]['version']:
    sys.exit('Grok identity version does not match the reviewed release')
artifacts = [a for a in release_matches[0]['artifacts'] if a['os'] == 'linux' and a['arch'] == 'x86_64']
if len(artifacts) != 1:
    sys.exit('expected exactly one Linux x86_64 Grok release artifact')
actual_sri = 'sha512-' + base64.b64encode(artifact_digest.digest()).decode('ascii')
if actual_sri != artifacts[0]['sri']:
    sys.exit('approved file does not match reviewed Grok artifact SHA-512')
matches[0]['binary_hash'] = digest.hexdigest()
table.write_text(json.dumps(rows, indent=2) + '\n')
print('Recorded SHA-256 for Grok; verify the approved file matches the reviewed release')
