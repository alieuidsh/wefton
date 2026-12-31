#!/usr/bin/env python3
"""Compare Linux runtime versions. This report cannot authorize an install."""
import argparse
from pathlib import Path
import subprocess
import time

import grok_discovery
import pi_discovery
import pipeline
import workflow_due

HERE = Path(__file__).resolve().parent
FLOOR = HERE.parents[1] / 'crates/contracts/assets/runtime-list-floor.json'
LIVE = 'https://raw.githubusercontent.com/alieuidsh/wefton/runtime-list/v1/runtime-list.json'


def newest(cfg):
    rid = cfg['runtime_id']
    if rid == 'xai.grok':
        return grok_discovery.parse_pointer(grok_discovery.fetch_pointer(grok_discovery.POINTER))
    if rid == 'pi.pi':
        raw = pipeline.fetch_vendor_metadata(pi_discovery.NATIVE_RELEASE_URL)
        return pi_discovery.parse_native_release(raw)['version']
    if rid == 'google.agy':
        return workflow_due.agy_latest()
    if rid == 'meta.muse':
        return pipeline.muse_stable_manifest(cfg)[0]
    return pipeline.npm_latest('https://registry.npmjs.org', cfg['npm_package'])


def versions(doc):
    return {rid: max((v['version'] for v in cli['versions']
                      if any(p['os'] == 'linux' and p['arch'] == 'x86_64'
                             for p in v['platforms'])), default=None, key=pipeline.semver)
            for rid, cli in pipeline.blocks(doc).items()}


def age_days(rid, version, now):
    # Use the commit of this vendor's actual row, not the last edit of
    # the whole list. A new release of one vendor never resets another.
    lines = pipeline.ci_read_bytes(FLOOR).decode().splitlines()
    start = next(i for i, line in enumerate(lines) if f'"runtime_id": "{rid}"' in line)
    row = next(i + 1 for i, line in enumerate(lines[start:], start)
               if f'"version": "{version}"' in line)
    output = subprocess.check_output(
        ['git', 'blame', '--porcelain', '-L', f'{row},{row}', '--', FLOOR.name],
        cwd=FLOOR.parent, timeout=15, text=True)
    stamp = next(int(line.split()[1]) for line in output.splitlines()
                 if line.startswith('committer-time '))
    return max(0, now - stamp) // 86400


def overdue(embedded, vendor, age):
    return age > 14 and pipeline.semver(embedded) < pipeline.semver(vendor)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--live', type=Path, help='saved live list or envelope')
    args = parser.parse_args()
    embedded = versions(pipeline.ci_read_document(FLOOR))
    try:
        live = versions(pipeline.ci_read_document(args.live) if args.live else
                        pipeline.ci_decode_document(pipeline.fetch_vendor_metadata(LIVE)))
    except (OSError, ValueError, KeyError, TypeError):
        live = {}
    print(f'{"Runtime":18} {"Embedded":21} {"Live":21} {"Vendor":21} Age (days)')
    failed = False
    now = int(time.time())
    for cfg in pipeline.ci_read_json(HERE / 'clis.json')['clis']:
        rid = cfg['runtime_id']
        current = embedded[rid]
        age = age_days(rid, current, now)
        try:
            vendor = newest(cfg)
            late = overdue(current, vendor, age)
            failed |= late
            status = ' overdue' if late else ''
        except (OSError, ValueError, KeyError, TypeError):
            vendor, status, failed = 'unavailable', ' lookup failed', True
        print(f'{rid:18} {current:21} {live.get(rid) or "unavailable":21} {vendor:21} {age}{status}')
    return int(failed)


if __name__ == '__main__':
    raise SystemExit(main())
