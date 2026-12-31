#!/usr/bin/env python3
"""Publisher of reviewed runtime lists; network and commands are injectable for tests."""
import argparse
import base64
import copy
import datetime
import hashlib
import io
import ipaddress
import json
import os
from pathlib import Path
import re
import shlex
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request

KEY_IDS = ('wefton-cli-list-1', 'wefton-cli-list-2')
NPM_KEY_ID = 'SHA256:DhQ8wR5APBvFHLF/+Tc+AYvPOdTpcIDqOhxsBHRwC7U'
ADAPTER = Path(__file__).with_name('candidate_probe.py')
# Bounds: vendor metadata documents are kilobytes; tarballs stream through
# the same fetch with a generous cap; one candidate verdict never exceeds
# a megabyte of machine JSON.
DOC_LIMIT = 4 * 1024 * 1024
FETCH_LIMIT = 1024 * 1024 * 1024
VERDICT_MAX_BYTES = 1024 * 1024


def b64(s):
    return base64.b64decode(s, validate=True)


def fetch(url, limit=FETCH_LIMIT):
    with urllib.request.urlopen(url, timeout=30) as response:
        chunks = []
        remaining = limit + 1
        while remaining > 0:
            data = response.read(min(65536, remaining))
            if not data:
                break
            chunks.append(data)
            remaining -= len(data)
        body = b''.join(chunks)
        if len(body) > limit:
            raise ValueError('response over the size limit')
        return body


def read_source(source):
    if '://' in source:
        return fetch(source)
    return Path(source).read_bytes()


def run(args, **kwargs):
    return subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kwargs)


def verify_ed(payload, signature, pubkey, tmp):
    raw = b64(Path(pubkey).read_text().strip())
    if len(raw) != 32:
        return False
    (tmp / 'ed.der').write_bytes(bytes.fromhex('302a300506032b6570032100') + raw)
    (tmp / 'payload').write_bytes(payload)
    (tmp / 'signature').write_bytes(signature)
    return run(['openssl', 'pkeyutl', '-verify', '-pubin', '-inkey', str(tmp / 'ed.der'),
                '-keyform', 'DER', '-rawin', '-in', str(tmp / 'payload'),
                '-sigfile', str(tmp / 'signature')]).returncode == 0


def load_document(source, pubkey, tmp, floor=False):
    obj = json.loads(read_source(source))
    if not floor:
        if set(obj) != {'key_id', 'payload', 'signature'} or obj['key_id'] not in KEY_IDS:
            raise ValueError('invalid envelope')
        payload, sig = b64(obj['payload']), b64(obj['signature'])
        if not verify_ed(payload, sig, pubkey, tmp):
            raise ValueError('invalid document signature')
        obj = json.loads(payload)
    return obj


def semver(version):
    m = re.fullmatch(r'(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?', version)
    if not m:
        raise ValueError('invalid version')
    pre = m.group(4)
    ids = tuple((0, int(x)) if x.isdigit() else (1, x) for x in pre.split('.')) if pre else ()
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)), 0 if pre else 1, ids)


def blocks(doc):
    if type(doc['schema']) is not int or doc['schema'] != 1 or not isinstance(doc['clis'], list):
        raise ValueError('invalid document')
    result = {}
    for cli in doc['clis']:
        rid = cli['runtime_id']
        if rid in result:
            raise ValueError('duplicate runtime')
        semver(cli['min_version'])
        seen = set()
        for version in cli['versions']:
            semver(version['version'])
            if version['admission'] != 'signed':
                raise ValueError('invalid admission')
            for platform in version['platforms']:
                # A version and platform may carry two rows only as a
                # replaces chain: the new row names the old hash beside it,
                # and history is never rewritten.
                replaces = platform.get('replaces')
                if replaces is not None:
                    if not any(other is not platform
                               and other.get('os') == platform.get('os')
                               and other.get('arch') == platform.get('arch')
                               and (other.get('executable') or {}).get('sha256') == replaces
                               for other in version['platforms']):
                        raise ValueError('replaces row names no signed row')
                key = (version['version'], platform['os'], platform['arch'],
                       (platform.get('executable') or {}).get('sha256'))
                if key in seen:
                    raise ValueError('duplicate row')
                seen.add(key)
        result[rid] = cli
    return result


def parse_deny(value):
    match = re.fullmatch(r'([^@#]+)(?:@([^@#]+))?(?:#([0-9a-f]{64}))?', value)
    if not match or not (match.group(2) or match.group(3)):
        raise ValueError('deny requires runtime and version or lowercase sha256')
    entry = {'runtime_id': match.group(1)}
    if match.group(2):
        semver(match.group(2))
        entry['version'] = match.group(2)
    if match.group(3):
        entry['executable_sha256'] = match.group(3)
    return entry


def deny_blocks(entries, runtime_id, version, sha):
    """True when the final deny policy refuses this exact candidate."""
    for entry in entries:
        if entry.get('runtime_id') != runtime_id:
            continue
        if 'version' in entry and entry['version'] != version:
            continue
        if 'executable_sha256' in entry and entry['executable_sha256'] != sha:
            continue
        return True
    return False


def validate_deny(entries, floor):
    if not isinstance(entries, list):
        raise ValueError('invalid deny list')
    for entry in entries:
        if not isinstance(entry, dict) or set(entry) - {'runtime_id', 'version', 'executable_sha256'}:
            raise ValueError('invalid deny entry')
        rid = entry.get('runtime_id')
        if not isinstance(rid, str) or not rid or not ({'version', 'executable_sha256'} & entry.keys()):
            raise ValueError('invalid deny entry')
        if 'version' in entry:
            semver(entry['version'])
        if 'executable_sha256' in entry and (not isinstance(entry['executable_sha256'], str) or not re.fullmatch(r'[0-9a-f]{64}', entry['executable_sha256'])):
            raise ValueError('invalid deny hash')


def sequence(doc):
    value = doc.get('sequence', 0)
    if type(value) is not int or not 0 <= value < 2**64:
        raise ValueError('invalid sequence')
    return value


def canonical_egress_host(host):
    label = r'[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?'
    if (not isinstance(host, str) or len(host) > 253
            or not re.fullmatch(rf'{label}(?:\.{label})+', host)
            or host.endswith(('.local', '.localhost', '.internal', '.invalid', '.example', '.test', '.onion'))):
        return False
    try:
        ipaddress.ip_address(host)
    except ValueError:
        return True
    return False


def validate_egress_hosts(platform):
    if 'egress_hosts' not in platform:
        return
    hosts = platform['egress_hosts']
    if (platform.get('os') != 'windows' or not isinstance(hosts, list)
            or not 1 <= len(hosts) <= 32 or not all(map(canonical_egress_host, hosts))
            or hosts != sorted(set(hosts))):
        raise ValueError('invalid configured egress host set')


def validate_fallback_models(platform):
    if 'fallback_models' not in platform:
        return
    models = platform['fallback_models']
    valid_id = lambda value: (isinstance(value, str) and 1 <= len(value) <= 200
                              and re.fullmatch(r'[A-Za-z0-9._:/-]+', value) is not None)
    if (not isinstance(models, dict) or set(models) != {'default', 'ids'}
            or not isinstance(models['ids'], list) or not 1 <= len(models['ids']) <= 256
            or not all(map(valid_id, models['ids']))
            or len(set(models['ids'])) != len(models['ids'])
            or models['default'] not in models['ids']):
        raise ValueError('invalid configured fallback model list')


def guard(previous, floor, config):
    old, base = blocks(previous), blocks(floor)
    sequence(previous)
    validate_deny(previous.get('deny', []), floor)
    for rid, cli in base.items():
        if rid not in old or semver(old[rid]['min_version']) < semver(cli['min_version']):
            raise ValueError('floor missing or minimum lowered')
        rows = {(v['version'], p['os'], p['arch']) for v in old[rid]['versions'] for p in v['platforms']}
        required = {(v['version'], p['os'], p['arch']) for v in cli['versions'] for p in v['platforms']}
        if not required <= rows:
            raise ValueError('floor rows missing')
    for cfg in config['clis']:
        if cfg['runtime_id'] in old and semver(cfg['min_version']) < semver(old[cfg['runtime_id']]['min_version']):
            raise ValueError('configured minimum lowered')


def npm_verify(dist, package, version, key, tmp):
    integrity = dist['integrity']
    der = b64(key)
    pem = '-----BEGIN PUBLIC KEY-----\n' + '\n'.join(base64.b64encode(der).decode()[i:i+64] for i in range(0, len(base64.b64encode(der)), 64)) + '\n-----END PUBLIC KEY-----\n'
    (tmp / 'npm.pem').write_text(pem)
    message = (package + '@' + version + ':' + integrity).encode()
    for signature in dist.get('signatures', []):
        if signature.get('keyid') != NPM_KEY_ID:
            continue
        try:
            (tmp / 'npm.sig').write_bytes(b64(signature['sig']))
            result = run(['openssl', 'dgst', '-sha256', '-verify', str(tmp / 'npm.pem'), '-signature', str(tmp / 'npm.sig')], input=message)
            if result.returncode == 0:
                return True
        except (ValueError, KeyError):
            pass
    return False


def extract(archive, destination):
    with tarfile.open(fileobj=io.BytesIO(archive), mode='r:gz') as tar:
        members = []
        names = set()
        total = 0
        for member in tar:
            if len(members) >= 100000:
                raise ValueError('too many archive members')
            path = Path(member.name)
            if path.is_absolute() or '..' in path.parts or not (member.isfile() or member.isdir()) or path.parts in names:
                raise ValueError('unsafe archive member')
            names.add(path.parts)
            total += member.size
            if total > FETCH_LIMIT:
                raise ValueError('expanded archive too large')
            members.append(member)
        tar.extractall(destination, members=members)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def result_for(obj, runtime):
    if isinstance(obj, dict):
        if (obj.get('runtime_id', obj.get('runtimeId', obj.get('runtime'))) == runtime
                and ('admission' in obj or 'reason' in obj or 'candidate' in obj)):
            return obj
        for value in obj.values():
            result = result_for(value, runtime)
            if result:
                return result
    if isinstance(obj, list):
        for value in obj:
            result = result_for(value, runtime)
            if result:
                return result
    return None


def manifest_artifact(manifest, selector):
    if not isinstance(manifest, dict) or not selector:
        return None
    artifacts = manifest.get('artifacts') or manifest.get('channels') or {}
    if isinstance(artifacts, dict):
        artifact = artifacts.get(selector)
        if isinstance(artifact, dict):
            return artifact
    return None


def manifest_version(manifest, selector):
    artifact = manifest_artifact(manifest, selector)
    raw = (artifact.get('version') if artifact else None) or (
        manifest.get('version') if isinstance(manifest, dict) else None)
    return str(raw) if raw else None


def stage_vendor_evidence(tmp, name, files):
    """Write one publisher-staged evidence directory: the manifest plus the
    vendor bytes the Rust candidate probe verifies itself."""
    staged = tmp / name
    staged.mkdir()
    for leaf, data in files.items():
        (staged / leaf).write_bytes(data)
    return staged


def unchanged(checks):
    """Every measured file still carries its measured digest."""
    try:
        return all(digest(path) == sha for path, sha in checks)
    except OSError:
        return False


