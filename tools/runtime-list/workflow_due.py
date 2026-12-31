"""Cheap workflow scheduling; no result from this module authorizes a row."""
import argparse
import datetime
import json
from pathlib import Path
import re
import time

import observation_clock as clock
import pipeline


def observe_pointer(state, now, fetch, force_event=False):
    clock._time(now)
    valid = (isinstance(state, dict) and type(state.get('last_seen')) is int
             and type(state.get('next_look')) is int and type(state.get('failures')) is int
             and isinstance(state.get('version'), str)
             and 0 <= state['last_seen'] <= now and state['next_look'] >= 0
             and 0 <= state['failures'] <= 5
             and (state.get('changed_at') is None or
                  (type(state['changed_at']) is int and 0 <= state['changed_at'] <= state['last_seen'])))
    if not valid:
        state = None
    if state is not None and force_event and state['failures'] == 0 and now - state['last_seen'] >= clock.COALESCE:
        state = dict(state, next_look=min(state['next_look'], now))
    if state is not None and now < state['next_look']:
        return state, False
    try:
        version = fetch()
        if not isinstance(version, str) or not re.fullmatch(r'[0-9A-Za-z.+-]{1,80}', version):
            raise ValueError('invalid pointer')
    except (OSError, ValueError, KeyError, TypeError):
        failures = min((state['failures'] if state else 0) + 1, 5)
        previous = state or {'version': '', 'last_seen': 0, 'changed_at': None}
        return {**previous, 'failures': failures,
                'next_look': now + min(clock.MAX_INTERVAL, clock.MIN_INTERVAL * 2 ** (failures - 1))}, False
    changed = (state.get('changed_at') if state and state['version'] == version else now) if state else None
    spacing = clock.QUIET if changed is None else clock.interval_for_age(now - changed)
    return {'version': version, 'last_seen': now, 'changed_at': changed,
            'next_look': now + spacing, 'failures': 0}, True


def should_run(looked, event, renew_due):
    return looked or event in ('push', 'workflow_dispatch') or renew_due




def observe_muse(records, cfg, version, manifest, now, force_event=False):
    names = {'x86_linux': 'muse-x86-linux', 'x86_windows': 'muse-x86-windows.exe'}
    for platform in cfg.get('platforms', []):
        selector = platform.get('manifest_artifact')
        name = names.get(selector)
        if name is None:
            continue
        item = pipeline.manifest_artifact(manifest, selector)
        if not isinstance(item, dict):
            raise ValueError('missing Muse artifact')
        url = f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file={name}'
        checksum = item.get('checksum')
        if not isinstance(checksum, str):
            raise ValueError('invalid Muse checksum')
        sha = checksum.lower().removeprefix('sha256:')
        size = item.get('size')
        if item.get('url') != url or type(size) is not int or not 0 < size <= pipeline.FETCH_LIMIT or re.fullmatch(r'[0-9a-f]{64}', sha) is None:
            raise ValueError('invalid Muse artifact')
        key = f"meta.muse/{platform['os']}/{platform['arch']}"
        previous = records.get(key)
        if force_event and clock._valid_state(previous, now) and previous.get('failures') == 0:
            previous = clock.event(previous, now)
        artifact = (version, url, size, sha)
        if clock.due(previous, now) or not isinstance(previous, dict) or tuple(previous.get('artifact', ())) != artifact:
            records[key], _ = clock.observe(previous, artifact, now)

AGY_POINTER = 'https://storage.googleapis.com/antigravity-public/antigravity-cli/latest'


def agy_latest():
    try:
        version = pipeline.fetch_vendor_metadata(AGY_POINTER).decode('ascii').strip()
    except UnicodeError:
        raise ValueError('invalid agy pointer') from None
    if len(version) > 40 or re.fullmatch(r'(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', version) is None:
        raise ValueError('invalid agy pointer')
    return version


AGY_MANIFEST = 'https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64.json'


def fetch_agy_size(url):
    import urllib.request
    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *args, **kwargs):
            raise ValueError('agy redirect refused')
    opener = urllib.request.build_opener(NoRedirect())
    request = urllib.request.Request(url, method='HEAD', headers={'User-Agent': 'wefton-runtime-list'})
    with opener.open(request, timeout=30) as response:
        value = response.headers.get('Content-Length', '')
    if not value.isascii() or not value.isdigit():
        raise ValueError('agy size unavailable')
    return int(value)


