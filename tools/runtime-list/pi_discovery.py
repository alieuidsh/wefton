#!/usr/bin/env python3
"""Discover pi's native release candidate without authorizing execution."""
import json
import re
import sys
import urllib.request

PACKAGE = '@earendil-works/pi-coding-agent'
NATIVE_RELEASE_URL = 'https://api.github.com/repos/earendil-works/pi/releases/latest'
METADATA_URL = 'https://registry.npmjs.org/@earendil-works%2Fpi-coding-agent'
MAX_BYTES = 2 * 1024 * 1024
VERSION = re.compile(r'(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\Z', re.ASCII)


def parse_registry_latest(raw):
    if not isinstance(raw, bytes) or len(raw) > MAX_BYTES:
        raise ValueError('invalid pi registry metadata')
    try:
        data = json.loads(raw)
        version = data['dist-tags']['latest']
        if data['name'] != PACKAGE or not isinstance(version, str) or len(version) > 40 or not VERSION.fullmatch(version):
            raise ValueError('invalid pi registry identity or version')
        return version
    except (KeyError, TypeError, UnicodeError, json.JSONDecodeError):
        raise ValueError('invalid pi registry metadata') from None


def parse_native_release(raw):
    """Discover the Linux native asset; this is not publisher evidence."""
    if not isinstance(raw, bytes) or len(raw) > MAX_BYTES:
        raise ValueError('invalid pi native release')
    try:
        data = json.loads(raw)
        tag = data['tag_name']
        if not isinstance(tag, str) or not tag.startswith('v'):
            raise ValueError('invalid pi native tag')
        version = tag[1:]
        if len(version) > 40 or not VERSION.fullmatch(version) or data['draft'] is not False or data['prerelease'] is not False:
            raise ValueError('invalid pi native tag')
        name = 'pi-linux-x64.tar.gz'
        expected = f'https://github.com/earendil-works/pi/releases/download/{tag}/{name}'
        assets = [a for a in data['assets'] if a.get('name') == name]
        if len(assets) != 1 or assets[0].get('browser_download_url') != expected:
            raise ValueError('invalid pi native asset')
        return {'version': version, 'url': expected, 'authorized': False}
    except (AttributeError, KeyError, TypeError, UnicodeError, json.JSONDecodeError):
        raise ValueError('invalid pi native release') from None


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise ValueError('registry redirect refused')



MAX_ARCHIVE_BYTES = 512 * 1024 * 1024


def measure_native(version, url, fetch=None):
    """Measure the fixed Linux archive, without authorizing it."""
    import base64
    import hashlib
    import io
    from urllib.parse import urlsplit
    if not isinstance(version, str) or len(version) > 40 or not VERSION.fullmatch(version):
        raise ValueError('invalid pi version')
    expected = f'https://github.com/earendil-works/pi/releases/download/v{version}/pi-linux-x64.tar.gz'
    if url != expected:
        raise ValueError('invalid pi archive URL')
    if fetch is None:
        class AssetRedirect(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, req, fp, code, msg, headers, newurl):
                parsed = urlsplit(newurl)
                if (parsed.scheme != 'https' or parsed.hostname != 'release-assets.githubusercontent.com'
                        or parsed.username or parsed.password or parsed.port not in (None, 443)):
                    raise ValueError('pi archive redirect refused')
                return super().redirect_request(req, fp, code, msg, headers, newurl)
        opener = urllib.request.build_opener(AssetRedirect())
        response = opener.open(urllib.request.Request(url, headers={'User-Agent': 'wefton-runtime-list'}), timeout=120)
    else:
        response = io.BytesIO(fetch(url, MAX_ARCHIVE_BYTES))
    digest = hashlib.sha512()
    size = 0
    with response:
        while True:
            chunk = response.read(min(1024 * 1024, MAX_ARCHIVE_BYTES + 1 - size))
            if not chunk:
                break
            size += len(chunk)
            if size > MAX_ARCHIVE_BYTES:
                raise ValueError('pi archive too large')
            digest.update(chunk)
    if not size:
        raise ValueError('empty pi archive')
    return {'url': url, 'size': size, 'sri': 'sha512-' + base64.b64encode(digest.digest()).decode(), 'authorized': False}


def poll_measured(path, now, fetch_metadata=None, measure=measure_native, force_event=False):
    """Persist pi archive observations; eligibility does not sign a row."""
    import base64
    import importlib.util
    from pathlib import Path
    spec = importlib.util.spec_from_file_location('observation_clock', Path(__file__).with_name('observation_clock.py'))
    clock = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(clock)
    records = clock.load_state(path)
    previous = records.get('pi.pi')
    if force_event and clock._valid_state(previous, now) and previous.get('failures') == 0:
        previous = clock.event(previous, now)
    if not clock.due(previous, now):
        return {'looked': False, 'eligible': False, 'authorized': False}
    retry = records.get('pi.pi.retry', {})
    if isinstance(retry, dict) and type(retry.get('until')) is int and now < retry['until'] <= now + clock.MAX_INTERVAL:
        return {'looked': False, 'eligible': False, 'authorized': False}
    try:
        if fetch_metadata is None:
            opener = urllib.request.build_opener(NoRedirect())
            req = urllib.request.Request(NATIVE_RELEASE_URL, headers={'Accept': 'application/vnd.github+json', 'User-Agent': 'wefton-runtime-list'})
            with opener.open(req, timeout=30) as response:
                raw = response.read(MAX_BYTES + 1)
        else:
            raw = fetch_metadata()
        candidate = parse_native_release(raw)
        measured = measure(candidate['version'], candidate['url'])
        if measured.get('url') != candidate['url'] or not measured.get('sri', '').startswith('sha512-'):
            raise ValueError('invalid pi measurement')
        digest = base64.b64decode(measured['sri'][7:], validate=True)
        if len(digest) != 64:
            raise ValueError('invalid pi digest')
        state, eligible = clock.observe(previous, (candidate['version'], candidate['url'], measured.get('size'), digest.hex()), now)
    except (OSError, ValueError, KeyError):
        if clock._valid_state(previous, now):
            records['pi.pi'] = clock.failed(previous, now)
        else:
            records['pi.pi.retry'] = {'until': now + clock.MIN_INTERVAL}
        clock.save_state(path, records)
        return {'looked': True, 'eligible': False, 'authorized': False, 'error': 'look_failed'}
    records.pop('pi.pi.retry', None)
    records['pi.pi'] = state
    clock.save_state(path, records)
    return {'version': candidate['version'], 'looked': True, 'eligible': eligible, 'authorized': False}

def main():
    opener = urllib.request.build_opener(NoRedirect())
    native_request = urllib.request.Request(NATIVE_RELEASE_URL, headers={'Accept': 'application/vnd.github+json', 'User-Agent': 'wefton-runtime-list'})
    with opener.open(native_request, timeout=30) as response:
        native = parse_native_release(response.read(MAX_BYTES + 1))
    print(json.dumps({'native_candidate': native, 'runtime_id': 'pi.pi',
                      'source': 'GitHub native release', 'authorized': False}, sort_keys=True))


if __name__ == '__main__':
    import argparse
    import time
    parser = argparse.ArgumentParser()
    parser.add_argument('--state', help='persist native archive observations')
    parser.add_argument('--event', default='schedule')
    args = parser.parse_args()
    try:
        if args.state:
            print(json.dumps(poll_measured(args.state, int(time.time()), force_event=args.event in ('push', 'workflow_dispatch')), sort_keys=True))
        else:
            main()
    except (OSError, ValueError) as error:
        sys.exit(f'pi discovery failed: {error}')