def candidate_meta(cfg, platform, version, args, tmp, manifest=None, previous=None, snapshot=None, probe=True):
    if cfg.get('vendor_evidence_kind') != 'meta-manifest-sha256':
        return 'no_evidence', None
    manifest_url = cfg.get('manifest_url')
    if not manifest_url:
        return 'no_evidence', None
    if manifest is None:
        try:
            manifest = json.loads(fetch(manifest_url))
        except (OSError, ValueError):
            return 'metadata_failed', None
    selector = platform.get('manifest_artifact')
    artifact = manifest_artifact(manifest, selector)
    if artifact is None:
        return 'metadata_failed', None
    url = artifact.get('url') or artifact.get('download_url') or artifact.get('tarball')
    expected_sha = artifact.get('sha256') or artifact.get('sha_256') or artifact.get('checksum')
    found_version = manifest_version(manifest, selector)
    if not found_version:
        return 'evidence_failed', None
    if found_version != version:
        return 'evidence_failed', None
    if not url or not expected_sha or not isinstance(expected_sha, str):
        return 'metadata_failed', None
    if not isinstance(url, str) or not url.startswith('https://'):
        return 'evidence_failed', None
    observed = cfg.get('runtime_id') == 'meta.muse' and cfg.get('latest_url') == MUSE_STABLE_POINTER
    expected_sha = expected_sha.lower().removeprefix('sha256:')
    if not re.fullmatch(r'[0-9a-f]{64}', expected_sha):
        return 'evidence_failed', None
    if observed:
        import observation_clock
        names = {'x86_linux': 'muse-x86-linux', 'x86_windows': 'muse-x86-windows.exe'}
        filename = names.get(selector)
        expected_url = f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file={filename}'
        size = artifact.get('size')
        if filename is None or url != expected_url or type(size) is not int or not 0 < size <= FETCH_LIMIT:
            return 'evidence_failed', None
        key = f"meta.muse/{platform['os']}/{platform['arch']}"
        state = observation_clock.load_state(getattr(args, 'observations', '')).get(key)
        if (not getattr(args, 'workflow_rows', False)
                and not observation_clock.qualified(state, (version, url, size, expected_sha), args.now)):
            return 'no_evidence', None
    try:
        data = fetch_observed_bytes('meta.muse', url) if observed else fetch(url)
    except (OSError, ValueError):
        return 'download_failed', None
    if observed and len(data) != size:
        return 'evidence_failed', None
    if hashlib.sha256(data).hexdigest() != expected_sha:
        return 'evidence_failed', None
    if previous is not None:
        # The reviewed identity comes from the verified previous list, not
        # from the manifest alone: when that list already pins this exact
        # row, the download must match both of its hashes.
        prior = next((p for c in previous.get('clis', []) if c.get('runtime_id') == cfg.get('runtime_id')
                      for v in c.get('versions', []) if v.get('version') == version
                      for p in v.get('platforms', [])
                      if p.get('os') == platform.get('os') and p.get('arch') == platform.get('arch')), None)
        if prior is not None and (prior.get('executable', {}).get('sha256') != expected_sha
                                  or prior.get('manifest_sha256') != expected_sha):
            return 'evidence_failed', None
    exe_rel = platform['executable']['relpath']
    if not exe_rel or '..' in exe_rel.split('/') or exe_rel.startswith('/'):
        return 'evidence_failed', None
    helpers = []
    for helper in platform.get('helpers', []):
        helper_sha = helper.get('sha256')
        helper_rel = helper.get('relpath')
        if (not helper.get('name') or not helper_rel or not isinstance(helper_rel, str)
                or helper_rel.startswith('/') or '..' in helper_rel.split('/')
                or not isinstance(helper_sha, str)
                or not re.fullmatch(r'[0-9a-f]{64}', helper_sha)):
            return 'evidence_failed', None
        helpers.append({
            'name': helper['name'],
            'relpath': helper_rel,
            'sha256': helper_sha,
            'gates_nested_sandbox_off': bool(helper.get('gates_nested_sandbox_off', False)),
        })
    row = {
        'os': platform['os'],
        'arch': platform['arch'],
        'executable': {'relpath': exe_rel, 'sha256': expected_sha},
        'helpers': helpers,
    }
    row['manifest_sha256'] = expected_sha
    if cfg.get('manifest_url'):
        row['manifest_url'] = (f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file=manifest.json' if observed else cfg['manifest_url'])
    # The row carries its own download location, size and archive digest,
    # measured here, so a first install fetches exactly these bytes.
    row['download'] = {'url': url, 'size': len(data)}
    row['archive_sri'] = 'sha512-' + base64.b64encode(hashlib.sha512(data).digest()).decode()
    if platform.get('os') == 'linux':
        # Linux Meta rows run the same candidate admission probe as npm rows:
        # the downloaded bytes are the executable (their hash is the row's),
        # so they are materialized and probed before the row can sign.
        exe = tmp / 'meta-executable'
        exe.write_bytes(data)
        exe.chmod(0o755)
        staged = stage_vendor_evidence(tmp, 'staged', {
            'vendor.json': json.dumps({'kind': 'meta-manifest-sha256',
                                       'executable_sha256': expected_sha,
                                       'runtime': cfg['runtime_id']}).encode(),
            'artifact': data,
        })
        if probe:
            failure = linux_probe_and_smoke(cfg, version, exe, expected_sha, [], args, tmp, staged, snapshot)
            if failure is not None:
                return failure, None
            if not unchanged([(exe, expected_sha)]):
                return 'evidence_failed', None
    return 'signed', row


def registry_package(cfg, platform):
    """Registry package holding this platform's tarball: the platform's own
    `npm_package` when the block names one per platform (for example
    `@github/copilot-linux-x64`), else the block's `npm_package`."""
    package = platform.get('npm_package')
    if package is None:
        package = cfg.get('npm_package')
    return package


def parse_verdict(raw):
    """One bounded JSON document with no duplicate keys: a second document,
    trailing bytes or a repeated key is a malformed verdict."""
    if len(raw) > VERDICT_MAX_BYTES:
        raise ValueError('verdict over the size limit')

    def hook(pairs):
        obj = {}
        for key, value in pairs:
            if key in obj:
                raise ValueError('duplicate key')
            obj[key] = value
        return obj

    return json.loads(raw.decode('utf-8'), object_pairs_hook=hook)


def sanitize_json(value):
    """Sanitized copy of untrusted JSON: every string one line, capped."""
    if isinstance(value, dict):
        return {key: sanitize_json(item) for key, item in value.items()}
    if isinstance(value, list):
        return [sanitize_json(item) for item in value]
    if isinstance(value, str):
        return sanitize_refusal(value)
    return value


_OUTCOMES = frozenset({
    'signed', 'already_current', 'row_changed', 'replaces_added', 'revoked',
    'setup_failed',
    'smoke_failed', 'evidence_failed', 'metadata_failed', 'download_failed',
    'yanked', 'no_evidence', 'platform_failed', 'pin_required',
    'schema_unreviewed',
})


def _valid_id(value, pattern, limit):
    return (
        isinstance(value, str)
        and 1 <= len(value) <= limit
        and re.fullmatch(pattern, value) is not None
    )


def _valid_version(value):
    # A logged version parses as semver with our own parser: registry and
    # pin input that is merely printable never reaches the run log.
    if not isinstance(value, str) or not 1 <= len(value) <= 64:
        return False
    try:
        semver(value)
    except ValueError:
        return False
    return True


def sanitized_outcome(outcome):
    """Allowlisted diagnostic copy of one publisher outcome: fixed identity
    fields plus a reason code, with unvalidated input dropped. Only validated
    identifiers reach the log: lowercase runtime ids and package names in
    their canonical shapes, semver versions, and known outcomes. Keys absent
    from the input stay absent so the diagnostic shape is stable."""
    clean = {}
    rid = outcome.get('runtime_id')
    clean['runtime_id'] = rid if _valid_id(rid, r'[a-z0-9._-]+', 128) else 'invalid_runtime'
    if 'version' in outcome:
        version = outcome['version']
        if version is None:
            clean['version'] = None
        elif _valid_version(version):
            clean['version'] = version
        else:
            clean['version'] = 'unreadable'
    for key in ('os', 'arch'):
        if key in outcome:
            value = outcome[key]
            clean[key] = value if _valid_id(value, r'[a-z0-9_-]+', 32) else 'invalid'
    status = outcome.get('outcome')
    clean['outcome'] = status if status in _OUTCOMES else 'platform_failed'
    package = outcome.get('package')
    if package is not None:
        clean['package'] = (
            package
            if _valid_id(package, r'[a-z0-9._@/-]+', 214)
            else 'invalid_package'
        )
    return clean


def write_run_log(out_dir, outcomes):
    """One sanitized run log under the publisher output directory: only
    validated identifiers reach the file. Any failure (an invalid --out-dir
    or an unwritable log) raises for the caller to refuse with a coded
    bilingual error; the supplied path is never echoed."""
    logdir = Path(out_dir) / 'runs'
    logdir.mkdir(parents=True, exist_ok=True)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%S.%fZ')
    (logdir / (stamp + '.json')).write_text(json.dumps({'outcomes': [sanitized_outcome(o) for o in outcomes]}, indent=2) + '\n')


def sanitized_task_row(cfg, version):
    """Fixed dev-task row from trusted config values only: no probe output,
    child text or extra keys ever reach the task file."""
    return {
        'runtime_id': cfg['runtime_id'],
        'version': version,
        'outcome': 'schema_unreviewed',
        'reason': 'runtime_schema_unreviewed',
    }


# Exact per-outcome key allow-lists for the candidate verdict envelope: a
# row carrying any other key (admission-only fields such as `ready` or
# `binaryHash`, or unknown keys) is refused, never signed.
_CANDIDATE_ENVELOPE_KEYS = frozenset({'front', 'outcome', 'exit', 'hostProbe'})
_CANDIDATE_SUCCESS_KEYS = frozenset({
    'runtime', 'status', 'candidate', 'admitted', 'version', 'protocolId',
    'protocolCompatible', 'artifactSha256', 'listSource', 'protocolMismatch',
})
_CANDIDATE_SCHEMA_REFUSAL_KEYS = frozenset({
    'runtime', 'status', 'reason', 'field', 'message', 'messageZh',
    'candidate', 'admitted', 'listSource', 'protocolCompatible',
    'protocolMismatch',
})


def validate_candidate_probe(setup, cfg, version, sha):
    """Strict single-row check of the product candidate probe verdict.

    Returns (item, None) for a passing candidate, (item, 'schema_unreviewed')
    for the schema refusal, else (None, 'setup_failed') for any contradictory
    or malformed probe JSON: a wrong envelope, missing fields, an unknown
    verdict shape, a verdict disagreeing with its reason, admission evidence
    on success, a digest or policy-source mismatch, unknown keys, or extra
    rows.
    """
    if not isinstance(setup, dict):
        return None, 'setup_failed'
    if set(setup) != _CANDIDATE_ENVELOPE_KEYS:
        return None, 'setup_failed'
    if setup.get('front') != 'machine' or setup.get('outcome') != 'candidate':
        return None, 'setup_failed'
    if type(setup.get('exit')) is not int or setup.get('exit') != 0:
        return None, 'setup_failed'
    rows = setup.get('hostProbe')
    if not isinstance(rows, list) or len(rows) != 1:
        return None, 'setup_failed'
    item = rows[0]
    if not isinstance(item, dict):
        return None, 'setup_failed'
    if item.get('reason') == 'runtime_schema_unreviewed':
        if set(item) - _CANDIDATE_SCHEMA_REFUSAL_KEYS:
            return None, 'setup_failed'
        if item.get('runtime') != cfg['runtime_id']:
            return None, 'setup_failed'
        if item.get('candidate') is not True or item.get('admitted') is not False:
            return None, 'setup_failed'
        if item.get('status') != 'refused':
            return None, 'setup_failed'
        return item, 'schema_unreviewed'
    if set(item) - _CANDIDATE_SUCCESS_KEYS:
        return None, 'setup_failed'
    if 'reason' in item or 'admission' in item or 'evidenceRef' in item:
        return None, 'setup_failed'
    if item.get('runtime') != cfg['runtime_id']:
        return None, 'setup_failed'
    if item.get('status') != 'candidate':
        return None, 'setup_failed'
    if item.get('candidate') is not True:
        return None, 'setup_failed'
    if item.get('admitted') is not False:
        return None, 'setup_failed'
    if item.get('protocolCompatible') is not True:
        return None, 'setup_failed'
    if item.get('protocolMismatch') not in (None, []):
        return None, 'setup_failed'
    if item.get('version') != version:
        return None, 'setup_failed'
    if item.get('protocolId') != cfg['protocol_id']:
        return None, 'setup_failed'
    if not isinstance(item.get('artifactSha256'), str) or not re.fullmatch(r'[0-9a-f]{64}', item['artifactSha256']):
        return None, 'setup_failed'
    if item['artifactSha256'] != sha:
        return None, 'setup_failed'
    if item.get('listSource') not in ('fetched', 'cached'):
        return None, 'setup_failed'
    return item, None


def run_capped(cmd, env, timeout, path, cap):
    """Run with bounded stdout capture: (returncode, bytes), (None, b'')
    on timeout, ('over', b'') when the output exceeds the cap. Diagnostics
    stay out of the publisher: stderr is discarded, and a failure names only
    its outcome. Output streams through a pipe with a live cap: the tree is
    killed as soon as the bound is crossed, so an overproducing child can
    never fill the scratch disk, and only capped bytes ever reach the file.
    The child runs in its own process group, which is killed and verified
    quiet on EVERY return path (success, error, timeout): a descendant that
    outlives its parent never survives the call. Every wait spends from the
    caller's single deadline; nothing waits past it."""
    if timeout <= 0:
        return None, b''
    deadline = time.monotonic() + timeout
    try:
        proc = subprocess.Popen(
            cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env,
            start_new_session=True,
        )
    except OSError:
        raise
    if proc.pid <= 1:
        raise ValueError('invalid probe child process id')

    def remaining():
        return max(0.0, deadline - time.monotonic())

    def kill_tree():
        # The whole group (leader and every descendant) goes, then the
        # leader is reaped within the caller's remaining budget only.
        try:
            if hasattr(os, 'killpg'):
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except (ProcessLookupError, PermissionError):
                    pass
                except Exception:
                    try:
                        proc.kill()
                    except Exception:
                        pass
            else:
                proc.kill()
        except Exception:
            pass
        try:
            proc.wait(timeout=remaining())
        except Exception:
            pass

    def group_quiet():
        # Verified quiet: the leader is reaped and no group member answers
        # a null signal, so no descendant survived. Zombies awaiting init's
        # reaping still answer, so this polls briefly -- bounded by the
        # caller's deadline, never past it.
        if proc.poll() is None:
            return False
        if not hasattr(os, 'killpg'):
            return True
        while True:
            try:
                os.killpg(proc.pid, 0)
            except ProcessLookupError:
                return True
            except Exception:
                return False
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.01)

    def finish(code, data):
        # Every return path kills the whole group first. A success whose
        # tree cannot be confirmed quiet is a failure: the caller must not
        # trust a capture with survivors.
        kill_tree()
        if code == 'over':
            return 'over', b''
        if code is None or not group_quiet():
            return None, b''
        path.write_bytes(data)
        return code, data

    chunks = []
    total = 0
    stdout = proc.stdout
    try:
        import select
        use_select = hasattr(select, 'select')
    except Exception:
        use_select = False
    try:
        if not use_select:
            try:
                data, _ = proc.communicate(timeout=timeout)
            except subprocess.TimeoutExpired:
                return finish(None, b'')
            if data is None:
                data = b''
            if len(data) > cap:
                return finish('over', b'')
            return finish(proc.returncode, data)
        os.set_blocking(stdout.fileno(), False)
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                return finish(None, b'')
            ready, _, _ = select.select([stdout], [], [], min(left, 0.1))
            if ready:
                try:
                    data = os.read(stdout.fileno(), 65536)
                except BlockingIOError:
                    data = b''
                except OSError:
                    break
                if not data:
                    break
                total += len(data)
                if total > cap:
                    return finish('over', b'')
                chunks.append(data)
            if proc.poll() is not None:
                while True:
                    try:
                        data = os.read(stdout.fileno(), 65536)
                    except BlockingIOError:
                        break
                    except OSError:
                        break
                    if not data:
                        break
                    total += len(data)
                    if total > cap:
                        return finish('over', b'')
                    chunks.append(data)
                break
        code = proc.poll()
        if code is None:
            try:
                code = proc.wait(timeout=remaining())
            except subprocess.TimeoutExpired:
                return finish(None, b'')
    finally:
        try:
            stdout.close()
        except Exception:
            pass
    data = b''.join(chunks)
    return finish(code, data)


