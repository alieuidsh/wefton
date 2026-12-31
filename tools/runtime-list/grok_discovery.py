"""Conservative Grok unified-channel observation; never authorizes a release.

The caller must persist state in trusted monotonic storage. A mature observation
is only a prerequisite for the independent observations and scoped signatures.
"""
import re
import sys

POINTER = 'https://x.ai/cli/unified/latest'
_VERSION = re.compile(r'2\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\Z', re.ASCII)


def parse_pointer(raw):
    try:
        value = raw.decode('ascii').strip()
    except (UnicodeError, AttributeError):
        raise ValueError('invalid Grok pointer') from None
    if not _VERSION.fullmatch(value) or len(value) > 40:
        raise ValueError('invalid Grok 2.x version')
    return value


def artifact_url(version):
    if not isinstance(version, str) or len(version) > 40 or not _VERSION.fullmatch(version):
        raise ValueError('invalid Grok 2.x version')
    return f'https://x.ai/cli/unified/agent-host-{version}-linux-x86_64'


def observe(state, version, now):
    artifact_url(version)
    if type(now) is not int or now < 0:
        raise ValueError('invalid observation time')
    if state is not None:
        if not isinstance(state, dict) or set(state) != {'version', 'first_seen', 'last_seen'}:
            raise ValueError('invalid observation state')
        artifact_url(state['version'])
        first, last = state['first_seen'], state['last_seen']
        if type(first) is not int or type(last) is not int or first < 0 or last < first or now < last:
            raise ValueError('invalid observation time')
        if tuple(map(int, version.split('.'))) < tuple(map(int, state['version'].split('.'))):
            raise ValueError('Grok version rollback')
        if state['version'] == version:
            return {'version': version, 'first_seen': first, 'last_seen': now}, now - first >= 7 * 86400
    return {'version': version, 'first_seen': now, 'last_seen': now}, False


def fetch_pointer(url):
    """Read the one permitted pointer; reject redirects and oversized replies."""
    import urllib.request
    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *args, **kwargs):
            raise ValueError('Grok pointer redirect refused')
    if url != POINTER:
        raise ValueError('unapproved Grok pointer')
    opener = urllib.request.build_opener(NoRedirect())
    with opener.open(urllib.request.Request(POINTER, headers={'User-Agent': 'wefton-runtime-list'}), timeout=30) as response:
        body = response.read(257)
    if len(body) > 256:
        raise ValueError('Grok pointer too large')
    return body


def poll(path, now, fetch=fetch_pointer):
    """Persist a local observation. It cannot itself authorize a signed row."""
    import json
    import os
    import tempfile
    from pathlib import Path
    path = Path(path)
    state = json.loads(path.read_text()) if path.exists() else None
    version = parse_pointer(fetch(POINTER))
    state, mature = observe(state, version, now)
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, temp = tempfile.mkstemp(prefix='.grok-observation-', dir=path.parent)
    try:
        with os.fdopen(fd, 'w') as output:
            json.dump(state, output, sort_keys=True)
            output.write('\n')
            output.flush()
            os.fsync(output.fileno())
        os.replace(temp, path)
    finally:
        if os.path.exists(temp):
            os.unlink(temp)
    return {'version': version, 'artifact_url': artifact_url(version), 'mature': mature, 'authorized': False}


MAX_ARTIFACT_BYTES = 512 * 1024 * 1024