def observe_agy(records, version, info, now, get_size=fetch_agy_size, force_event=False):
    if not isinstance(info, dict):
        raise ValueError('invalid agy manifest')
    url, sha = info.get('url'), info.get('sha512')
    pattern = r'https://storage\.googleapis\.com/antigravity-public/antigravity-cli/' + re.escape(version) + r'-[0-9]+/linux-x64/cli_linux_x64\.tar\.gz'
    if (info.get('version') != version or not isinstance(url, str) or re.fullmatch(pattern, url) is None
            or not isinstance(sha, str) or re.fullmatch(r'[0-9a-f]{128}', sha) is None):
        raise ValueError('invalid agy manifest')
    size = get_size(url)
    if type(size) is not int or not 0 < size <= pipeline.FETCH_LIMIT:
        raise ValueError('invalid agy size')
    artifact = (version, url, size, sha)
    previous = records.get('google.agy')
    if force_event and clock._valid_state(previous, now) and previous.get('failures') == 0:
        previous = clock.event(previous, now)
    if clock.due(previous, now) or not isinstance(previous, dict) or tuple(previous.get('artifact', ())) != artifact:
        records['google.agy'], _ = clock.observe(previous, artifact, now)

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--state', required=True)
    parser.add_argument('--current', required=True)
    parser.add_argument('--config', default=str(Path(__file__).with_name('clis.json')))
    parser.add_argument('--grok-result', required=True)
    parser.add_argument('--pi-result', required=True)
    parser.add_argument('--event', required=True)
    args = parser.parse_args()
    now = int(time.time())
    records = clock.load_state(args.state)
    config = json.loads(Path(args.config).read_text())
    observations = [json.loads(Path(p).read_text()) for p in (args.grok_result, args.pi_result)]
    looked = any(result.get('looked') is True and 'error' not in result for result in observations)
    for cfg in config['clis']:
        rid = cfg['runtime_id']
        if rid in ('xai.grok', 'pi.pi'):
            continue
        def pointer():
            if rid == 'google.agy':
                version = agy_latest()
                info = json.loads(pipeline.fetch_vendor_metadata(AGY_MANIFEST))
                observe_agy(records, version, info, now, force_event=args.event in ('push', 'workflow_dispatch'))
                return version
            probe = pipeline.ci_probe_args('', '', 120, '', 'https://registry.npmjs.org')
            lookup = dict(cfg, latest_url=pipeline.MUSE_STABLE_POINTER) if rid == 'meta.muse' else cfg
            version, manifest = pipeline.ci_latest_for(lookup, {}, probe)
            if version is None:
                raise ValueError('pointer unavailable')
            if rid == 'meta.muse':
                observe_muse(records, cfg, version, manifest, now, force_event=args.event in ('push', 'workflow_dispatch'))
            return version
        key = 'pointer.' + rid
        records[key], did_look = observe_pointer(records.get(key), now, pointer, force_event=args.event in ('push', 'workflow_dispatch'))
        if rid == 'meta.muse' and did_look:
            pending = [v['next_look'] for k, v in records.items()
                       if k.startswith('meta.muse/') and v.get('confirmed') is not True
                       and type(v.get('next_look')) is int]
            if pending:
                records[key]['next_look'] = min(records[key]['next_look'], min(pending))
        if rid == 'google.agy' and did_look:
            artifact_state = records.get('google.agy', {})
            if artifact_state.get('confirmed') is not True and type(artifact_state.get('next_look')) is int:
                records[key]['next_look'] = min(records[key]['next_look'], artifact_state['next_look'])
        looked = looked or did_look
    clock.save_state(args.state, records)
    try:
        expires = pipeline.ci_expires_at(pipeline.ci_read_document(args.current))
        renew_due = expires <= datetime.datetime.fromtimestamp(now, datetime.timezone.utc) + datetime.timedelta(days=21)
    except (OSError, ValueError, KeyError, TypeError):
        renew_due = True
    print(json.dumps({'run': should_run(looked, args.event, renew_due)}, sort_keys=True))


if __name__ == '__main__':
    main()