def linux_probe_and_smoke(cfg, version, exe, sha, helpers, args, tmp, staged, snapshot):
    """Run the product candidate probe and the smoke command for one Linux
    binary. Returns None when both pass, else the failure outcome. One
    monotonic budget covers the probe, both smoke retries and the hash
    rechecks; the measured files are rechecked before probing, after
    probing and around smoke, and the child sees only an allowlisted
    environment plus the row's evidence."""
    deadline = time.monotonic() + args.timeout

    def remaining():
        return max(0.0, deadline - time.monotonic())

    env = {'PATH': os.environ.get('PATH', os.defpath), 'TMPDIR': str(tmp.resolve())}
    env.update(RUNTIME_ID=cfg['runtime_id'], RUNTIME_VERSION=version,
               RUNTIME_BINARY=str(exe), CANDIDATE_PROBE='1',
               RUNTIME_LIST_FILE=str(snapshot), VENDOR_EVIDENCE_DIR=str(staged))
    setup_cmd = shlex.split(args.setup_cmd) if args.setup_cmd else cfg['setup_cmd']
    checks = [(exe, sha)] + list(helpers)
    if not unchanged(checks):
        return 'evidence_failed'
    budget = remaining()
    if budget <= 0:
        return 'setup_failed'
    try:
        # Linux rows probe through the product's candidate probe, which admits
        # nothing: a new CLI with no signed entry yet can pass it. The adapter
        # appends the candidate-probe selection to the configured setup
        # command, so the product flag runs without a coordinator update. The
        # CI wrapper makes a private probe data directory under this
        # attempt. Cleanup also covers a timeout in the wrapper.
        code, raw = run_capped([sys.executable, str(ADAPTER)] + setup_cmd,
                               env, budget, tmp / 'probe.out', VERDICT_MAX_BYTES)
    except OSError:
        return 'setup_failed'
    if code != 0:
        return 'setup_failed'
    if not unchanged(checks):
        return 'evidence_failed'
    try:
        setup = parse_verdict(raw)
    except ValueError:
        return 'setup_failed'
    item, failure = validate_candidate_probe(setup, cfg, version, sha)
    if failure == 'schema_unreviewed':
        task = Path(args.out_dir) / 'dev-tasks' / (cfg['runtime_id'] + '-' + version + '.json')
        task.parent.mkdir(parents=True, exist_ok=True)
        task.write_text(json.dumps(sanitized_task_row(cfg, version), indent=2) + '\n')
        return 'schema_unreviewed'
    if failure is not None or item is None:
        return 'setup_failed'
    smoke = shlex.split(args.smoke_cmd) if args.smoke_cmd else cfg.get('smoke_cmd', [])
    if not smoke:
        return 'smoke_failed'
    for _ in range(2):
        if not unchanged(checks):
            return 'evidence_failed'
        budget = remaining()
        if budget <= 0:
            return 'smoke_failed'
        try:
            code, _ = run_capped(smoke, env, budget, tmp / 'smoke.out', VERDICT_MAX_BYTES)
        except OSError:
            continue
        if code == 0 and unchanged(checks):
            return None
    return 'smoke_failed'



def validate_observed_artifact(runtime, version, url, data, state, now, observing=False):
    """Fail closed unless the exact allowed artifact has two observations.

    This check does not authorize a row; candidate probe and recheck still
    have to independently derive the row and enforce the signed deny list.
    """
    import observation_clock
    if runtime == 'xai.grok':
        import grok_discovery
        expected = grok_discovery.artifact_url(version)
    elif runtime == 'pi.pi':
        import pi_discovery
        if not isinstance(version, str) or len(version) > 40 or not pi_discovery.VERSION.fullmatch(version):
            raise ValueError('invalid pi version')
        expected = f'https://github.com/earendil-works/pi/releases/download/v{version}/pi-linux-x64.tar.gz'
    else:
        raise ValueError('unapproved observed runtime')
    if url != expected or not isinstance(data, bytes) or not data or len(data) > FETCH_LIMIT:
        raise ValueError('invalid observed artifact')
    artifact = (version, url, len(data), hashlib.sha512(data).hexdigest())
    if (observing and tuple(state['artifact']) != artifact
            or not observing and not observation_clock.qualified(state, artifact, now)):
        raise ValueError('artifact has not been confirmed by two looks')


def fetch_observed_bytes(runtime, url):
    from urllib.parse import urlsplit
    class PinnedRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, req, fp, code, msg, headers, newurl):
            parsed = urlsplit(newurl)
            if (runtime != 'pi.pi' or parsed.scheme != 'https'
                    or parsed.hostname != 'release-assets.githubusercontent.com'
                    or parsed.username or parsed.password or parsed.port not in (None, 443)):
                raise ValueError('observed artifact redirect refused')
            return super().redirect_request(req, fp, code, msg, headers, newurl)
    opener = urllib.request.build_opener(PinnedRedirect())
    with opener.open(urllib.request.Request(url, headers={'User-Agent': 'wefton-runtime-list'}), timeout=120) as response:
        data = response.read(FETCH_LIMIT + 1)
    if len(data) > FETCH_LIMIT:
        raise ValueError('artifact too large')
    return data


def candidate_observed(cfg, platform, version, args, tmp, snapshot=None, probe=True):
    """Re-derive one observed artifact; probe is required before proposal."""
    import observation_clock
    rid = cfg['runtime_id']
    state = observation_clock.load_state(getattr(args, 'observations', '')).get(rid)
    if not isinstance(state, dict) or not isinstance(state.get('artifact'), list) or len(state['artifact']) != 4:
        return 'no_evidence', None
    url = state['artifact'][1]
    try:
        # Validate the fixed URL before issuing any request.
        if rid == 'xai.grok':
            import grok_discovery
            if url != grok_discovery.artifact_url(version):
                raise ValueError('unapproved URL')
        elif rid == 'pi.pi':
            import pi_discovery
            if not isinstance(version, str) or not pi_discovery.VERSION.fullmatch(version):
                raise ValueError('invalid version')
            if url != f'https://github.com/earendil-works/pi/releases/download/v{version}/pi-linux-x64.tar.gz':
                raise ValueError('unapproved URL')
        else:
            raise ValueError('unapproved runtime')
        data = fetch_observed_bytes(rid, url)
        validate_observed_artifact(rid, version, url, data, state, args.now,
                                   observing=getattr(args, 'observing', False))
        member = platform['executable']['relpath']
        if rid == 'xai.grok':
            if member != 'grok':
                raise ValueError('unapproved executable')
            target = tmp / 'grok'
            target.write_bytes(data)
            target.chmod(0o700)
            evidence_kind = 'https-binary-sha512'
            evidence_file = 'artifact'
            helpers = []
            helper_checks = []
        else:
            if member != 'pi/pi':
                raise ValueError('unapproved archive member')
            extracted = tmp / 'extract'
            extracted.mkdir()
            extract(data, extracted)
            target = extracted / member
            if target.is_symlink() or not target.is_file() or not target.resolve().is_relative_to(extracted.resolve()):
                raise ValueError('invalid archive member')
            if not target.stat().st_size:
                raise ValueError('empty executable')
            target.chmod(0o700)
            # Helpers from the observed archive exactly as in reviewed
            # archive rows: each declared relpath is contained, measured,
            # and rechecked around the probe; a missing helper fails the
            # row, never signs without it.
            root = extracted.resolve()
            def safe(rel):
                if not isinstance(rel, str) or not rel or rel.startswith('/') or '..' in rel.split('/'):
                    raise ValueError('unsafe helper path')
                found = (extracted / rel).resolve()
                if not found.is_relative_to(root) or not found.is_file() or found.is_symlink():
                    raise ValueError('unsafe helper path')
                return found
            helpers = [dict(h, sha256=digest(safe(h['relpath']))) for h in platform['helpers']]
            helper_checks = [(safe(h['relpath']), digest(safe(h['relpath']))) for h in platform['helpers']]
            evidence_kind = 'https-archive-sha512'
            evidence_file = 'tarball'
        sri = 'sha512-' + base64.b64encode(hashlib.sha512(data).digest()).decode()
        sha = digest(target)
        if probe:
            staged = stage_vendor_evidence(tmp, 'staged', {
                'vendor.json': json.dumps({'kind': evidence_kind, 'sri': sri, 'member': member, 'runtime': rid}).encode(),
                evidence_file: data,
            })
            failure = linux_probe_and_smoke(cfg, version, target, sha, helper_checks, args, tmp, staged, snapshot)
            if failure is not None:
                return failure, None
        row = {'os': platform['os'], 'arch': platform['arch'], 'archive_sri': sri,
               'download': {'url': url, 'size': len(data)},
               'executable': {'relpath': member, 'sha256': sha}, 'helpers': helpers}
        return 'signed', row
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError):
        return 'evidence_failed', None

def candidate_archive(cfg, platform, version, args, tmp, snapshot=None, probe=True):
    """One reviewed https-archive row (google.agy): the config carries the
    reviewed archive location, integrity, member and size bound, and the
    extracted member is measured and probed through the common Linux gate."""
    if cfg.get('vendor_evidence_kind') != 'https-archive-sha512':
        return 'no_evidence', None
    if platform.get('os') != 'linux':
        return 'no_evidence', None
    observed = cfg.get('runtime_id') == 'google.agy' and cfg.get('latest_url') == 'https://storage.googleapis.com/antigravity-public/antigravity-cli/latest'
    if observed:
        import observation_clock
        state = observation_clock.load_state(getattr(args, 'observations', '')).get('google.agy')
        artifact = state.get('artifact') if isinstance(state, dict) else None
        if not isinstance(artifact, list) or len(artifact) != 4:
            return 'no_evidence', None
        seen_version, url, size, hash_hex = artifact
        if (seen_version != version or not isinstance(url, str) or not isinstance(version, str)
                or re.fullmatch(r'(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', version) is None
                or re.fullmatch(r'https://storage\.googleapis\.com/antigravity-public/antigravity-cli/' + re.escape(version) + r'-[0-9]+/linux-x64/cli_linux_x64\.tar\.gz', url) is None
                or not isinstance(hash_hex, str) or re.fullmatch(r'[0-9a-f]{128}', hash_hex) is None
                or type(size) is not int or not 0 < size <= FETCH_LIMIT
                or (not getattr(args, 'observing', False)
                    and not observation_clock.qualified(state, tuple(artifact), args.now))):
            return 'no_evidence', None
        sri = 'sha512-' + base64.b64encode(bytes.fromhex(hash_hex)).decode()
        max_bytes = size
    else:
        url = cfg.get('archive_url')
        sri = cfg.get('archive_sri')
        max_bytes = cfg.get('archive_max_bytes')
    member = cfg.get('archive_member')
    if not url or not sri or not member or type(max_bytes) is not int or max_bytes <= 0:
        return 'no_evidence', None
    if not observed and version != cfg.get('archive_version'):
        return 'no_evidence', None
    if not isinstance(url, str) or not isinstance(sri, str) or not isinstance(member, str):
        return 'no_evidence', None
    if not url.startswith('https://'):
        return 'evidence_failed', None
    if not member or member.startswith('/') or '..' in member.split('/'):
        return 'evidence_failed', None
    if not sri.startswith('sha512-'):
        return 'evidence_failed', None
    try:
        archive = fetch_observed_bytes('google.agy', url) if observed else fetch(url, limit=max_bytes)
        if observed and len(archive) != max_bytes:
            return 'evidence_failed', None
    except urllib.error.HTTPError as error:
        return ('yanked' if error.code == 404 else 'download_failed'), None
    except ValueError:
        return 'evidence_failed', None
    except OSError:
        return 'download_failed', None
    try:
        if hashlib.sha512(archive).digest() != b64(sri[7:]):
            return 'evidence_failed', None
    except (ValueError, IndexError):
        return 'evidence_failed', None
    try:
        extracted = tmp / 'extract'
        extracted.mkdir()
        extract(archive, extracted)
        root = extracted.resolve()
        target = (extracted / member).resolve()
        if not target.is_relative_to(root) or not target.is_file() or target.is_symlink():
            raise ValueError('unsafe member')
        sha = digest(target)
        # Helpers come from the reviewed archive exactly as in npm rows:
        # each declared relpath is contained, measured, and rechecked
        # around the probe; a missing helper fails the row, never signs
        # without it.
        def safe(rel):
            if not isinstance(rel, str) or not rel or rel.startswith('/') or '..' in rel.split('/'):
                raise ValueError('unsafe helper path')
            found = (extracted / rel).resolve()
            if not found.is_relative_to(root) or not found.is_file() or found.is_symlink():
                raise ValueError('unsafe helper path')
            return found
        helpers = [dict(h, sha256=digest(safe(h['relpath']))) for h in platform['helpers']]
        helper_checks = [(safe(h['relpath']), digest(safe(h['relpath']))) for h in platform['helpers']]
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError):
        return 'evidence_failed', None
    exe_rel = platform.get('executable', {}).get('relpath')
    if exe_rel != member:
        # The row describes the measured member; anything else mislabels
        # the bytes the probe just verified.
        return 'evidence_failed', None
    staged = stage_vendor_evidence(tmp, 'staged', {
        'vendor.json': json.dumps({'kind': 'https-archive-sha512', 'sri': sri,
                                   'member': member,
                                   'runtime': cfg['runtime_id']}).encode(),
        'tarball': archive,
    })
    if probe:
        failure = linux_probe_and_smoke(cfg, version, target, sha, helper_checks, args, tmp, staged, snapshot)
        if failure is not None:
            return failure, None
        if not unchanged([(target, sha)] + helper_checks):
            return 'evidence_failed', None
    row = {'os': platform['os'], 'arch': platform['arch'], 'archive_sri': sri,
           'executable': {'relpath': exe_rel, 'sha256': sha}, 'helpers': helpers}
    # The row carries its own download location and measured size, so a
    # first install fetches exactly these bytes.
    row['download'] = {'url': url, 'size': len(archive)}
    return 'signed', row