def measure_artifact(version, mature, fetch=None, destination=None):
    """Measure a mature candidate; this alone never authorizes a release."""
    import base64
    import hashlib
    import urllib.request
    url = artifact_url(version)
    if mature is not True:
        raise ValueError('Grok observation is not mature')
    if fetch is None:
        class NoRedirect(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, *args, **kwargs):
                raise ValueError('Grok artifact redirect refused')
        opener = urllib.request.build_opener(NoRedirect())
        response = opener.open(urllib.request.Request(url, headers={'User-Agent': 'wefton-runtime-list'}), timeout=120)
    else:
        import io
        response = io.BytesIO(fetch(url, MAX_ARTIFACT_BYTES))
    import os
    digest = hashlib.sha512()
    size = 0
    staged = None
    try:
        if destination is not None:
            fd = os.open(destination, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            staged = os.fdopen(fd, 'wb')
        with response:
            while True:
                chunk = response.read(min(1024 * 1024, MAX_ARTIFACT_BYTES + 1 - size))
                if not chunk:
                    break
                size += len(chunk)
                if size > MAX_ARTIFACT_BYTES:
                    raise ValueError('Grok artifact too large')
                digest.update(chunk)
                if staged is not None:
                    staged.write(chunk)
        if not size:
            raise ValueError('empty Grok artifact')
        if staged is not None:
            staged.flush()
            os.fsync(staged.fileno())
            staged.close()
    except BaseException:
        if staged is not None:
            staged.close()
            os.unlink(destination)
        raise
    return {'url': url, 'size': size, 'sri': 'sha512-' + base64.b64encode(digest.digest()).decode('ascii'), 'authorized': False}


def observe_measurement(state, version, measurement, now):
    """Compare complete measured artifacts; eligibility alone grants no authority."""
    import base64
    import importlib.util
    from pathlib import Path
    if not isinstance(measurement, dict) or measurement.get('url') != artifact_url(version):
        raise ValueError('invalid Grok measurement')
    sri = measurement.get('sri')
    if not isinstance(sri, str) or not sri.startswith('sha512-'):
        raise ValueError('invalid Grok measurement')
    try:
        digest = base64.b64decode(sri[7:], validate=True)
    except ValueError:
        raise ValueError('invalid Grok measurement') from None
    if len(digest) != 64:
        raise ValueError('invalid Grok measurement')
    spec = importlib.util.spec_from_file_location('observation_clock', Path(__file__).with_name('observation_clock.py'))
    clock = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(clock)
    return clock.observe(state, (version, measurement['url'], measurement.get('size'), digest.hex()), now)


def poll_measured(path, now, fetch=fetch_pointer, measure=None, force_event=False):
    """Persist a measured observation; this result has no signing authority."""
    import importlib.util
    from pathlib import Path
    spec = importlib.util.spec_from_file_location('observation_clock', Path(__file__).with_name('observation_clock.py'))
    clock = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(clock)
    records = clock.load_state(path)
    previous = records.get('xai.grok')
    if force_event and clock._valid_state(previous, now) and previous.get('failures') == 0:
        previous = clock.event(previous, now)
    if not clock.due(previous, now):
        return {'looked': False, 'eligible': False, 'authorized': False}
    retry = records.get('xai.grok.retry', {})
    if isinstance(retry, dict) and type(retry.get('until')) is int and now < retry['until'] <= now + clock.MAX_INTERVAL:
        return {'looked': False, 'eligible': False, 'authorized': False}
    try:
        version = parse_pointer(fetch(POINTER))
        measured = (measure or (lambda v: measure_artifact(v, True)))(version)
        state, eligible = observe_measurement(previous, version, measured, now)
    except (OSError, ValueError, KeyError):
        if clock._valid_state(previous, now):
            records['xai.grok'] = clock.failed(previous, now)
        else:
            records['xai.grok.retry'] = {'until': now + clock.MIN_INTERVAL}
        clock.save_state(path, records)
        return {'looked': True, 'eligible': False, 'authorized': False, 'error': 'look_failed'}
    records.pop('xai.grok.retry', None)
    records['xai.grok'] = state
    clock.save_state(path, records)
    return {'version': version, 'looked': True, 'eligible': eligible, 'authorized': False}


if __name__ == '__main__':
    import argparse
    import json
    import time
    parser = argparse.ArgumentParser(description='Observe the Grok unified pointer without authorizing a release')
    parser.add_argument('--state', required=True, help='durable observation file (not signing authority)')
    parser.add_argument('--event', default='schedule')
    parser.add_argument('--measured-observation', action='store_true', help='compare measured artifacts and persist observation (no signing authority)')
    parser.add_argument('--measure', action='store_true', help='measure the mature candidate on the runner (never authorizes it)')
    parser.add_argument('--destination', help='new private file for the measured artifact')
    args = parser.parse_args()
    if args.destination and not args.measure:
        parser.error('--destination requires --measure')
    if args.measured_observation:
        if args.measure or args.destination:
            parser.error('--measured-observation cannot be combined with --measure or --destination')
        print(json.dumps(poll_measured(args.state, int(time.time()), force_event=args.event in ('push', 'workflow_dispatch')), sort_keys=True))
        sys.exit(0)
    result = poll(args.state, int(time.time()))
    if args.measure:
        result['artifact'] = measure_artifact(result['version'], result['mature'], destination=args.destination)
    print(json.dumps(result, sort_keys=True))
