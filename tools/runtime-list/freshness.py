#!/usr/bin/env python3
"""Compare Linux runtime versions. This report cannot authorize an install."""
import argparse
from http.client import HTTPException
import json
from pathlib import Path
import re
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


ROW_ERRORS = (HTTPException, OSError, ValueError, LookupError, TypeError, AttributeError,
              StopIteration, subprocess.SubprocessError)


def versions(doc):
    if not isinstance(doc['clis'], list):
        raise ValueError('invalid runtime list')
    result = {}
    for cli in doc['clis']:
        rid = cli.get('runtime_id') if isinstance(cli, dict) else None
        if not isinstance(rid, str) or not rid:
            result[None] = None
            continue
        try:
            if rid in result:
                raise ValueError('duplicate runtime')
            pipeline.blocks({'schema': doc['schema'], 'clis': [cli]})
            result[rid] = max((v['version'] for v in cli['versions']
                               if any(p['os'] == 'linux' and p['arch'] == 'x86_64'
                                      for p in v['platforms'])), key=pipeline.semver)
        except ROW_ERRORS:
            result[rid] = None
    return result


def version_offsets(floor):
    # Pair each version string with its source offset before parsing.
    # JSON nesting distinguishes identical versions in different runtimes
    # even if keys are reordered or the file is compact.
    located = json.loads(re.sub(r'("version"\s*:\s*)("[^"\\]*")',
                                lambda m: f'{m[1]}[{m.start(2)},{m[2]}]', floor))
    offsets = {}
    for cli in located['clis']:
        try:
            for row in cli['versions']:
                offset, version = row['version']
                offsets[cli['runtime_id'], version] = offset
        except ROW_ERRORS:
            continue
    return offsets


def age_days(floor, offset, now):
    row = floor.count('\n', 0, offset) + 1
    output = subprocess.check_output(
        ['git', 'blame', '--contents', '-', '--porcelain', '-L', f'{row},{row}', '--', FLOOR.name],
        cwd=FLOOR.parent, timeout=15, text=True, input=floor)
    stamp = next(int(line.split()[1]) for line in output.splitlines()
                 if line.startswith('committer-time '))
    return max(0, now - stamp) // 86400


def overdue(embedded, vendor, age):
    return age > 14 and pipeline.semver(embedded) < pipeline.semver(vendor)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--live', type=Path, help='saved live list or envelope')
    args = parser.parse_args()
    try:
        floor = pipeline.ci_read_bytes(FLOOR).decode()
        embedded = versions(json.loads(floor))
        offsets = version_offsets(floor)
    except ROW_ERRORS:
        embedded, offsets = {}, {}
    try:
        live = versions(pipeline.ci_read_document(args.live) if args.live else
                        pipeline.ci_decode_document(pipeline.fetch_vendor_metadata(LIVE)))
    except ROW_ERRORS:
        live = {}
    print(f'{"Runtime":18} {"Embedded":21} {"Live":21} {"Vendor":21} Age (days)')
    configs = pipeline.ci_read_json(HERE / 'clis.json')['clis']
    configured = {cfg['runtime_id'] for cfg in configs
                  if isinstance(cfg, dict) and isinstance(cfg.get('runtime_id'), str)}
    failed = not embedded
    for rid, current in embedded.items():
        if not current and rid not in configured:
            print(f'{rid or "unknown runtime"}: embedded version lookup failed')
            failed = True
    now = int(time.time())
    for cfg in configs:
        rid = cfg.get('runtime_id') if isinstance(cfg, dict) else None
        if not isinstance(rid, str) or not rid:
            print('unknown runtime: configuration lookup failed')
            failed = True
            continue
        current = embedded.get(rid)
        age = vendor = 'unavailable'
        stage = 'embedded version'
        try:
            if not current:
                raise ValueError('no embedded version')
            stage = 'age'
            age = age_days(floor, offsets[rid, current], now)
            stage = 'vendor'
            vendor = newest(cfg)
            if not isinstance(vendor, str):
                raise ValueError('invalid vendor version')
            late = overdue(current, vendor, age)
            failed |= late
            status = ' overdue' if late else ''
        except ROW_ERRORS:
            vendor, status, failed = 'unavailable', f' {stage} lookup failed', True
        print(f'{rid:18} {current or "unavailable":21} {live.get(rid) or "unavailable":21} '
              f'{vendor:21} {age}{status}')
    return int(failed)


if __name__ == '__main__':
    raise SystemExit(main())