def candidate_binary(cfg, platform, version, args, tmp, snapshot=None, probe=True):
    """One reviewed https-binary row (xai.grok): the config carries the
    reviewed binary location, integrity and size bound, and the downloaded
    bytes are the executable, measured and probed through the common Linux
    gate. Checked as strictly as an archive row: the download is bounded,
    the SHA-512 must match, and the measured bytes pass the candidate
    probe plus the `--version` smoke before the row can sign."""
    if cfg.get('vendor_evidence_kind') != 'https-binary-sha512':
        return 'no_evidence', None
    if platform.get('os') != 'linux':
        return 'no_evidence', None
    url = cfg.get('binary_url')
    sri = cfg.get('binary_sri')
    max_bytes = cfg.get('binary_max_bytes')
    if not url or not sri or type(max_bytes) is not int or max_bytes <= 0:
        return 'no_evidence', None
    if version != cfg.get('binary_version'):
        return 'no_evidence', None
    if not isinstance(url, str) or not isinstance(sri, str):
        return 'no_evidence', None
    if not url.startswith('https://'):
        return 'evidence_failed', None
    if not sri.startswith('sha512-'):
        return 'evidence_failed', None
    try:
        data = fetch(url, limit=max_bytes)
    except urllib.error.HTTPError as error:
        return ('yanked' if error.code == 404 else 'download_failed'), None
    except ValueError:
        return 'evidence_failed', None
    except OSError:
        return 'download_failed', None
    if not data:
        return 'evidence_failed', None
    try:
        if hashlib.sha512(data).digest() != b64(sri[7:]):
            return 'evidence_failed', None
    except (ValueError, IndexError):
        return 'evidence_failed', None
    sha = hashlib.sha256(data).hexdigest()
    exe_rel = platform.get('executable', {}).get('relpath')
    if not exe_rel or not isinstance(exe_rel, str) or exe_rel.startswith('/') or '..' in exe_rel.split('/'):
        return 'evidence_failed', None
    exe = tmp / 'binary-executable'
    exe.write_bytes(data)
    exe.chmod(0o755)
    staged = stage_vendor_evidence(tmp, 'staged', {
        'vendor.json': json.dumps({'kind': 'https-binary-sha512', 'sri': sri,
                                   'runtime': cfg['runtime_id']}).encode(),
        'artifact': data,
    })
    if probe:
        failure = linux_probe_and_smoke(cfg, version, exe, sha, [], args, tmp, staged, snapshot)
        if failure is not None:
            return failure, None
        if not unchanged([(exe, sha)]):
            return 'evidence_failed', None
    row = {'os': platform['os'], 'arch': platform['arch'], 'archive_sri': sri,
           'executable': {'relpath': exe_rel, 'sha256': sha}, 'helpers': []}
    # The row carries its own download location and measured size, like
    # every other signed row, so a first install fetches these bytes.
    row['download'] = {'url': url, 'size': len(data)}
    return 'signed', row


def candidate(cfg, platform, version, args, tmp, manifest=None, previous=None, snapshot=None, probe=True):
    kind = cfg.get('vendor_evidence_kind')
    # The pi npm entry is JavaScript with a dependency closure. A signature
    # on that package cannot authorize the separate native release binary.
    if cfg.get('runtime_id') == 'pi.pi' and kind == 'npm-registry-signature':
        return 'no_evidence', None
    if kind == 'none':
        return 'no_evidence', None
    if kind == 'meta-manifest-sha256':
        return candidate_meta(cfg, platform, version, args, tmp, manifest=manifest, previous=previous, snapshot=snapshot, probe=probe)
    if kind == 'https-archive-sha512':
        if cfg.get('runtime_id') in ('xai.grok', 'pi.pi'):
            # An observed row goes through the observation gate; without
            # observation state the pinned archive path still applies.
            outcome, row = candidate_observed(cfg, platform, version, args, tmp, snapshot=snapshot, probe=probe)
            if outcome != 'no_evidence':
                return outcome, row
        return candidate_archive(cfg, platform, version, args, tmp, snapshot=snapshot, probe=probe)
    if kind == 'https-binary-sha512':
        if cfg.get('runtime_id') == 'xai.grok':
            # The binary grok row is observed the same way: the gate
            # runs first, and the reviewed binary path is the fallback
            # without observation state.
            outcome, row = candidate_observed(cfg, platform, version, args, tmp, snapshot=snapshot, probe=probe)
            if outcome != 'no_evidence':
                return outcome, row
        return candidate_binary(cfg, platform, version, args, tmp, snapshot=snapshot, probe=probe)
    if kind != 'npm-registry-signature':
        return 'no_evidence', None
    pv = version + '-' + platform['npm_platform']
    package = registry_package(cfg, platform)
    if platform.get('npm_package') is not None:
        rv, override = version, True
    else:
        rv, override = pv, False
    try:
        raw = fetch(args.registry.rstrip('/') + '/' + package + '/' + rv, limit=DOC_LIMIT)
        meta = json.loads(raw)
        dist = meta['dist']
        if not isinstance(dist, dict):
            raise ValueError('invalid dist')
    except (OSError, ValueError, KeyError, TypeError):
        return 'metadata_failed', None
    if ('name' in meta and meta['name'] != package) or ('version' in meta and meta['version'] != rv):
        return 'evidence_failed', None
    if not dist.get('signatures'):
        return 'no_evidence', None
    try:
        if not npm_verify(dist, package, rv, args.npm_key or cfg['npm_key'], tmp):
            return 'evidence_failed', None
        url = dist['tarball']
    except (OSError, ValueError, KeyError, TypeError):
        return 'evidence_failed', None
    try:
        archive = fetch(url)
    except urllib.error.HTTPError as error:
        return ('yanked' if error.code == 404 else 'download_failed'), None
    except OSError:
        return 'download_failed', None
    try:
        integrity = dist['integrity']
        if not integrity.startswith('sha512-') or hashlib.sha512(archive).digest() != b64(integrity[7:]):
            return 'evidence_failed', None
        extracted = tmp / 'extract'
        extracted.mkdir()
        extract(archive, extracted)
        root = (extracted / platform['package_root']).resolve()
        if not root.is_relative_to(extracted.resolve()):
            raise ValueError('unsafe root')
        def safe(rel):
            p = (root / rel).resolve()
            if not p.is_relative_to(root):
                raise ValueError('unsafe path')
            return p
        exe = safe(platform['executable']['relpath'])
        sha = digest(exe)
        helpers = [dict(h, sha256=digest(safe(h['relpath']))) for h in platform['helpers']]
        helper_checks = [(safe(h['relpath']), digest(safe(h['relpath']))) for h in platform['helpers']]
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError):
        return 'evidence_failed', None
    if platform.get('os') == 'windows':
        row = {'os': platform['os'], 'arch': platform['arch'], 'npm_platform_version': pv,
               'archive_sri': integrity, 'package_root': platform['package_root'],
               'download': {'url': url, 'size': len(archive)},
               'executable': {'relpath': platform['executable']['relpath'], 'sha256': sha}, 'helpers': helpers}
        if override:
            row['npm_package'] = package
        return 'signed', row
    staged = stage_vendor_evidence(tmp, 'staged', {
        'vendor.json': json.dumps({'kind': 'npm-registry-signature', 'package': package,
                                   'platform_version': pv, 'package_root': platform['package_root'],
                                   'exe_relpath': platform['executable']['relpath'],
                                   'runtime': cfg['runtime_id']}).encode(),
        'registry-document': raw,
        'tarball': archive,
    })
    if probe:
        failure = linux_probe_and_smoke(cfg, version, exe, sha, helper_checks, args, tmp, staged, snapshot)
        if failure is not None:
            return failure, None
        if not unchanged([(exe, sha)] + helper_checks):
            return 'evidence_failed', None
    row = {'os': platform['os'], 'arch': platform['arch'], 'npm_platform_version': pv,
           'archive_sri': integrity, 'package_root': platform['package_root'],
           'download': {'url': url, 'size': len(archive)},
           'executable': {'relpath': platform['executable']['relpath'], 'sha256': sha}, 'helpers': helpers}
    if override:
        row['npm_package'] = package
    return 'signed', row


def payload_bytes(document):
    """The canonical bytes the publisher signs: compact JSON, kept key
    order, unescaped Unicode. The offline signing script must emit these
    same bytes for the same document."""
    return json.dumps(document, separators=(',', ':'), ensure_ascii=False).encode()


def sign_document(previous, document, key, pubkey_file, key_id, expiry_days, out, tmp, dry_run, outcomes=None, floor=None, config=None):
    guard(document, floor, config)
    if dry_run:
        print(json.dumps({'outcomes': [sanitized_outcome(o) for o in (outcomes or [])], 'deny': document['deny']}))
        return False
    now = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)
    document['issued_at'] = now.strftime('%Y-%m-%dT%H:%M:%SZ')
    document['expires_at'] = (now + datetime.timedelta(days=expiry_days)).strftime('%Y-%m-%dT%H:%M:%SZ')
    document['sequence'] = sequence(previous) + 1
    payload = payload_bytes(document)
    (tmp / 'to-sign').write_bytes(payload)
    result = run(['openssl', 'pkeyutl', '-sign', '-rawin', '-inkey', key, '-in', str(tmp / 'to-sign')])
    if result.returncode or not verify_ed(payload, result.stdout, pubkey_file, tmp):
        raise ValueError('signature self-check failed')
    envelope = {'key_id': key_id, 'payload': base64.b64encode(payload).decode(), 'signature': base64.b64encode(result.stdout).decode()}
    target = Path(out)
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as output:
        name = output.name
        try:
            output.write((json.dumps(envelope, separators=(',', ':')) + '\n').encode())
            output.flush()
            os.fsync(output.fileno())
        except BaseException:
            os.unlink(name)
            raise
    os.replace(name, target)
    return True


CI_KEY_ID = 'wefton-list-gha-1'
CI_MODES = ('candidate', 'recheck', 'payload', 'envelope', 'observe')


def ci_refuse(text):
    print('pipeline refused: ' + sanitize_refusal(text) + ' / 已拒絕，請檢查輸入 (pipeline_refused)', file=sys.stderr)
    return 1


def ci_read_json(path, limit=DOC_LIMIT):
    return json.loads(ci_read_bytes(path, limit))


def ci_read_bytes(path, limit=DOC_LIMIT):
    with open(path, 'rb') as handle:
        raw = handle.read(limit + 1)
    if len(raw) > limit:
        raise ValueError('file over the size limit')
    return raw


def ci_read_document(path):
    """The published list in any shape: an Ed25519 envelope, a keyless
    envelope (payload plus bundle), or a plain payload document. Only the
    document is returned; signatures are checked by the product verifier in
    the check job, never here."""
    return ci_decode_document(ci_read_bytes(path))


def ci_decode_document(raw):
    obj = json.loads(raw)
    if not isinstance(obj, dict):
        raise ValueError('invalid list file')
    if 'schema' in obj and 'clis' in obj:
        return obj
    if set(obj) == {'key_id', 'payload', 'signature'}:
        return json.loads(b64(obj['payload']))
    if set(obj) == {'key_id', 'payload', 'bundle'}:
        return json.loads(b64(obj['payload']))
    raise ValueError('unrecognized list file')


def ci_load_pins(path, config):
    """Pinned versions from the committed file: {"pins": {id: version}}."""
    obj = ci_read_json(path)
    if not isinstance(obj, dict):
        raise ValueError('invalid pins file')
    pins = obj.get('pins', {})
    if not isinstance(pins, dict):
        raise ValueError('invalid pins file')
    known = {cfg['runtime_id'] for cfg in config['clis']}
    for rid, version in pins.items():
        if rid not in known:
            raise ValueError('pin for unknown runtime (pin_unknown_runtime) / 未知執行階段的釘選 (pin_unknown_runtime)')
        semver(version)
    return dict(pins)


def ci_load_deny(path, floor):
    """Deny entries from the committed file: {"deny": [entry, ...]}, where
    each entry is either a document deny object or a deny string in the same
    form the publisher accepts on its command line."""
    obj = ci_read_json(path)
    if not isinstance(obj, dict) or not isinstance(obj.get('deny', []), list):
        raise ValueError('invalid deny file')
    entries = []
    for value in obj['deny']:
        if isinstance(value, str):
            entry = parse_deny(value)
        elif isinstance(value, dict):
            entry = value
        else:
            raise ValueError('invalid deny entry')
        if entry not in entries:
            entries.append(entry)
    validate_deny(entries, floor)
    return entries


def ci_merge_deny(previous_deny, filed):
    merged = list(previous_deny)
    for entry in filed:
        if entry not in merged:
            merged.append(entry)
    return merged


def ci_expires_at(doc):
    try:
        moment = datetime.datetime.strptime(doc['expires_at'], '%Y-%m-%dT%H:%M:%SZ')
    except (KeyError, ValueError):
        raise ValueError('invalid expiry')
    return moment.replace(tzinfo=datetime.timezone.utc)


def ci_parse_force(value):
    text = str(value).strip().lower()
    if text in ('true', '1', 'yes'):
        return True
    if text in ('false', '0', 'no', ''):
        return False
    raise ValueError('invalid force-renew value')


def ci_plan(would_sign, **fields):
    plan = {'would_sign': bool(would_sign)}
    plan.update(fields)
    print(json.dumps(plan, sort_keys=True))
    return plan


def ci_write_json(path, obj):
    target = Path(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as output:
        name = output.name
        try:
            output.write((json.dumps(obj, separators=(',', ':'), ensure_ascii=False) + '\n').encode())
            output.flush()
            os.fsync(output.fileno())
        except BaseException:
            os.unlink(name)
            raise
    os.replace(name, target)


def ci_write_payload_bytes(path, raw):
    target = Path(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as output:
        name = output.name
        try:
            output.write(raw)
            output.flush()
            os.fsync(output.fileno())
        except BaseException:
            os.unlink(name)
            raise
    os.replace(name, target)


def ci_probe_args(setup_cmd, smoke_cmd, timeout, out_dir, registry, observations=''):
    return argparse.Namespace(setup_cmd=setup_cmd or '', smoke_cmd=smoke_cmd or '',
                              timeout=timeout, out_dir=out_dir, registry=registry, npm_key=None, observations=observations, now=int(time.time()))



MUSE_STABLE_POINTER = 'https://api.meta.ai/muse-code/channels/muse-stable'


def fetch_vendor_metadata(url, limit=DOC_LIMIT):
    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *args, **kwargs):
            raise ValueError('vendor metadata redirect refused')
    opener = urllib.request.build_opener(NoRedirect())
    with opener.open(urllib.request.Request(url, headers={'User-Agent': 'wefton-runtime-list'}), timeout=30) as response:
        body = response.read(limit + 1)
    if len(body) > limit:
        raise ValueError('vendor metadata too large')
    return body


def muse_stable_manifest(cfg):
    if cfg.get('latest_url') != MUSE_STABLE_POINTER:
        raise ValueError('unapproved Muse pointer')
    pointer = json.loads(fetch_vendor_metadata(MUSE_STABLE_POINTER))
    version = pointer.get('version')
    if (not isinstance(version, str) or not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+-R[0-9]+\.[0-9]+', version)
            or len(version) > 80 or pointer.get('state') != 'public'):
        raise ValueError('invalid Muse channel version')
    expected = f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file=manifest.json'
    if pointer.get('manifest_url') != expected:
        raise ValueError('unapproved Muse manifest')
    manifest = json.loads(fetch_vendor_metadata(expected))
    selector = (cfg.get('platforms') or [{}])[0].get('manifest_artifact')
    if manifest_version(manifest, selector) != version:
        raise ValueError('Muse manifest version mismatch')
    return version, manifest


def npm_latest(registry, package):
    # A packument includes the entire version history. Codex already
    # exceeds DOC_LIMIT. Ask for the single version behind the tag.
    doc = json.loads(fetch(registry.rstrip('/') + '/' + package + '/latest', limit=DOC_LIMIT))
    version = doc['version']
    if doc['name'] != package or not _valid_version(version):
        raise ValueError('invalid npm latest document')
    return version


def ci_latest_for(cfg, pins, args):
    """Newest selectable version without running vendor code: an explicit
    pin wins, else the registry latest (or manifest version for meta rows).
    Archive rows have no latest channel and need a pin."""
    rid = cfg['runtime_id']
    kind = cfg.get('vendor_evidence_kind')
    # An explicit pin cannot turn an evidence-free runtime into a candidate.
    if kind == 'none':
        return None, {'runtime_id': rid, 'version': None, 'outcome': 'no_evidence'}
    if rid in pins:
        if kind == 'meta-manifest-sha256':
            # A pinned meta row re-downloads its manifest, as the legacy
            # publisher did: recheck requires the re-derived row to match
            # the pinned version's manifest bytes, so a pinned meta row
            # passes again instead of always refusing at the manifest
            # check. A fetch failure fails closed for the next run.
            try:
                manifest = json.loads(fetch(cfg['manifest_url'], limit=DOC_LIMIT))
            except Exception:
                return None, {'runtime_id': rid, 'version': None, 'outcome': 'metadata_failed'}
            return pins[rid], manifest
        return pins[rid], None
    if kind in ('https-archive-sha512', 'https-binary-sha512'):
        if rid in ('xai.grok', 'pi.pi') or (rid == 'google.agy' and cfg.get('latest_url')):
            import observation_clock
            state = observation_clock.load_state(getattr(args, 'observations', '')).get(rid)
            artifact = state.get('artifact') if isinstance(state, dict) else None
            now = getattr(args, 'now', int(time.time()))
            if (isinstance(artifact, list) and len(artifact) == 4
                    and (getattr(args, 'observing', False)
                         or observation_clock.qualified(state, tuple(artifact), now))):
                return artifact[0], None
            return None, {'runtime_id': rid, 'version': None, 'outcome': 'not_confirmed'}
    if kind in ('https-archive-sha512', 'https-binary-sha512'):
        return None, {'runtime_id': rid, 'version': None, 'outcome': 'pin_required'}
    try:
        if kind == 'meta-manifest-sha256':
            if rid == 'meta.muse' and cfg.get('latest_url'):
                return muse_stable_manifest(cfg)
            manifest = json.loads(fetch(cfg['manifest_url'], limit=DOC_LIMIT))
            selector = (cfg.get('platforms') or [{}])[0].get('manifest_artifact')
            latest = manifest_version(manifest, selector) or ''
            return latest, manifest
        latest = npm_latest(args.registry, cfg['npm_package'])
        return latest, None
    except Exception:
        return None, {'runtime_id': rid, 'version': None, 'outcome': 'metadata_failed'}



def _approved_download_url(runtime, version, platform, url):
    if not isinstance(url, str) or not isinstance(version, str) or len(version) > 80:
        return False
    if platform.get('arch') != 'x86_64':
        return False
    os_name = platform.get('os')
    if runtime == 'xai.grok' and os_name == 'linux':
        return (re.fullmatch(r'2\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', version) is not None
                and url == f'https://x.ai/cli/unified/agent-host-{version}-linux-x86_64')
    if runtime == 'pi.pi' and os_name == 'linux':
        return (re.fullmatch(r'(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', version) is not None
                and url == f'https://github.com/earendil-works/pi/releases/download/v{version}/pi-linux-x64.tar.gz')
    if runtime == 'google.agy' and os_name == 'linux':
        return (re.fullmatch(r'(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', version) is not None
                and re.fullmatch(r'https://storage\.googleapis\.com/antigravity-public/antigravity-cli/' + re.escape(version) + r'-[0-9]+/linux-x64/cli_linux_x64\.tar\.gz', url) is not None)
    if runtime == 'meta.muse' and os_name in ('linux', 'windows'):
        if re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+-R[0-9]+\.[0-9]+', version) is None:
            return False
        name = 'muse-x86-linux' if os_name == 'linux' else 'muse-x86-windows.exe'
        return url == f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file={name}'
    return False



def _registry_version_url(cli, version, platform):
    if (not isinstance(version, str) or len(version) > 80
            or re.fullmatch(r'[0-9A-Za-z.+-]+', version) is None
            or platform.get('arch') != 'x86_64'):
        return None
    suffixes = {'linux': 'linux-x64', 'windows': 'win32-x64'}
    suffix = suffixes.get(platform.get('os'))
    if suffix is None or platform.get('npm_platform_version') != version + '-' + suffix:
        return None
    runtime = cli.get('runtime_id')
    if runtime == 'openai.codex' and cli.get('npm_package') == '@openai/codex' and not platform.get('npm_package'):
        return f'https://registry.npmjs.org/@openai/codex/{version}-{suffix}'
    if runtime == 'github.copilot' and cli.get('npm_package') == '@github/copilot':
        package = '@github/copilot-linux-x64' if suffix == 'linux-x64' else '@github/copilot-win32-x64'
        if platform.get('npm_package') == package:
            return f'https://registry.npmjs.org/{package}/{version}'
    return None


def _legacy_muse_download_url(runtime, version, platform):
    if (runtime != 'meta.muse' or platform.get('arch') != 'x86_64'
            or platform.get('os') not in ('linux', 'windows') or not isinstance(version, str)
            or len(version) > 80 or re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+-R[0-9]+\.[0-9]+', version) is None):
        return None
    manifest = f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file=manifest.json'
    if platform.get('manifest_url') != manifest:
        return None
    name = 'muse-x86-linux' if platform['os'] == 'linux' else 'muse-x86-windows.exe'
    return f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file={name}'


def _legacy_agy_download_url(version, platform, reviewed):
    if not isinstance(reviewed, list):
        return None
    for release in reviewed:
        if not isinstance(release, dict) or release.get('runtime_id') != 'google.agy' or release.get('version') != version:
            continue
        for item in release.get('artifacts', []):
            if (isinstance(item, dict) and item.get('os') == platform.get('os')
                    and item.get('arch') == platform.get('arch')
                    and item.get('sri') == platform.get('archive_sri')
                    and _approved_download_url('google.agy', version, platform, item.get('url'))):
                return item['url']
    return None

def _download_status(url):
    from urllib.parse import urlsplit
    class SafeRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, req, fp, code, msg, headers, newurl):
            parsed = urlsplit(newurl)
            if (not url.startswith('https://github.com/earendil-works/pi/releases/download/')
                    or parsed.scheme != 'https' or parsed.hostname != 'release-assets.githubusercontent.com'
                    or parsed.username or parsed.password or parsed.port not in (None, 443)):
                raise ValueError('download redirect refused')
            return super().redirect_request(req, fp, code, msg, headers, newurl)
    opener = urllib.request.build_opener(SafeRedirect())
    req = urllib.request.Request(url, method='HEAD', headers={'User-Agent':'wefton-runtime-list'})
    try:
        with opener.open(req, timeout=30) as response:
            return response.status
    except urllib.error.HTTPError as error:
        with error:
            return error.code


GONE_STATUS = (404, 410)

ALIVE_STATUS = (200, 201, 202, 203, 204, 206)


def tracked_versions(previous, floor):
    """Published version rows take precedence over bundled platform rows."""
    known = {}
    for document in (floor, previous):
        for cli in document.get('clis', []):
            rid = cli['runtime_id']
            for version in cli.get('versions', []):
                key = rid, version['version']
                _, platforms = known.setdefault(key, (cli, {}))
                for platform in version['platforms']:
                    pair = platform['os'], platform['arch']
                    platforms[pair] = head_install_row(version, *pair)
                known[key] = cli, platforms
    return known


def vanished_addresses(previous, floor):
    reviewed = ci_read_json(Path(__file__).resolve().parents[2] / 'crates/artifacts/data/reviewed_releases.json')
    for (rid, version), (cli, platforms) in tracked_versions(previous, floor).items():
        if deny_blocks(previous.get('deny', []), rid, version, None):
            continue
        rows = []
        for platform in platforms.values():
            url = (platform.get('download') or {}).get('url')
            if not _approved_download_url(rid, version, platform, url):
                url = _registry_version_url(cli, version, platform)
            if url is None:
                url = _legacy_muse_download_url(rid, version, platform)
            if url is None:
                release = next((r for r in reviewed if r['runtime_id'] == rid and r['version'] == version), None)
                if release is not None:
                    url = next((a['url'] for a in release['artifacts']
                                if a['os'] == platform['os'] and a['arch'] == platform['arch']), None)
            if url is None:
                break
            rows.append((platform['os'], platform['arch'], url, row_artifact(version, platform),
                         (platform.get('executable') or {}).get('sha256')))
        else:
            if rows:
                addresses = sorted({row[2] for row in rows})
                identity = hashlib.sha256(json.dumps(sorted(rows)).encode()).hexdigest()
                yield rid, version, addresses, identity


def observe_vanished(previous, floor, observations, now, status=None):
    """Only the observer asks the vendor whether every address is gone."""
    from observation_clock import VANISH_LOOKS_APART
    status = status or _download_status
    active = set()
    for rid, version, urls, endpoint_set in vanished_addresses(previous, floor):
        key = f'vanished/{rid}/{version}'
        active.add(key)
        seen = observations.get(key, {})
        first = seen.get('first_gone')
        if seen.get('identity') != endpoint_set or type(first) is not int or not 0 <= first <= now:
            observations.pop(key, None)
            seen = {'first_gone': now, 'identity': endpoint_set}
        results = []
        for url in urls:
            try:
                results.append(status(url))
            except (OSError, ValueError):
                results.append(None)
        if any(result in ALIVE_STATUS for result in results):
            observations.pop(key, None)
        elif all(result in GONE_STATUS for result in results):
            if now - seen['first_gone'] >= VANISH_LOOKS_APART:
                seen = dict(seen, confirmed_at=seen.get('confirmed_at', now))
            observations[key] = seen
    for key in tuple(observations):
        if key.startswith('vanished/') and key not in active:
            del observations[key]


def vanished_entries(previous, floor, observations, now):
    """Read confirmations only, bound to the exact set of current addresses."""
    from observation_clock import VANISH_LOOKS_APART
    entries = []
    for rid, version, _, identity in vanished_addresses(previous, floor):
        seen = observations.get(f'vanished/{rid}/{version}', {})
        first, confirmed = seen.get('first_gone'), seen.get('confirmed_at')
        if (seen.get('identity') == identity and type(first) is int
                and type(confirmed) is int and 0 <= first <= confirmed - VANISH_LOOKS_APART
                and confirmed <= now):
            entry = {'runtime_id': rid, 'version': version}
            validate_deny([entry], floor)
            entries.append(entry)
    return entries


def observation_key(rid, version, platform):
    return f"rows/{rid}/{version}/{platform['os']}/{platform['arch']}"


def row_artifact(version, row):
    download = row.get('download') or {}
    sha = (row.get('executable') or {}).get('sha256')
    url, size = download.get('url'), download.get('size')
    if (not isinstance(url, str) or not url.startswith('https://') or type(size) is not int
            or not 0 < size <= FETCH_LIMIT or not isinstance(sha, str)
            or not re.fullmatch(r'[0-9a-f]{64}', sha)):
        return None
    # Bind the executable and archive. A new archive with the same
    # executable cannot borrow a confirmation of the previous bytes.
    identity = hashlib.sha256(json.dumps([sha, row.get('archive_sri')]).encode()).hexdigest()
    return version, url, size, identity


def row_confirmed(observations, rid, version, platform, row, now):
    import observation_clock
    artifact = row_artifact(version, row)
    return artifact is not None and observation_clock.qualified(
        observations.get(observation_key(rid, version, platform)), artifact, now)


COMPLETE_INSTALL_RUNTIMES = ('openai.codex', 'meta.muse', 'google.agy')


def head_install_row(version, os, arch):
    """The linux row a first install fetches: the head of a replaces chain
    (no row supersedes it), else the first row, mirroring the client's
    row choice so the gate checks exactly what would install."""
    matches = [p for p in version.get('platforms', [])
               if p.get('os') == os and p.get('arch') == arch]
    for row in matches:
        sha = (row.get('executable') or {}).get('sha256')
        if not any((other.get('replaces') == sha) for other in matches):
            return row
    return matches[0] if matches else None


def incomplete_install_row(runtime_id, version, row):
    """Why a newly attached row cannot install, or None.

    A first install fetches exactly the signed bytes, so a candidate
    that attaches a codex, muse or agy row lacking the download
    location, size, archive digest or executable digest for linux/x86_64
    is refused instead of being signed. Only attached rows are checked:
    deny-only and pure-renewal candidates pass through, so break-glass
    deny entries and expiry renewals stay signable. Returns a row
    description naming the gap.
    """
    if runtime_id not in COMPLETE_INSTALL_RUNTIMES:
        return None
    if row.get('os') != 'linux' or row.get('arch') != 'x86_64':
        return None
    download = row.get('download') or {}
    if not isinstance(download.get('url'), str) or not download['url']:
        return f'{runtime_id} {version} linux/x86_64 lacks a download url'
    if type(download.get('size')) is not int or download['size'] <= 0:
        return f'{runtime_id} {version} linux/x86_64 lacks a download size'
    if not isinstance(row.get('archive_sri'), str) or not row['archive_sri']:
        return f'{runtime_id} {version} linux/x86_64 lacks an archive digest'
    if not re.fullmatch(r'[0-9a-f]{64}', (row.get('executable') or {}).get('sha256') or ''):
        return f'{runtime_id} {version} linux/x86_64 lacks an executable digest'
    return None


def refuse_incomplete_rows(attached):
    """Shared first-install completeness gate for every signing path.

    ``attached`` is a list of ``(runtime_id, version, row)`` the run
    attaches. The first gap refuses the whole candidate.
    """
    for runtime_id, version, row in attached:
        gap = incomplete_install_row(runtime_id, version, row)
        if gap is not None:
            return f'candidate incomplete: {gap}; no candidate signed / 候選清單不完整：{gap}；不簽署候選清單'
    return None


def release_notes(document):
    """Release notes of the list: one line per replaces-row, naming the
    difference. Derived from the rows, so every job that rebuilds the
    document derives the same notes."""
    notes = []
    for cli in document.get('clis', []):
        for version in cli.get('versions', []):
            for row in version.get('platforms', []):
                old = row.get('replaces')
                new = (row.get('executable') or {}).get('sha256')
                if isinstance(old, str) and isinstance(new, str):
                    notes.append(
                        f"{cli.get('runtime_id')} {version.get('version')} "
                        f"{row.get('os')}/{row.get('arch')}: executable bytes "
                        f"changed; {new} replaces {old}")
    return notes


def sync_release_notes(document):
    """Notes present exactly when rows name a difference: present notes
    always match the rows, so rebuilt documents compare equal."""
    notes = release_notes(document)
    if notes:
        document['notes'] = notes
    else:
        document.pop('notes', None)
    return document


def read_observations(path):
    sibling = str(Path(__file__).resolve().parent)
    if sibling not in sys.path:
        sys.path.insert(0, sibling)
    import observation_clock
    return observation_clock.load_state(path) if path else {}


def workflow_measurements(config, pins, previous, floor, probe):
    """Resolve new versions and every existing configured platform row."""
    # Only published heads can be carried or superseded. The embedded
    # version still needs a fresh download row for older installations.
    tracked = tracked_versions(previous, {})
    by_id = blocks(previous)
    for cfg in config['clis']:
        rid = cfg['runtime_id']
        if cfg.get('vendor_evidence_kind') == 'meta-manifest-sha256' and not any(
                platform.get('os') == 'linux' for platform in cfg.get('platforms', [])):
            continue
        latest, manifest = ci_latest_for(cfg, pins, probe)
        if latest is not None and not latest_semver_exceeds(latest, cfg, by_id, previous):
            for platform in cfg['platforms']:
                pair = platform['os'], platform['arch']
                if pair not in tracked.get((rid, latest), (None, {}))[1]:
                    yield cfg, platform, latest, None, manifest
        for (known_rid, version), (_, rows) in tracked.items():
            if known_rid != rid or (rid in pins and pins[rid] != version):
                continue
            if deny_blocks(previous.get('deny', []), rid, version, None):
                continue
            for platform in cfg['platforms']:
                head = rows.get((platform['os'], platform['arch']))
                if head is not None:
                    yield cfg, platform, version, head, manifest if version == latest else None


def measurement_manifest(cfg, version, head, manifest):
    if manifest is not None or cfg.get('vendor_evidence_kind') != 'meta-manifest-sha256':
        return manifest
    if head is not None and _legacy_muse_download_url(cfg['runtime_id'], version, head):
        return json.loads(fetch_vendor_metadata(head['manifest_url']))
    return None


def ci_guard_effective(published, floor, config):
    """Clients merge the compiled floor even when the signed tip predates it.
    Check that union only. Never promote an embedded row to a published
    download without observation, probing and independent recheck.
    """
    previous = copy.deepcopy(published)
    by_id = blocks(previous)
    for rid, base in blocks(floor).items():
        if rid not in by_id:
            cli = dict(copy.deepcopy(base), versions=[])
            previous['clis'].append(cli)
            by_id[rid] = cli
        cli = by_id[rid]
        for entry in base['versions']:
            current = next((v for v in cli['versions'] if v['version'] == entry['version']), None)
            if current is None:
                cli['versions'].append(copy.deepcopy(entry))
                continue
            present = {(p['os'], p['arch']) for p in current['platforms']}
            for row in entry['platforms']:
                if (row['os'], row['arch']) not in present:
                    current['platforms'].append(copy.deepcopy(row))
    guard(previous, floor, config)


def ci_candidate_cmd(argv, now=None):
    parser = BilingualParser(prog='pipeline.py candidate')
    parser.add_argument('--current', required=True)
    parser.add_argument('--floor', required=True)
    parser.add_argument('--config', default=str(Path(__file__).with_name('clis.json')))
    parser.add_argument('--pins', required=True)
    parser.add_argument('--observations', default='')
    parser.add_argument('--deny-file', required=True)
    parser.add_argument('--setup-cmd', default='')
    parser.add_argument('--smoke-cmd', default='')
    parser.add_argument('--registry', default='https://registry.npmjs.org')
    parser.add_argument('--timeout', type=int, default=120)
    parser.add_argument('--renew-below-days', type=int, default=21)
    parser.add_argument('--force-renew', default='false')
    parser.add_argument('--expiry-days', type=int, default=30)
    parser.add_argument('--out', required=True)
    parser.add_argument('--out-dir', default='out')
    parser.add_argument('--github-output', default='')
    parser.add_argument('--dry-run', action='store_true')
    args = parser.parse_args(argv)
    try:
        if args.renew_below_days < 0 or args.expiry_days <= 0 or args.timeout <= 0:
            raise ValueError('invalid threshold')
        force = ci_parse_force(args.force_renew)
        config = ci_read_json(args.config)
        floor = ci_read_json(args.floor)
        if 'schema' not in floor or 'clis' not in floor:
            raise ValueError('invalid floor')
        raw = ci_read_bytes(args.current)
        previous = ci_decode_document(raw)
        ci_guard_effective(previous, floor, config)
        pins = ci_load_pins(args.pins, config)
        filed = ci_load_deny(args.deny_file, floor)
        run_now = now if now is not None else int(time.time())
        committed = read_observations(args.observations)
        vanished = [] if args.dry_run else vanished_entries(previous, floor, committed, run_now)
        merged = ci_merge_deny(previous.get('deny', []), filed + vanished)
        ci_report_config_drift(previous, config)
        document = copy.deepcopy(previous)
        document['deny'] = merged
        ci_apply_config_blocks(document, config)
        changed_deny = merged != previous.get('deny', [])
        days_left = (ci_expires_at(previous) - datetime.datetime.now(datetime.timezone.utc)).days
        renew_due = days_left < args.renew_below_days
        outcomes = []
        added = 0
        attached = []
        pending_pins = sorted(pins)
        if not args.dry_run:
            probe = ci_probe_args(args.setup_cmd, args.smoke_cmd, args.timeout, args.out_dir, args.registry, args.observations)
            with tempfile.TemporaryDirectory(prefix='candidate-') as td:
                tmp = Path(td)
                snapshot = tmp / 'current.snapshot'
                snapshot.write_bytes(raw)
                snapshot.chmod(0o444)
                by_id = blocks(document)
                probe.now = run_now
                probe.workflow_rows = True
                for cfg, platform, version, head, manifest in workflow_measurements(config, pins, previous, floor, probe):
                    rid = cfg['runtime_id']
                    key = observation_key(rid, version, platform)
                    if not committed.get(key, {}).get('confirmed_at'):
                        continue
                    try:
                        manifest = measurement_manifest(cfg, version, head, manifest)
                        with tempfile.TemporaryDirectory(dir=td) as work:
                            status, row = candidate(cfg, platform, version, probe, Path(work),
                                                    manifest=manifest, snapshot=snapshot)
                    except Exception:
                        status, row = 'platform_failed', None
                    outcome = {'runtime_id': rid, 'version': version, 'os': platform['os'],
                               'arch': platform['arch'], 'outcome': status}
                    outcomes.append(outcome)
                    if status != 'signed' or row is None:
                        continue
                    if not row_confirmed(committed, rid, version, platform, row, run_now):
                        outcome['outcome'] = 'row_changed'
                        continue
                    sha = (row.get('executable') or {}).get('sha256')
                    if deny_blocks(merged, rid, version, sha):
                        outcome['outcome'] = 'revoked'
                        continue
                    if head is not None:
                        old_sha = (head.get('executable') or {}).get('sha256')
                        if not isinstance(old_sha, str) or old_sha == sha:
                            continue
                        row['replaces'] = old_sha
                        outcome['outcome'] = 'replaces_added'
                    attached.append((rid, version, row))
                    attach_row(document, by_id, cfg, platform, version, row)
                    added += 1
                pending_pins = []
        sync_release_notes(document)
        changed = bool(added or changed_deny or renew_due or force)
        incomplete = refuse_incomplete_rows(attached)
        if incomplete is not None:
            return ci_refuse(incomplete)
        ci_write_json(args.out, document)
        ci_write_json(str(Path(args.out_dir) / 'outcomes.json'),
                      {'outcomes': [sanitized_outcome(o) for o in outcomes], 'deny': document['deny']})
        if args.github_output:
            with open(args.github_output, 'a') as handle:
                handle.write('changed=%s\n' % ('true' if changed else 'false'))
        reason = 'renew-due' if renew_due else ('force-renew' if force else
                                                ('deny-changed' if changed_deny else
                                                 ('rows-added' if added else 'up-to-date')))
        ci_plan(changed, mode='candidate', reason=reason, rows_added=added,
                deny_added=len(merged) - len(previous.get('deny', [])),
                days_left=days_left, next_sequence=sequence(previous) + 1,
                pins_pending=pending_pins,
                push='runtime-list.json to branch runtime-list' if changed else 'nothing to push')
    except (OSError, ValueError, KeyError, TypeError, OverflowError, json.JSONDecodeError) as error:
        return ci_refuse(error)
    try:
        write_run_log(args.out_dir, outcomes)
    except (OSError, ValueError, TypeError):
        print('pipeline refused: run log cannot be written (pipeline_log_failed) / 無法寫入執行紀錄，請檢查輸出目錄 (pipeline_log_failed)', file=sys.stderr)
        return 1
    return 0


def latest_semver_exceeds(latest, cfg, by_id, document):
    try:
        ordered = semver(latest)
    except ValueError:
        return True
    cli = by_id.get(cfg['runtime_id'])
    if cli is None:
        return ordered < semver(cfg['min_version'])
    if ordered < semver(cli['min_version']):
        return True
    if cfg['runtime_id'] in ('xai.grok', 'pi.pi', 'google.agy', 'meta.muse'):
        return any(ordered < semver(row['version']) for row in cli.get('versions', []))
    return False


def attach_row(document, by_id, cfg, platform, latest, row):
    if 'egress_hosts' in platform:
        row['egress_hosts'] = platform['egress_hosts'].copy()
    if 'fallback_models' in platform:
        row['fallback_models'] = copy.deepcopy(platform['fallback_models'])
    cli = by_id.get(cfg['runtime_id'])
    if cli is None:
        cli = ci_vendor_block(cfg)
        cli['versions'] = []
        document['clis'].append(cli)
        by_id[cfg['runtime_id']] = cli
    version = next((v for v in cli['versions'] if v['version'] == latest), None)
    if version is None:
        version = {'version': latest, 'admission': 'signed', 'platforms': []}
        cli['versions'].append(version)
    version['platforms'].append(row)


# The one shared vendor-block source for both jobs (block identity, evidence
# kind, min_version, protocol, package): the candidate job and the check job
# each rebuild every configured vendor block with ci_vendor_block from
# clis.json on main, then add only the fetched version rows. The candidate
# must equal that function's output plus the rows; a candidate that keeps a
# previous signed value where the config differs is refused before signing
# by the whole-document comparison in recheck, in dry-run and CI mode alike.
# A difference between the previous list and the config is applied from the
# config and printed in the run summary, so the summary line describes what
# is actually signed.
_CI_BLOCK_IDENTITY_KEYS = ('runtime_id', 'protocol_id', 'min_version', 'vendor_evidence_kind', 'npm_package')


def ci_vendor_block(cfg):
    """Vendor block fields from the committed config: the only block identity
    either job carries for a configured block, whether the block already
    exists in the previous list or is created for fresh rows."""
    return {key: cfg[key] for key in _CI_BLOCK_IDENTITY_KEYS if key in cfg}


def ci_apply_config_blocks(document, config):
    """Rebuild every configured block's identity from the committed config,
    preserving the block's signed version rows. Blocks the document already
    carries keep their rows but take their identity from the config; blocks
    the document lacks are still created only by the shared function when
    fresh rows attach, so a block with no rows never appears. Both the
    candidate job and the check job run this before rows are attached, so
    clis.json on main is the single source for every configured block and
    the drift summary line describes what is actually signed."""
    by_id = {cli.get('runtime_id'): cli for cli in document.get('clis', [])}
    for cfg in config.get('clis', []):
        wanted = ci_vendor_block(cfg)
        cli = by_id.get(cfg.get('runtime_id'))
        if cli is None:
            continue
        for key in _CI_BLOCK_IDENTITY_KEYS:
            if key in wanted:
                cli[key] = wanted[key]
            else:
                cli.pop(key, None)


def ci_report_config_drift(previous, config):
    """Differences between the verified previous list and the config on
    main, printed in the run summary as
    `vendor block changed by config on main: <runtime_id> <fields>` so a
    reviewed config change (a raised minimum, a new evidence kind) is
    visible in the same run that signs it."""
    old = {cli.get('runtime_id'): cli for cli in previous.get('clis', [])}
    for cfg in config.get('clis', []):
        cli = old.get(cfg.get('runtime_id'))
        if cli is None:
            continue
        wanted = ci_vendor_block(cfg)
        fields = [key for key in _CI_BLOCK_IDENTITY_KEYS if key != 'runtime_id'
                  and cli.get(key) != wanted.get(key)]
        if fields:
            print('vendor block changed by config on main: %s %s'
                  % (cfg['runtime_id'], ','.join(fields)))


def ci_canonical(document):
    """Canonical comparison form: dict keys sorted, list order kept, so two
    documents compare equal exactly when every key, block and row matches."""
    return json.dumps(document, sort_keys=True, separators=(',', ':'), ensure_ascii=False)


def ci_sorted_deny(document):
    document['deny'] = sorted(document.get('deny', []),
                              key=lambda entry: json.dumps(entry, sort_keys=True, separators=(',', ':')))


def ci_strip_fresh(document, fresh):
    """Remove exactly the fresh rows, dropping only the version and block
    shells those rows created: a shell that held a fresh row is removed so
    an honest proposal matches the rebuilt reference, while an
    attacker-added empty block (which never held a fresh row) survives the
    strip and fails the whole-document comparison."""
    fresh_versions = {(rid, version) for rid, version, _, _, _ in fresh}
    fresh_rids = {rid for rid, _, _, _, _ in fresh}
    for cli in document.get('clis', []):
        kept = []
        for version in cli.get('versions', []):
            version['platforms'] = [row for row in version.get('platforms', [])
                                    if (cli.get('runtime_id'), version.get('version'),
                                        row.get('os'), row.get('arch'),
                                        (row.get('executable') or {}).get('sha256')) not in fresh]
            if version.get('platforms') or (cli.get('runtime_id'), version.get('version')) not in fresh_versions:
                kept.append(version)
        cli['versions'] = kept
    document['clis'] = [cli for cli in document.get('clis', [])
                        if cli.get('versions') or cli.get('runtime_id') not in fresh_rids]
    sync_release_notes(document)
    return document


def ci_recheck_cmd(argv, now=None):
    """The candidate proposal is only a hint of which (runtime, version, os,
    arch) keys to try. Check rebuilds the expected document itself: the
    verified previous list with every configured block identity rebuilt
    from the committed config (with the drift printed in the run summary),
    the committed deny set, and rows it re-derives with the probe disabled
    (evidence is re-downloaded and re-checked, and each row must come back
    byte-equal, including config-attached keys; new blocks come from the
    shared vendor-block source). The whole proposed document must equal the
    rebuilt one -- every key, every vendor block, every top-level field --
    or the run is refused before signing.
    No vendor code runs here. A fresh row must also carry the exact version
    the check resolves itself (pin, else latest channel) and must not match
    the deny policy; a version race or a deny-listed row fails closed and
    the next run retries."""
    parser = BilingualParser(prog='pipeline.py recheck')
    parser.add_argument('--previous', required=True)
    parser.add_argument('--candidate', required=True)
    parser.add_argument('--floor', required=True)
    parser.add_argument('--config', default=str(Path(__file__).with_name('clis.json')))
    parser.add_argument('--pins', required=True)
    parser.add_argument('--observations', default='')
    parser.add_argument('--deny-file', required=True)
    parser.add_argument('--registry', default='https://registry.npmjs.org')
    parser.add_argument('--timeout', type=int, default=120)
    parser.add_argument('--out-dir', default='out')
    parser.add_argument('--dry-run', action='store_true')
    args = parser.parse_args(argv)
    try:
        config = ci_read_json(args.config)
        floor = ci_read_json(args.floor)
        previous = ci_read_json(args.previous)
        proposed = ci_read_json(args.candidate)
        ci_guard_effective(previous, floor, config)
        ci_guard_effective(proposed, floor, config)
        if sequence(proposed) != sequence(previous):
            raise ValueError('candidate must not change the sequence')
        pins = ci_load_pins(args.pins, config)
        filed = ci_load_deny(args.deny_file, floor)
        run_now = now if now is not None else int(time.time())
        committed = read_observations(args.observations)
        vanished = [] if args.dry_run else vanished_entries(previous, floor, committed, run_now)
        merged = ci_merge_deny(previous.get('deny', []), filed + vanished)
        if sorted(map(json.dumps, proposed.get('deny', [])), key=str) != sorted(map(json.dumps, merged), key=str):
            raise ValueError('candidate deny does not match the committed deny set and observations')
        old_rows = {(c['runtime_id'], v['version'], p['os'], p['arch'], (p.get('executable') or {}).get('sha256')): p
                    for c in previous.get('clis', []) for v in c.get('versions', []) for p in v.get('platforms', [])}
        new_rows = {(c['runtime_id'], v['version'], p['os'], p['arch'], (p.get('executable') or {}).get('sha256')): (c, v, p)
                    for c in proposed.get('clis', []) for v in c.get('versions', []) for p in v.get('platforms', [])}
        for key, row in old_rows.items():
            if key not in new_rows or new_rows[key][2] != row:
                raise ValueError('candidate rewrites a signed row')
        fresh = [key for key in new_rows if key not in old_rows]
        verified = 0
        probe = ci_probe_args('', '', args.timeout, args.out_dir, args.registry, args.observations)
        probe.now = run_now
        probe.workflow_rows = True
        tracked = tracked_versions(previous, {})
        expected = copy.deepcopy(previous)
        expected['deny'] = copy.deepcopy(merged)
        ci_apply_config_blocks(expected, config)
        ci_report_config_drift(previous, config)
        by_expected = blocks(expected)
        latest_by_rid = {}
        manifest_by_rid = {}
        with tempfile.TemporaryDirectory(prefix='recheck-') as td:
            tmp = Path(td)
            for rid, version, plat_os, plat_arch, sha in fresh:
                cfg = next(c for c in config['clis'] if c['runtime_id'] == rid)
                platform = next(p for p in cfg['platforms']
                                if p.get('os') == plat_os and p.get('arch') == plat_arch)
                if cfg['runtime_id'] in pins and pins[cfg['runtime_id']] != version:
                    raise ValueError('row version is not the pinned version')
                head = tracked.get((rid, version), (None, {}))[1].get((plat_os, plat_arch))
                if head is None and rid in ('xai.grok', 'pi.pi', 'google.agy', 'meta.muse') and latest_semver_exceeds(version, cfg, blocks(previous), previous):
                    raise ValueError('observed runtime version rollback')
                if args.dry_run:
                    # Structural only: no evidence re-download runs here; it
                    # runs on CI. Block fields, empty blocks and top-level
                    # keys are still checked below against the rebuilt
                    # document, and the deny policy applies to the proposed
                    # row hash. The latest-channel tie below needs the
                    # network and is enforced on CI, not in a dry run.
                    row = new_rows[(rid, version, plat_os, plat_arch, sha)][2]
                    for field in ('os', 'arch', 'executable'):
                        if field not in row:
                            raise ValueError('candidate row is missing fields')
                    if not isinstance(sha, str) or not re.fullmatch(r'[0-9a-f]{64}', sha):
                        raise ValueError('candidate row has no evidence-bound hash')
                    if deny_blocks(merged, rid, version, sha):
                        raise ValueError('fresh row is refused by the deny policy')
                    # An added replaces-row must name a signed row it
                    # supersedes; a changed row is refused, never re-signed.
                    replaces = row.get('replaces')
                    if replaces is not None and (rid, version, plat_os, plat_arch, replaces) not in old_rows:
                        raise ValueError('replaces row names no signed row')
                    verified += 1
                    continue
                if rid not in latest_by_rid and head is None:
                    latest_by_rid[rid], manifest_by_rid[rid] = ci_latest_for(cfg, pins, probe)
                if head is None and version != latest_by_rid[rid]:
                    raise ValueError('fresh row version is not the resolved version')
                manifest = measurement_manifest(cfg, version, head,
                                                manifest_by_rid.get(rid) if version == latest_by_rid.get(rid) else None)
                with tempfile.TemporaryDirectory(dir=td) as work:
                    status, bare = candidate(cfg, platform, version, probe, Path(work),
                                             manifest=manifest, probe=False)
                if status != 'signed' or bare is None:
                    raise ValueError('row does not re-derive byte-equal')
                if not row_confirmed(committed, rid, version, platform, bare, run_now):
                    raise ValueError('row has no matching committed confirmation')
                row = copy.deepcopy(bare)
                proposed_row = new_rows[(rid, version, plat_os, plat_arch, sha)][2]
                if head is not None:
                    old_sha = (head.get('executable') or {}).get('sha256')
                    if not old_sha or old_sha != proposed_row.get('replaces'):
                        raise ValueError('replaces row names no current signed row')
                    row['replaces'] = old_sha
                if 'egress_hosts' in platform:
                    row['egress_hosts'] = copy.copy(platform['egress_hosts'])
                if 'fallback_models' in platform:
                    row['fallback_models'] = copy.deepcopy(platform['fallback_models'])
                if row != proposed_row:
                    raise ValueError('row does not re-derive byte-equal')
                if deny_blocks(merged, rid, version, (row.get('executable') or {}).get('sha256')):
                    raise ValueError('fresh row is refused by the deny policy')
                attach_row(expected, by_expected, cfg, platform, version, row)
                verified += 1
        sync_release_notes(expected)
        if args.dry_run:
            stripped = ci_strip_fresh(copy.deepcopy(proposed), fresh)
            ci_sorted_deny(stripped)
            reference = copy.deepcopy(expected)
            ci_sorted_deny(reference)
            if ci_canonical(stripped) != ci_canonical(reference):
                raise ValueError('candidate does not match the re-derived document')
        else:
            norm_proposed = copy.deepcopy(proposed)
            sync_release_notes(norm_proposed)
            ci_sorted_deny(norm_proposed)
            ci_sorted_deny(expected)
            if ci_canonical(norm_proposed) != ci_canonical(expected):
                raise ValueError('candidate does not match the re-derived document')
        ci_plan(True, mode='recheck', carried=len(old_rows), rows_verified=verified,
                evidence='re-downloaded without running vendor code' if not args.dry_run else 'structural only; evidence re-download runs on CI')
    except (OSError, ValueError, KeyError, TypeError, OverflowError, json.JSONDecodeError, StopIteration) as error:
        return ci_refuse(error)
    return 0


def ci_observe_cmd(argv, now=None):
    """Measure workflow rows without executing a vendor program."""
    parser = BilingualParser(prog='pipeline.py observe')
    parser.add_argument('--current', required=True)
    parser.add_argument('--floor', required=True)
    parser.add_argument('--config', default=str(Path(__file__).with_name('clis.json')))
    parser.add_argument('--pins', required=True)
    parser.add_argument('--state', required=True)
    parser.add_argument('--github-output', default='')
    parser.add_argument('--registry', default='https://registry.npmjs.org')
    parser.add_argument('--timeout', type=int, default=120)
    parser.add_argument('--dry-run', action='store_true')
    args = parser.parse_args(argv)
    try:
        if args.timeout <= 0:
            raise ValueError('invalid timeout')
        sibling = str(Path(__file__).resolve().parent)
        if sibling not in sys.path:
            sys.path.insert(0, sibling)
        import observation_clock
        config = ci_read_json(args.config)
        floor = ci_read_json(args.floor)
        previous = ci_read_document(args.current)
        ci_guard_effective(previous, floor, config)
        pins = ci_load_pins(args.pins, config)
        state = observation_clock.load_state(args.state)
        run_now = now if now is not None else int(time.time())
        if type(run_now) is not int or run_now < 0:
            raise ValueError('invalid time')
        confirmed = 0
        vanished = []
        last_scan = state.get('workflow_scan', {}).get('last_seen')
        scan_due = (type(last_scan) is not int or last_scan > run_now
                    or run_now - last_scan >= observation_clock.MIN_INTERVAL)
        if not args.dry_run and scan_due:
            observe_vanished(previous, floor, state, run_now)
            probe = ci_probe_args('', '', args.timeout, 'out', args.registry, args.state)
            probe.now = run_now
            probe.observing = True
            probe.workflow_rows = True
            active = set()
            with tempfile.TemporaryDirectory(prefix='observe-') as td:
                for cfg, platform, version, head, manifest in workflow_measurements(config, pins, previous, floor, probe):
                    rid = cfg['runtime_id']
                    key = observation_key(rid, version, platform)
                    active.add(key)
                    try:
                        manifest = measurement_manifest(cfg, version, head, manifest)
                        with tempfile.TemporaryDirectory(dir=td) as work:
                            status, row = candidate(cfg, platform, version, probe, Path(work),
                                                    manifest=manifest, probe=False)
                    except Exception:
                        continue
                    if status != 'signed' or not isinstance(row, dict):
                        continue
                    if head is not None and head['executable']['sha256'] == row['executable']['sha256']:
                        state.pop(key, None)
                        continue
                    artifact = row_artifact(version, row)
                    if artifact is not None:
                        state[key], accepted = observation_clock.observe(state.get(key), artifact, run_now)
                        confirmed += accepted
            for key in tuple(state):
                if key.startswith(('rows/', 'replaces/')) and key not in active:
                    del state[key]
            vanished = vanished_entries(previous, floor, state, run_now)
            state['workflow_scan'] = {'last_seen': run_now}
            observation_clock.save_state(args.state, state)
            print(f'observe: vanished={len(vanished)} rows_confirmed={confirmed} sightings={len(state)}')
        if args.github_output:
            with open(args.github_output, 'a') as output:
                output.write('confirmed=%s\n' % ('true' if confirmed or vanished else 'false'))
    except (OSError, ValueError, KeyError, TypeError, OverflowError, json.JSONDecodeError) as error:
        return ci_refuse(error)
    return 0


def ci_payload_cmd(argv):
    """Sequence, issued_at and expires_at are set here, serialized exactly
    as the publisher signs: this is the exact payload the attestation binds."""
    parser = BilingualParser(prog='pipeline.py payload')
    parser.add_argument('--previous', required=True)
    parser.add_argument('--candidate', required=True)
    parser.add_argument('--expiry-days', type=int, default=30)
    parser.add_argument('--out', required=True)
    parser.add_argument('--dry-run', action='store_true')
    args = parser.parse_args(argv)
    try:
        if args.expiry_days <= 0:
            raise ValueError('expiry days must be positive')
        previous = ci_read_json(args.previous)
        proposed = ci_read_json(args.candidate)
        if sequence(previous) == 2**64 - 1:
            raise ValueError('sequence exhausted')
        document = copy.deepcopy(proposed)
        now = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)
        document['issued_at'] = now.strftime('%Y-%m-%dT%H:%M:%SZ')
        document['expires_at'] = (now + datetime.timedelta(days=args.expiry_days)).strftime('%Y-%m-%dT%H:%M:%SZ')
        document['sequence'] = sequence(previous) + 1
        raw = payload_bytes(document)
        ci_write_payload_bytes(args.out, raw)
        digest_hex = hashlib.sha256(raw).hexdigest()
        ci_plan(True, mode='payload', out=args.out, sha256=digest_hex,
                sequence=document['sequence'], expires_at=document['expires_at'],
                push='runtime-list.json to branch runtime-list after attestation')
    except (OSError, ValueError, KeyError, TypeError, OverflowError, json.JSONDecodeError) as error:
        return ci_refuse(error)
    return 0


def ci_envelope_cmd(argv):
    """Payload plus bundle into the published envelope. The bundle is
    opaque here; the product verifier checks it before publishing."""
    parser = BilingualParser(prog='pipeline.py envelope')
    parser.add_argument('--payload', required=True)
    parser.add_argument('--bundle', required=True)
    parser.add_argument('--out', required=True)
    parser.add_argument('--key-id', default=CI_KEY_ID)
    parser.add_argument('--dry-run', action='store_true')
    args = parser.parse_args(argv)
    try:
        raw = Path(args.payload).read_bytes()
        if len(raw) > DOC_LIMIT:
            raise ValueError('payload over the size limit')
        json.loads(raw)
        bundle = ci_read_json(args.bundle)
        if not isinstance(bundle, dict) or not isinstance(bundle.get('mediaType'), str) \
                or 'sigstore' not in bundle['mediaType']:
            raise ValueError('unrecognized bundle')
        envelope = {'key_id': args.key_id, 'payload': base64.b64encode(raw).decode(), 'bundle': bundle}
        ci_write_json(args.out, envelope)
        ci_plan(True, mode='envelope', out=args.out, key_id=args.key_id,
                sha256=hashlib.sha256(Path(args.out).read_bytes()).hexdigest(),
                push='runtime-list.json to branch runtime-list')
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        return ci_refuse(error)
    return 0


def ci_main(mode, argv):
    if mode == 'observe':
        return ci_observe_cmd(argv)
    if mode == 'candidate':
        return ci_candidate_cmd(argv)
    if mode == 'recheck':
        return ci_recheck_cmd(argv)
    if mode == 'payload':
        return ci_payload_cmd(argv)
    if mode == 'envelope':
        return ci_envelope_cmd(argv)
    return ci_refuse('unknown mode')


def sanitize_refusal(text):
    """One-line, length-capped refusal text: control bytes never reach
    diagnostics, so raw input cannot inject extra log lines."""
    cleaned = ''.join(' ' if ord(ch) < 32 or ord(ch) == 127 else ch for ch in str(text))
    return cleaned[:200]


class BilingualParser(argparse.ArgumentParser):
    def error(self, message):
        # Argument-parser errors never echo the offending input: one fixed
        # bilingual line with a stable code.
        sys.stderr.write('pipeline refused: invalid arguments (pipeline_argument_invalid) / 參數無效，請檢查輸入 (pipeline_argument_invalid)\n')
        sys.exit(2)


def main():
    if len(sys.argv) > 1 and sys.argv[1] in CI_MODES:
        return ci_main(sys.argv[1], sys.argv[2:])
    parser = BilingualParser()
    parser.add_argument('--config', default=str(Path(__file__).with_name('clis.json')))
    parser.add_argument('--current', required=True)
    parser.add_argument('--floor', required=True)
    parser.add_argument('--out', required=True)
    parser.add_argument('--out-dir', default='out')
    parser.add_argument('--key', required=True)
    parser.add_argument('--pubkey-file', required=True)
    parser.add_argument('--current-pubkey-file')
    parser.add_argument('--key-id', choices=KEY_IDS, default=KEY_IDS[0])
    parser.add_argument('--expiry-days', type=int, default=30)
    parser.add_argument('--deny', action='append', default=[])
    parser.add_argument('--pin', action='append', default=[])
    parser.add_argument('--setup-cmd')
    parser.add_argument('--smoke-cmd')
    parser.add_argument('--npm-key')
    parser.add_argument('--registry', default='https://registry.npmjs.org')
    parser.add_argument('--timeout', type=int, default=120)
    parser.add_argument('--observations', default='')
    parser.add_argument('--dry-run', action='store_true')
    args = parser.parse_args()
    outcomes = []
    import sys as _sys
    _sibling = str(Path(__file__).resolve().parent)
    if _sibling not in _sys.path:
        _sys.path.insert(0, _sibling)
    import observation_clock as _clock
    sightings = _clock.load_state(args.observations) if args.observations else {}
    run_now = int(__import__('time').time())
    exit_code = 0
    try:
        if os.stat(args.key).st_mode & 0o077:
            raise ValueError('private key permissions must exclude group and others')
        if args.expiry_days <= 0:
            raise ValueError('expiry days must be positive')
        config = json.loads(Path(args.config).read_text())
        for cfg in config['clis']:
            for platform in cfg.get('platforms', []):
                validate_egress_hosts(platform)
                validate_fallback_models(platform)
            if cfg.get('vendor_evidence_kind') == 'meta-manifest-sha256' and not any(
                    platform.get('os') == 'linux' for platform in cfg.get('platforms', [])):
                continue
            setup_cmd = shlex.split(args.setup_cmd) if args.setup_cmd else cfg.get('setup_cmd', [])
            if not isinstance(setup_cmd, list) or not setup_cmd or not all(isinstance(x, str) and x for x in setup_cmd):
                raise ValueError('setup command is required')
        pins = {}
        for value in args.pin:
            rid, sep, version = value.partition('=')
            if not sep or not rid or not version:
                raise ValueError('pin needs <runtime_id>=<version>')
            semver(version)
            if rid not in {cfg['runtime_id'] for cfg in config['clis']}:
                # The supplied ID is never echoed: it may carry a credential
                # or control bytes. A fixed bilingual reason names the refusal.
                raise ValueError('pin for unknown runtime (pin_unknown_runtime) / 未知執行階段的釘選 (pin_unknown_runtime)')
            if rid in pins and pins[rid] != version:
                raise ValueError('conflicting pins for one runtime (pin_conflict) / 同一執行階段的釘選衝突 (pin_conflict)')
            pins[rid] = version
        with tempfile.TemporaryDirectory(prefix='runtime-list-') as td:
            tmp = Path(td)
            floor = load_document(args.floor, args.pubkey_file, tmp, floor=True)
            try:
                current_bytes = read_source(args.current)
            except FileNotFoundError:
                current_bytes = None
            if current_bytes is None:
                previous = copy.deepcopy(floor)
                snapshot_bytes = Path(args.floor).read_bytes() if '://' not in args.floor else json.dumps(floor).encode()
            else:
                snapshot_bytes = current_bytes
            # One immutable snapshot of the verified --current envelope feeds
            # every candidate probe as --runtime-list-file, so each probe
            # verifies against the exact bytes loaded here.
            snapshot = tmp / 'runtime-list.snapshot'
            snapshot.write_bytes(snapshot_bytes)
            snapshot.chmod(0o444)
            if current_bytes is not None:
                previous = load_document(str(snapshot), args.current_pubkey_file or args.pubkey_file, tmp)
            guard(previous, floor, config)
            document = copy.deepcopy(previous)
            ci_apply_config_blocks(document, config)
            deny = copy.deepcopy(previous.get('deny', []))
            for value in args.deny:
                entry = parse_deny(value)
                if entry not in deny:
                    deny.append(entry)
            validate_deny(deny, floor)
            document['deny'] = deny
            if sequence(previous) == 2**64 - 1:
                raise ValueError('sequence exhausted')
            by_id = blocks(document)
            added_rows = 0
            attached = []
            updated_rows = 0
            for cfg in config['clis']:
                cli = by_id.get(cfg['runtime_id'])
                is_new_cli = cli is None
                if is_new_cli:
                    cli = ci_vendor_block(cfg)
                    cli['versions'] = []
                if cfg.get('vendor_evidence_kind') in ('https-archive-sha512', 'https-binary-sha512') and cfg['runtime_id'] not in pins:
                    # Archive and reviewed-binary rows have no latest
                    # channel: the reviewed bytes are published only for an
                    # explicitly pinned version, never by discovery.
                    outcomes.append({'runtime_id': cfg['runtime_id'], 'version': None, 'outcome': 'pin_required'})
                    continue
                manifest = None
                if cfg['runtime_id'] in pins:
                    # A pin selects the version before any latest metadata is
                    # consulted; only version-specific evidence is fetched.
                    latest = pins[cfg['runtime_id']]
                    latest_semver = semver(latest)
                    if cfg.get('vendor_evidence_kind') == 'meta-manifest-sha256':
                        try:
                            manifest = json.loads(fetch(cfg['manifest_url'], limit=DOC_LIMIT))
                        except Exception:
                            outcomes.append({'runtime_id': cfg['runtime_id'], 'version': None, 'outcome': 'metadata_failed'})
                            continue
                else:
                    try:
                        if cfg.get('vendor_evidence_kind') == 'meta-manifest-sha256':
                            manifest = json.loads(fetch(cfg['manifest_url'], limit=DOC_LIMIT))
                            selector = cfg['platforms'][0].get('manifest_artifact') if cfg.get('platforms') else None
                            latest = manifest_version(manifest, selector) or ''
                        else:
                            latest = npm_latest(args.registry, cfg['npm_package'])
                        latest_semver = semver(latest)
                    except Exception:
                        outcomes.append({'runtime_id': cfg['runtime_id'], 'version': None, 'outcome': 'metadata_failed'})
                        continue
                if latest_semver < semver(cli['min_version']):
                    continue
                for platform in cfg['platforms']:
                    resolved = None
                    if cfg.get('vendor_evidence_kind') == 'npm-registry-signature':
                        resolved = registry_package(cfg, platform)
                    try:
                        matches = [p for v in cli['versions'] if v['version'] == latest
                                   for p in v['platforms']
                                   if p['os'] == platform['os'] and p['arch'] == platform['arch']]
                        # The head of a replaces chain (no row supersedes
                        # it) is the row to verify against, so installs
                        # keep fetching current bytes.
                        existing = next((p for p in matches
                                         if not any(q.get('replaces') == (p.get('executable') or {}).get('sha256')
                                                    for q in matches)), None)
                        if existing is None and matches:
                            existing = matches[0]
                        # An explicitly selected Linux row is verified even
                        # when it already exists: the shortcut below only
                        # skips rows the owner did not select.
                        verify_first = existing is not None and cfg['runtime_id'] in pins and platform.get('os') == 'linux'
                        if existing is not None and not verify_first:
                            models = platform.get('fallback_models')
                            floor_cli = next((c for c in floor['clis'] if c['runtime_id'] == cfg['runtime_id']), None)
                            is_floor = floor_cli is not None and any(
                                v['version'] == latest and any(p['os'] == platform['os'] and p['arch'] == platform['arch'] for p in v['platforms'])
                                for v in floor_cli['versions'])
                            if models is not None and not is_floor and existing.get('fallback_models') != models:
                                existing['fallback_models'] = copy.deepcopy(models)
                                updated_rows += 1
                            continue
                        with tempfile.TemporaryDirectory(dir=td) as work:
                            status, row = candidate(cfg, platform, latest, args, Path(work), manifest=manifest, previous=previous, snapshot=snapshot)
                    except Exception:
                        outcome = {'runtime_id': cfg['runtime_id'], 'version': latest, 'os': platform.get('os'), 'arch': platform.get('arch'), 'outcome': 'platform_failed'}
                        if resolved is not None:
                            outcome['package'] = resolved
                        outcomes.append(outcome)
                        continue
                    if verify_first and status == 'signed' and row is not None:
                        current = {k: v for k, v in existing.items() if k not in ('fallback_models', 'egress_hosts')}
                        if current == row:
                            models = platform.get('fallback_models')
                            floor_cli = next((c for c in floor['clis'] if c['runtime_id'] == cfg['runtime_id']), None)
                            is_floor = floor_cli is not None and any(
                                v['version'] == latest and any(p['os'] == platform['os'] and p['arch'] == platform['arch'] for p in v['platforms'])
                                for v in floor_cli['versions'])
                            if models is not None and not is_floor and existing.get('fallback_models') != models:
                                existing['fallback_models'] = copy.deepcopy(models)
                                updated_rows += 1
                            status = 'already_current'
                            row = None
                        else:
                            # Verified bytes that differ from the signed row
                            # are never silently re-signed. Two equal looks
                            # attach a replaces-row beside the old one; a
                            # single look only names the difference.
                            old_sha = (existing.get('executable') or {}).get('sha256')
                            new_sha = (row.get('executable') or {}).get('sha256')
                            if (isinstance(old_sha, str) and isinstance(new_sha, str)
                                    and old_sha != new_sha
                                    and row_confirmed(sightings, cfg['runtime_id'], latest, platform, row, run_now)):
                                row['replaces'] = old_sha
                                status = 'replaces_added'
                            else:
                                status = 'row_changed'
                                row = None
                    if status == 'signed' and row is not None:
                        sha = (row.get('executable') or {}).get('sha256')
                        if deny_blocks(document.get('deny', []), cfg['runtime_id'], latest, sha):
                            status = 'revoked'
                            row = None
                    outcome = {'runtime_id': cfg['runtime_id'], 'version': latest, 'os': platform['os'], 'arch': platform['arch'], 'outcome': status}
                    if resolved is not None:
                        outcome['package'] = resolved
                    outcomes.append(outcome)
                    if row:
                        if 'egress_hosts' in platform:
                            row['egress_hosts'] = platform['egress_hosts'].copy()
                        if 'fallback_models' in platform:
                            row['fallback_models'] = copy.deepcopy(platform['fallback_models'])
                        if is_new_cli:
                            document['clis'].append(cli)
                            by_id[cfg['runtime_id']] = cli
                            is_new_cli = False
                        version = next((v for v in cli['versions'] if v['version'] == latest), None)
                        if version is None:
                            version = {'version': latest, 'admission': 'signed', 'platforms': []}
                            cli['versions'].append(version)
                        attached.append((cfg['runtime_id'], latest, row))
                        version['platforms'].append(row)
                        added_rows += 1
            changed_deny = document['deny'] != previous.get('deny', [])
            # Release notes of the list name every replaces-row; derived
            # from the rows so every job derives the same notes.
            sync_release_notes(document)
            if changed_deny or added_rows or updated_rows:
                incomplete = refuse_incomplete_rows(attached)
                if incomplete is not None:
                    print('pipeline refused: ' + incomplete, file=sys.stderr)
                    exit_code = 1
                else:
                    sign_document(previous, document, args.key, args.pubkey_file, args.key_id, args.expiry_days, args.out, tmp, args.dry_run, outcomes=outcomes, floor=floor, config=config)
    except OSError:
        # OS errors echo paths and commands; the refusal names only its
        # stable code in both languages.
        print('pipeline refused: publisher input or command failed (publisher_io_failed) / 發佈輸入或命令失敗，請檢查輸入 (publisher_io_failed)', file=sys.stderr)
        exit_code = 1
    except (ValueError, KeyError, TypeError, OverflowError, json.JSONDecodeError) as error:
        print('pipeline refused: ' + sanitize_refusal(error) + ' / 已拒絕，請檢查輸入 (pipeline_refused)', file=sys.stderr)
        exit_code = 1
    finally:
        try:
            write_run_log(args.out_dir, outcomes)
        except (OSError, ValueError, TypeError):
            # An invalid --out-dir or a log-write failure is a coded
            # bilingual refusal: no traceback, and the supplied path (which
            # may carry secrets) is never echoed.
            print('pipeline refused: run log cannot be written (pipeline_log_failed) / 無法寫入執行紀錄，請檢查輸出目錄 (pipeline_log_failed)', file=sys.stderr)
            exit_code = 1
    return exit_code


if __name__ == '__main__':
    sys.exit(main())
