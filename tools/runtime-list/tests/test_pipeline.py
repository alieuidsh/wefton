import base64
import datetime
import functools
import hashlib
import http.server
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

PIPE = Path(__file__).resolve().parents[1] / 'pipeline.py'
FIXTURES = Path(__file__).resolve().parent / 'fixtures'
KEYID = 'SHA256:DhQ8wR5APBvFHLF/+Tc+AYvPOdTpcIDqOhxsBHRwC7U'


def cmd(*args, **kwargs):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kwargs)


class Quiet(http.server.SimpleHTTPRequestHandler):
    requests = 0

    def do_GET(self):
        type(self).requests += 1
        return super().do_GET()

    def log_message(self, *args):
        pass


class PipelineTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(self.root)))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = 'http://127.0.0.1:%s' % self.server.server_port
        cmd('openssl', 'genpkey', '-algorithm', 'ED25519', '-out', str(self.root / 'key'))
        (self.root / 'key').chmod(0o600)
        der = cmd('openssl', 'pkey', '-in', str(self.root / 'key'), '-pubout', '-outform', 'DER').stdout
        (self.root / 'pub').write_text(base64.b64encode(der[-32:]).decode())
        cmd('openssl', 'ecparam', '-name', 'prime256v1', '-genkey', '-noout', '-out', str(self.root / 'ec'))
        self.npmkey = base64.b64encode(cmd('openssl', 'pkey', '-in', str(self.root / 'ec'), '-pubout', '-outform', 'DER').stdout).decode()
        self.floor = {'schema': 1, 'issued_at': '2026-01-01T00:00:00Z', 'clis': [{'runtime_id': 'test', 'protocol_id': 'test.v1', 'min_version': '1.0.0', 'vendor_evidence_kind': 'npm-registry-signature', 'npm_package': 'pkg', 'versions': [{'version': '1.0.0', 'admission': 'signed', 'platforms': [{'os': 'linux', 'arch': 'x86_64', 'npm_platform_version': '1.0.0-linux-x64', 'archive_sri': 'sha512-example', 'package_root': 'package/vendor', 'executable': {'relpath': 'bin/app', 'sha256': '0' * 64}, 'helpers': []}]}]}]}
        (self.root / 'floor').write_text(json.dumps(self.floor))
        self.config = {'clis': [{'runtime_id': 'test', 'protocol_id': 'test.v1', 'min_version': '1.0.0', 'npm_package': 'pkg', 'vendor_evidence_kind': 'npm-registry-signature', 'npm_key': self.npmkey, 'platforms': [{'os': 'linux', 'arch': 'x86_64', 'npm_platform': 'linux-x64', 'package_root': 'package/vendor', 'executable': {'relpath': 'bin/app'}, 'helpers': [{'name': 'helper', 'relpath': 'bin/helper', 'gates_nested_sandbox_off': True}]}]}]}
        self.write_config()
        self.fixture()
        self.script('wefton', 'ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = test && test "$RUNTIME_VERSION" = 1.1.0 && test -f "$RUNTIME_BINARY" && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" && test -f "$VENDOR_EVIDENCE_DIR/vendor.json" && test "$CANDIDATE_PROBE" = 1 && test -z "${WEFTON_RUNTIME_LIST_URL+x}" || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"test","status":"candidate","candidate":true,"admitted":false,"version":"1.1.0","protocolId":"test.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'')
        self.script('smoke', 'test "$RUNTIME_ID" = test && test "$RUNTIME_VERSION" = 1.1.0 && test -f "$RUNTIME_BINARY" && test -z "${WEFTON_RUNTIME_LIST_URL+x}"')
        self.args = ['python3', str(PIPE), '--config', str(self.root / 'config'), '--current', str(self.root / 'current'), '--floor', str(self.root / 'floor'), '--out', str(self.root / 'current'), '--out-dir', str(self.root / 'out'), '--key', str(self.root / 'key'), '--pubkey-file', str(self.root / 'pub'), '--setup-cmd', str(self.root / 'wefton'), '--smoke-cmd', str(self.root / 'smoke'), '--registry', self.url, '--npm-key', self.npmkey]

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()
        self.temp.cleanup()

    def script(self, name, body):
        path = self.root / name
        path.write_text('#!/bin/sh\n' + body + '\n')
        path.chmod(0o755)

    def write_config(self):
        (self.root / 'config').write_text(json.dumps(self.config))

    def fixture(self, bad_signature=False, bad_integrity=False, yank=False, npm_platform='linux-x64', package='pkg', tarball='package.tgz', files=None, version='1.1.0', plain_version=False, mtime=None):
        directory = self.root / package
        directory.mkdir(parents=True, exist_ok=True)
        # The registry resolves the latest tag to one version document.
        (directory / 'latest').write_text(json.dumps({'name': package, 'version': version}))
        if files is None:
            files = [('package/vendor/bin/app', b'app'), ('package/vendor/bin/helper', b'helper')]
        if mtime is None:
            stream = io.BytesIO()
            with tarfile.open(fileobj=stream, mode='w:gz') as tar:
                for name, data in files:
                    info = tarfile.TarInfo(name)
                    info.mode = 0o755
                    info.size = len(data)
                    tar.addfile(info, io.BytesIO(data))
            archive = stream.getvalue()
        else:
            stream = io.BytesIO()
            with tarfile.open(fileobj=stream, mode='w') as tar:
                for name, data in files:
                    info = tarfile.TarInfo(name)
                    info.mtime = mtime
                    info.uid = 0
                    info.gid = 0
                    info.uname = ''
                    info.gname = ''
                    info.mode = 0o755
                    info.size = len(data)
                    tar.addfile(info, io.BytesIO(data))
            import gzip
            archive = gzip.compress(stream.getvalue(), mtime=mtime)
        (self.root / tarball).write_bytes(archive)
        integrity = 'sha512-' + base64.b64encode(hashlib.sha512(b'wrong' if bad_integrity else archive).digest()).decode()
        version_name = version if plain_version else version + '-' + npm_platform
        message = (package + '@' + version_name + ':' + integrity).encode()
        signature = cmd('openssl', 'dgst', '-sha256', '-sign', str(self.root / 'ec'), input=message).stdout
        if bad_signature:
            signature = b'bad'
        dist = {'integrity': integrity, 'tarball': self.url + ('/missing' if yank else '/' + tarball), 'signatures': [{'keyid': KEYID, 'sig': base64.b64encode(signature).decode()}]}
        (directory / version_name).write_text(json.dumps({'dist': dist}))

    def use_copilot_block(self):
        self.config['clis'] = [{'runtime_id': 'github.copilot', 'protocol_id': 'github.copilot.acp.v1',
                                'min_version': '1.0.104', 'npm_package': '@github/copilot',
                                'vendor_evidence_kind': 'npm-registry-signature', 'npm_key': self.npmkey,
                                'platforms': [{'os': 'linux', 'arch': 'x86_64', 'npm_package': '@github/copilot-linux-x64',
                                               'npm_platform': 'linux-x64', 'package_root': 'package',
                                               'executable': {'relpath': 'copilot'}, 'helpers': []},
                                              {'os': 'windows', 'arch': 'x86_64', 'npm_package': '@github/copilot-win32-x64',
                                               'npm_platform': 'win32-x64', 'package_root': 'package',
                                               'executable': {'relpath': 'copilot.exe'}, 'helpers': []}]}]
        self.write_config()
        umbrella = self.root / '@github' / 'copilot'
        umbrella.mkdir(parents=True, exist_ok=True)
        (umbrella / 'latest').write_text(json.dumps({'name': '@github/copilot', 'version': '1.0.104'}))
        self.script('wefton', 'ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = github.copilot && test "$RUNTIME_VERSION" = 1.0.104 && test -f "$RUNTIME_BINARY" && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" && test -f "$VENDOR_EVIDENCE_DIR/vendor.json" && test "$CANDIDATE_PROBE" = 1 && test -z "${WEFTON_RUNTIME_LIST_URL+x}" || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"github.copilot","status":"candidate","candidate":true,"admitted":false,"version":"1.0.104","protocolId":"github.copilot.acp.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'')
        self.script('smoke', 'test "$RUNTIME_ID" = github.copilot && test "$RUNTIME_VERSION" = 1.0.104 && test -f "$RUNTIME_BINARY" && test -z "${WEFTON_RUNTIME_LIST_URL+x}"')

    def serve_recorded(self, package, fixture_name, tarball=None, integrity=None, signatures=None):
        # Recorded registry version document, fetched verbatim from
        # https://registry.npmjs.org/<package>/1.0.104 on 2026-12-15; only the
        # listed dist fields are re-issued for the offline fixture.
        doc = json.loads((FIXTURES / fixture_name).read_text())
        if tarball is not None:
            doc['dist']['tarball'] = tarball
        if integrity is not None:
            doc['dist']['integrity'] = integrity
        if signatures is not None:
            doc['dist']['signatures'] = signatures
        directory = self.root / package
        directory.mkdir(parents=True, exist_ok=True)
        (directory / '1.0.104').write_text(json.dumps(doc))
        return doc

    def copilot_npm_key(self):
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        return next(cli for cli in full_config['clis'] if cli['runtime_id'] == 'github.copilot')['npm_key']

    def invoke(self, *extra):
        env = os.environ.copy()
        env['WEFTON_RUNTIME_LIST_URL'] = 'must-be-removed'
        return subprocess.run(self.args + list(extra), stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)

    def log(self):
        logs = sorted((self.root / 'out' / 'runs').glob('*.json'))
        return json.loads(logs[-1].read_text())['outcomes']

    def seed_current(self, document=None):
        payload = json.dumps(document or self.floor).encode()
        (self.root / 'seed').write_bytes(payload)
        signature = cmd('openssl', 'pkeyutl', '-sign', '-rawin', '-inkey', str(self.root / 'key'), '-in', str(self.root / 'seed')).stdout
        envelope = {'key_id': 'wefton-cli-list-1', 'payload': base64.b64encode(payload).decode(), 'signature': base64.b64encode(signature).decode()}
        data = json.dumps(envelope).encode()
        (self.root / 'current').write_bytes(data)
        return data

    def document(self):
        envelope = json.loads((self.root / 'current').read_text())
        self.assertEqual(set(envelope), {'key_id', 'payload', 'signature'})
        self.assertEqual(envelope['key_id'], 'wefton-cli-list-1')
        self.assertTrue(all(type(v) is str for v in envelope.values()))
        payload = base64.b64decode(envelope['payload'])
        (self.root / 'payload').write_bytes(payload)
        (self.root / 'sig').write_bytes(base64.b64decode(envelope['signature']))
        cmd('openssl', 'pkey', '-in', str(self.root / 'key'), '-pubout', '-out', str(self.root / 'pub.pem'))
        cmd('openssl', 'pkeyutl', '-verify', '-pubin', '-inkey', str(self.root / 'pub.pem'), '-rawin', '-in', str(self.root / 'payload'), '-sigfile', str(self.root / 'sig'))
        return json.loads(payload)

    def test_sign_and_format(self):
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        key = (self.root / 'key').read_bytes()
        self.assertNotIn(key, p.stdout + p.stderr + json.dumps(self.log()).encode())
        doc = self.document()
        self.assertEqual((type(doc['schema']), type(doc['issued_at']), type(doc['clis'])), (int, str, list))
        self.assertEqual(set(doc), {'schema', 'issued_at', 'clis', 'sequence', 'expires_at', 'deny'})
        cli = doc['clis'][0]
        self.assertEqual(set(cli), {'runtime_id', 'protocol_id', 'min_version', 'vendor_evidence_kind', 'npm_package', 'versions'})
        self.assertTrue(all(type(cli[k]) is str for k in ('runtime_id', 'protocol_id', 'min_version', 'vendor_evidence_kind', 'npm_package')))
        self.assertIs(type(cli['versions']), list)
        version = cli['versions'][-1]
        self.assertEqual(set(version), {'version', 'admission', 'platforms'})
        self.assertEqual(version['admission'], 'signed')
        self.assertIs(type(version['version']), str)
        self.assertIs(type(version['admission']), str)
        self.assertIs(type(version['platforms']), list)
        platform = version['platforms'][0]
        self.assertEqual(set(platform), {'os', 'arch', 'npm_platform_version', 'archive_sri', 'package_root', 'download', 'executable', 'helpers'})
        self.assertEqual({k: type(v) for k, v in platform.items()}, {'os': str, 'arch': str, 'npm_platform_version': str, 'archive_sri': str, 'package_root': str, 'download': dict, 'executable': dict, 'helpers': list})
        self.assertEqual(set(platform['download']), {'url', 'size'})
        self.assertIs(type(platform['download']['url']), str)
        self.assertIs(type(platform['download']['size']), int)
        self.assertEqual(set(platform['executable']), {'relpath', 'sha256'})
        self.assertEqual(set(platform['helpers'][0]), {'name', 'relpath', 'sha256', 'gates_nested_sandbox_off'})
        self.assertIs(type(platform['helpers'][0]['gates_nested_sandbox_off']), bool)
        self.assertTrue(all(type(v) is str for v in platform['executable'].values()))
        self.assertTrue(all(type(platform['helpers'][0][k]) is str for k in ('name', 'relpath', 'sha256'))) 
        self.assertEqual(platform['executable']['sha256'], hashlib.sha256(b'app').hexdigest())
        self.assertEqual(platform['helpers'][0]['sha256'], hashlib.sha256(b'helper').hexdigest())
        self.assertEqual(self.log()[0]['outcome'], 'signed')

    def test_copilot_per_platform_packages_signed(self):
        self.use_copilot_block()
        self.fixture(package='@github/copilot-linux-x64', tarball='copilot-linux.tgz', files=[('package/copilot', b'copilot-linux')], version='1.0.104', plain_version=True)
        self.fixture(package='@github/copilot-win32-x64', tarball='copilot-win32.tgz', files=[('package/copilot.exe', b'copilot-windows')], version='1.0.104', plain_version=True)
        # Serve the recorded registry documents with only the download-bound
        # dist fields (tarball URL, integrity, signatures) re-issued for the
        # small fixture archives: the real 1.0.104 tarballs are ~130 MB each
        # and cannot be fixtures. Verbatim recorded integrity + signatures are
        # covered through the production entry by the yanked/SRI tests below.
        for package, fixture_name in (('@github/copilot-linux-x64', 'copilot-linux-x64-1.0.104.json'),
                                      ('@github/copilot-win32-x64', 'copilot-win32-x64-1.0.104.json')):
            generated = json.loads((self.root / package / '1.0.104').read_text())
            recorded = json.loads((FIXTURES / fixture_name).read_text())
            self.assertEqual(recorded['name'], package)
            self.assertEqual(recorded['version'], '1.0.104')
            recorded['dist']['tarball'] = generated['dist']['tarball']
            recorded['dist']['integrity'] = generated['dist']['integrity']
            recorded['dist']['signatures'] = generated['dist']['signatures']
            (self.root / package / '1.0.104').write_text(json.dumps(recorded))
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        outcomes = {o['os']: o for o in self.log() if o['runtime_id'] == 'github.copilot'}
        self.assertEqual(set(outcomes), {'linux', 'windows'})
        for os_name, package in (('linux', '@github/copilot-linux-x64'), ('windows', '@github/copilot-win32-x64')):
            self.assertEqual(outcomes[os_name]['outcome'], 'signed')
            self.assertEqual(outcomes[os_name]['package'], package)
            self.assertEqual(outcomes[os_name]['version'], '1.0.104')
        doc = self.document()
        cli = next(cli for cli in doc['clis'] if cli['runtime_id'] == 'github.copilot')
        self.assertEqual(cli['vendor_evidence_kind'], 'npm-registry-signature')
        self.assertEqual(cli['npm_package'], '@github/copilot')
        version = next(version for version in cli['versions'] if version['version'] == '1.0.104')
        self.assertEqual(version['admission'], 'signed')
        rows = {(row['os'], row['arch']): row for row in version['platforms']}
        self.assertEqual(set(rows), {('linux', 'x86_64'), ('windows', 'x86_64')})
        for (os_name, arch), package, exe_bytes, platform_version in [
                (('linux', 'x86_64'), '@github/copilot-linux-x64', b'copilot-linux', '1.0.104-linux-x64'),
                (('windows', 'x86_64'), '@github/copilot-win32-x64', b'copilot-windows', '1.0.104-win32-x64')]:
            row = rows[(os_name, arch)]
            recorded = json.loads((self.root / package / '1.0.104').read_text())
            self.assertEqual(row['archive_sri'], recorded['dist']['integrity'])
            self.assertEqual(row['npm_package'], package)
            self.assertEqual(row['npm_platform_version'], platform_version)
            self.assertEqual(row['package_root'], 'package')
            self.assertEqual(row['executable']['sha256'], hashlib.sha256(exe_bytes).hexdigest())
            self.assertEqual(row['helpers'], [])

    def test_copilot_recorded_signature_verifies_through_entry(self):
        # Verbatim recorded version documents (integrity + npm signatures
        # untouched; only the tarball host points at the local server, which
        # 404s). `yanked` is reachable only after the npm registry signature
        # over `<package>@1.0.104:<recorded integrity>` verifies with the
        # production npm key, so it proves the real signature path.
        self.use_copilot_block()
        for package, fixture_name in (('@github/copilot-linux-x64', 'copilot-linux-x64-1.0.104.json'),
                                      ('@github/copilot-win32-x64', 'copilot-win32-x64-1.0.104.json')):
            self.serve_recorded(package, fixture_name, tarball=self.url + '/missing')
            served = json.loads((self.root / package / '1.0.104').read_text())
            recorded = json.loads((FIXTURES / fixture_name).read_text())
            self.assertEqual(served['name'], recorded['name'])
            self.assertEqual(served['version'], recorded['version'])
            self.assertEqual({k: v for k, v in served['dist'].items() if k != 'tarball'},
                             {k: v for k, v in recorded['dist'].items() if k != 'tarball'})
        p = self.invoke('--npm-key', self.copilot_npm_key())
        self.assertEqual(p.returncode, 0, p.stderr)
        outcomes = {o['os']: o for o in self.log() if o['runtime_id'] == 'github.copilot'}
        self.assertEqual(set(outcomes), {'linux', 'windows'})
        for os_name, package in (('linux', '@github/copilot-linux-x64'), ('windows', '@github/copilot-win32-x64')):
            self.assertEqual(outcomes[os_name]['outcome'], 'yanked')
            self.assertEqual(outcomes[os_name]['package'], package)
            self.assertEqual(outcomes[os_name]['version'], '1.0.104')

    def test_copilot_recorded_sri_enforced_through_entry(self):
        # Same verbatim recorded documents, but the tarball URL serves a small
        # synthetic archive whose bytes cannot match the recorded sha512 SRI,
        # so the production entry must refuse with `evidence_failed` at the
        # integrity comparison (the recorded signature already verified, as the
        # yanked test above proves for the same recorded integrity).
        self.use_copilot_block()
        cases = (('@github/copilot-linux-x64', 'copilot-linux-x64-1.0.104.json', 'copilot-linux.tgz'),
                 ('@github/copilot-win32-x64', 'copilot-win32-x64-1.0.104.json', 'copilot-win32.tgz'))
        for package, _, tarball in cases:
            self.fixture(package=package, tarball=tarball, version='1.0.104', plain_version=True)
        for package, fixture_name, tarball in cases:
            self.serve_recorded(package, fixture_name, tarball=self.url + '/' + tarball)
            served = json.loads((self.root / package / '1.0.104').read_text())
            recorded = json.loads((FIXTURES / fixture_name).read_text())
            self.assertEqual(served['dist']['integrity'], recorded['dist']['integrity'])
            self.assertEqual(served['dist']['signatures'], recorded['dist']['signatures'])
        p = self.invoke('--npm-key', self.copilot_npm_key())
        self.assertEqual(p.returncode, 0, p.stderr)
        outcomes = {o['os']: o for o in self.log() if o['runtime_id'] == 'github.copilot'}
        self.assertEqual(set(outcomes), {'linux', 'windows'})
        for os_name in ('linux', 'windows'):
            self.assertEqual(outcomes[os_name]['outcome'], 'evidence_failed')

    def test_missing_per_platform_package_names_package(self):
        self.config['clis'][0]['platforms'][0]['npm_package'] = 'missing-pkg'
        self.write_config()
        self.assertFalse((self.root / 'current').exists())
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        log = self.log()
        self.assertEqual(len(log), 1)
        self.assertEqual(log[0]['outcome'], 'metadata_failed')
        self.assertEqual(log[0]['package'], 'missing-pkg')
        self.assertEqual(log[0]['version'], '1.1.0')
        self.assertFalse((self.root / 'current').exists())

    def test_codex_output_golden_unchanged(self):
        self.fixture(mtime=0)
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        doc = self.document()
        for key in ('issued_at', 'expires_at'):
            doc[key] = 'golden'
        # The tarball bytes (and so their SRI) depend on the host's gzip
        # encoder, not on the pipeline: pin that the pipeline carried the
        # served bytes through unaltered, then compare the rest to gold.
        served = (self.root / 'package.tgz').read_bytes()
        want = 'sha512-' + base64.b64encode(hashlib.sha512(served).digest()).decode()
        row = doc['clis'][0]['versions'][1]['platforms'][0]
        self.assertEqual(row['archive_sri'], want)
        golden = json.loads((Path(__file__).resolve().parent / 'fixtures' / 'codex-golden.json').read_text())
        # gzip bytes can vary across Python/zlib versions. Check the actual
        # archive's digest, then normalize only that field for the golden.
        actual_row = doc['clis'][0]['versions'][1]['platforms'][0]
        expected_sri = 'sha512-' + base64.b64encode(hashlib.sha512((self.root / 'package.tgz').read_bytes()).digest()).decode()
        self.assertEqual(actual_row['archive_sri'], expected_sri)
        actual_row['archive_sri'] = golden['clis'][0]['versions'][1]['platforms'][0]['archive_sri']
        # The signed row carries its own install address. The stub host and
        # port vary per run, and gzip bytes can vary too: pin the shape and
        # the byte count, then normalize both for the golden.
        download = actual_row['download']
        self.assertEqual(download['url'], self.url + '/package.tgz')
        self.assertEqual(download['size'], len((self.root / 'package.tgz').read_bytes()))
        download['url'] = 'http://stub/package.tgz'
        download['size'] = golden['clis'][0]['versions'][1]['platforms'][0]['download']['size']
        self.assertEqual(doc, golden)
        self.assertEqual([(o.get('package'), o['outcome']) for o in self.log()], [('pkg', 'signed')])

    def test_production_signing_config_p0(self):
        # Muse points at the release manifest the
        # pipeline reads (not the channel pointer), and the Codex Windows row
        # names the real vendor triple directory.
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        muse = next(cli for cli in full_config['clis'] if cli['runtime_id'] == 'meta.muse')
        self.assertEqual(muse['manifest_url'], 'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.28-R10562.1&file=manifest.json')
        codex = next(cli for cli in full_config['clis'] if cli['runtime_id'] == 'openai.codex')
        windows = next(platform for platform in codex['platforms'] if platform['os'] == 'windows')
        self.assertEqual(windows['package_root'], 'package/vendor/x86_64-pc-windows-msvc')
        # No Copilot egress host could be proven from vendor docs (the vendor
        # allowlist names the API endpoints as wildcards) or the binary, so
        # the block carries none.
        copilot = next(cli for cli in full_config['clis'] if cli['runtime_id'] == 'github.copilot')
        for platform in copilot['platforms']:
            self.assertNotIn('egress_hosts', platform)

    def test_production_copilot_per_platform_packages(self):
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        copilot = next(cli for cli in full_config['clis'] if cli['runtime_id'] == 'github.copilot')
        self.assertEqual((copilot['protocol_id'], copilot['min_version'], copilot['npm_package'], copilot['vendor_evidence_kind']),
                         ('github.copilot.acp.v1', '1.0.104', '@github/copilot', 'npm-registry-signature'))
        rows = {(platform['os'], platform['arch']): platform for platform in copilot['platforms']}
        self.assertEqual(set(rows), {('linux', 'x86_64'), ('windows', 'x86_64')})
        self.assertEqual(rows[('linux', 'x86_64')]['npm_package'], '@github/copilot-linux-x64')
        self.assertEqual(rows[('windows', 'x86_64')]['npm_package'], '@github/copilot-win32-x64')
        self.assertEqual(rows[('linux', 'x86_64')]['npm_platform'], 'linux-x64')
        self.assertEqual(rows[('windows', 'x86_64')]['npm_platform'], 'win32-x64')

    def test_schema(self):
        previous = self.seed_current()
        self.script('wefton', 'echo \'{"front":"machine","hostProbe":[{"runtime":"test","status":"refused","candidate":true,"admitted":false,"reason":"runtime_schema_unreviewed","protocolCompatible":false,"protocolMismatch":["MARKER-SCHEMA-x"]}],"outcome":"candidate","exit":0}\'')
        self.assertEqual(self.invoke().returncode, 0)
        self.assertEqual((self.root / 'current').read_bytes(), previous)
        self.assertEqual(self.log()[0]['outcome'], 'schema_unreviewed')
        task = json.loads((self.root / 'out/dev-tasks/test-1.1.0.json').read_text())
        self.assertEqual(
            task,
            {'runtime_id': 'test', 'version': '1.1.0', 'outcome': 'schema_unreviewed',
             'reason': 'runtime_schema_unreviewed'},
        )
        self.assertNotIn('MARKER-SCHEMA-x', json.dumps(task))

    def test_smoke_retry_and_failure(self):
        self.script('smoke', f'sha256sum "$RUNTIME_BINARY" | cut -d " " -f 1 >> "{self.root}/hashes"; test -f "{self.root}/seen" && exit 0; touch "{self.root}/seen"; exit 1')
        self.assertEqual(self.invoke().returncode, 0)
        hashes = (self.root / 'hashes').read_text().splitlines()
        self.assertEqual(len(hashes), 2)
        self.assertEqual(hashes[0], hashes[1])
        old = (self.root / 'current').read_bytes()
        self.document()
        # Re-run from the floor to exercise a permanently failing candidate.
        previous = self.seed_current()
        self.script('smoke', 'exit 1')
        self.assertEqual(self.invoke().returncode, 0)
        self.assertEqual((self.root / 'current').read_bytes(), previous)
        self.assertEqual(self.log()[0]['outcome'], 'smoke_failed')
        (self.root / 'current').write_bytes(old)
        self.assertEqual(self.invoke().returncode, 0)
        self.assertEqual((self.root / 'current').read_bytes(), old)

    def test_evidence_and_yank(self):
        for kwargs, outcome in [({'bad_signature': True}, 'evidence_failed'), ({'bad_integrity': True}, 'evidence_failed'), ({'yank': True}, 'yanked')]:
            with self.subTest(outcome=outcome, kwargs=kwargs):
                previous = self.seed_current()
                self.fixture(**kwargs)
                self.assertEqual(self.invoke().returncode, 0)
                self.assertEqual((self.root / 'current').read_bytes(), previous)
                self.assertEqual(self.log()[0]['outcome'], outcome)

    def test_minimum_guard_and_key_hygiene(self):
        previous = self.seed_current()
        self.config['clis'][0]['min_version'] = '0.9.0'
        self.write_config()
        self.assertNotEqual(self.invoke().returncode, 0)
        self.assertEqual((self.root / 'current').read_bytes(), previous)
        (self.root / 'key').chmod(0o644)
        count = Quiet.requests
        p = self.invoke()
        self.assertNotEqual(p.returncode, 0)
        self.assertEqual(Quiet.requests, count)
        key = (self.root / 'key').read_bytes()
        self.assertNotIn(key, p.stdout + p.stderr + json.dumps(self.log()).encode())

    def test_floor_row_guard(self):
        altered = json.loads(json.dumps(self.floor))
        altered['clis'][0]['versions'] = []
        previous = self.seed_current(altered)
        self.assertNotEqual(self.invoke().returncode, 0)
        self.assertEqual((self.root / 'current').read_bytes(), previous)

    def test_config_setup_argv(self):
        self.config['clis'][0]['setup_cmd'] = [str(self.root / 'wefton')]
        self.write_config()
        index = self.args.index('--setup-cmd')
        del self.args[index:index + 2]
        self.assertEqual(self.invoke().returncode, 0)
        self.assertEqual(self.log()[0]['outcome'], 'signed')

    def test_extra_row_retained(self):
        extra = json.loads(json.dumps(self.floor))
        row = json.loads(json.dumps(extra['clis'][0]['versions'][0]))
        row['version'] = '1.0.1'
        extra['clis'][0]['versions'].append(row)
        self.seed_current(extra)
        self.assertEqual(self.invoke().returncode, 0)
        self.assertEqual(self.document()['clis'][0]['versions'][1], row)

    def test_no_evidence_and_setup_failure(self):
        meta = self.root / 'pkg/1.1.0-linux-x64'
        obj = json.loads(meta.read_text())
        obj['dist']['signatures'] = []
        meta.write_text(json.dumps(obj))
        previous = self.seed_current()
        self.assertEqual(self.invoke().returncode, 0)
        self.assertEqual(self.log()[0]['outcome'], 'no_evidence')
        self.assertEqual((self.root / 'current').read_bytes(), previous)
        self.fixture()
        self.config['clis'][0]['vendor_evidence_kind'] = 'none'
        self.write_config()
        self.assertEqual(self.invoke().returncode, 0)
        self.assertEqual(self.log()[0]['outcome'], 'no_evidence')
        self.assertEqual((self.root / 'current').read_bytes(), previous)
        self.config['clis'][0]['vendor_evidence_kind'] = 'npm-registry-signature'
        self.write_config()
        for body in ['exit 1', 'echo \'{"runtime":"test","reason":"runtime_schema_unreviewed"}\'; exit 3', 'echo invalid', 'echo \'{"runtime":"test","reason":"selected_launch_unverified"}\'']:
            self.script('wefton', body)
            self.assertEqual(self.invoke().returncode, 0)
            self.assertEqual(self.log()[0]['outcome'], 'setup_failed')
            self.assertEqual((self.root / 'current').read_bytes(), previous)

    def test_missing_setup_before_network_and_bool_schema(self):
        args = self.args[:]
        i = args.index('--setup-cmd')
        del args[i:i+2]
        count = Quiet.requests
        self.assertNotEqual(subprocess.run(args, capture_output=True).returncode, 0)
        self.assertEqual(Quiet.requests, count)
        floor = dict(self.floor, schema=True)
        (self.root / 'floor').write_text(json.dumps(floor))
        self.assertNotEqual(self.invoke().returncode, 0)
        self.assertEqual(Quiet.requests, count)

    def test_metadata_and_smoke_launch_errors(self):
        meta = self.root / 'pkg/1.1.0-linux-x64'
        meta.write_text('invalid')
        self.assertEqual(self.invoke().returncode, 0)
        self.assertEqual(self.log()[0]['outcome'], 'metadata_failed')
        self.fixture()
        self.assertEqual(self.invoke('--smoke-cmd', str(self.root / 'missing')).returncode, 0)
        self.assertEqual(self.log()[0]['outcome'], 'smoke_failed')

    def test_unsafe_archives(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location('pipeline', PIPE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        for name, kind in [('../escape', tarfile.REGTYPE), ('/absolute', tarfile.REGTYPE), ('link', tarfile.SYMTYPE), ('hardlink', tarfile.LNKTYPE)]:
            with self.subTest(name=name):
                data = io.BytesIO()
                with tarfile.open(fileobj=data, mode='w:gz') as tar:
                    info = tarfile.TarInfo(name)
                    info.type = kind
                    info.linkname = 'target' if kind != tarfile.REGTYPE else ''
                    tar.addfile(info)
                with self.assertRaises(ValueError):
                    module.extract(data.getvalue(), self.root)
        self.assertFalse((self.root.parent / 'escape').exists())

    def test_production_configuration_and_floor(self):
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        config = full_config['clis'][0]
        floor = json.loads((PIPE.parent / 'floor.json').read_text())
        self.assertEqual(set(floor), {'schema', 'issued_at', 'expires_at', 'clis', 'sequence', 'deny'})
        # Sequence 0: the follower's first real list is sequence 1, and
        # clients require strictly increasing sequences.
        self.assertEqual((floor['sequence'], floor['deny'], floor['expires_at']), (0, [], '9999-12-31T23:59:59Z'))
        self.assertEqual((floor['schema'], floor['issued_at']), (1, '2026-12-23T00:00:00Z'))
        by_id = {cli['runtime_id']: cli for cli in floor['clis']}
        expected = {'github.copilot': ['1.0.104', '1.0.129'],
                    'meta.muse': ['1.4.14-R7309.1', '1.4.28-R10562.1', '1.5.5-R11585.1'],
                    'google.agy': ['1.5.30', '1.6.7'], 'xai.grok': ['2.0.21', '2.0.31'],
                    'pi.pi': ['1.10.0', '1.12.0'], 'openai.codex': ['0.163.0', '0.180.0']}
        self.assertEqual(set(by_id), set(expected))
        for rid, versions in expected.items():
            self.assertEqual([(v['version'], v['admission']) for v in by_id[rid]['versions']],
                             [(v, 'signed') for v in versions])
            self.assertTrue(by_id[rid]['versions'][-1]['platforms'])
        for rid in ('xai.grok', 'pi.pi'):
            self.assertEqual(by_id[rid]['versions'][0]['platforms'], [])
        self.assertEqual(by_id['xai.grok']['min_version'], '2.0.21')
        self.assertEqual(by_id['pi.pi']['min_version'], '1.10.0')
        self.assertGreaterEqual(len(config['platforms']), 1)
        cli = floor['clis'][0]
        self.assertEqual((cli['runtime_id'], cli['protocol_id'], cli['min_version'], cli['npm_package'], cli['vendor_evidence_kind']), ('openai.codex', 'openai.codex.app-server.v2', '0.163.0', '@openai/codex', 'npm-registry-signature'))
        self.assertEqual([(v['version'], v['admission']) for v in cli['versions']], [('0.163.0', 'signed'), ('0.180.0', 'signed')])
        row = cli['versions'][0]
        self.assertEqual(len(row['platforms']), 2)
        platform = next(platform for platform in row['platforms'] if platform['os'] == 'linux')
        self.assertEqual((row['version'], row['admission']), ('0.163.0', 'signed'))
        self.assertEqual((platform['os'], platform['arch'], platform['npm_platform_version'], platform['package_root']), ('linux', 'x86_64', '0.163.0-linux-x64', 'package/vendor/x86_64-unknown-linux-musl'))
        self.assertEqual(platform['archive_sri'], 'sha512-uwRaOsrYogLQhcxAM/GoeWrw0QIWEMRo7c9gM8sKAviVkZQHlu9kRLJ5PkufbV+ABGjyZgIwiFdJ0LCJ0N6e8w==')
        self.assertEqual(platform['executable'], {'relpath': 'bin/codex', 'sha256': '399ff69c431c066e40de318fba45c2b07f45a76b19939d247ee4828fc70c4215'})
        expected = [('codex-code-mode-host', 'bin/codex-code-mode-host', '8724d73ec190536233ab4628d24a071bfbcf27e5124f08fe35129f26fe48b916', True), ('bwrap', 'codex-resources/bwrap', '77360cb751ccedc5971391444ac86a8a33c15b04d6b4a6fe45f5d25496e62c4c', True), ('rg', 'codex-path/rg', 'e62198eb19b136b88c330af83647b5a962cb99b6b1f066758568f12de1974849', False)]
        self.assertEqual([(h['name'], h['relpath'], h['sha256'], h['gates_nested_sandbox_off']) for h in platform['helpers']], expected)
        windows = next(platform for platform in row['platforms'] if platform['os'] == 'windows')
        self.assertEqual((windows['arch'], windows['npm_platform_version'], windows['package_root']), ('x86_64', '0.163.0-win32-x64', 'package/vendor/x86_64-pc-windows-msvc'))
        self.assertEqual(windows['archive_sri'], 'sha512-QQGQ/q9dCJ5C5jqhgFrwycpWG3szIyFNThMiKl6hYtu6N/eM3Qd7StesgnCFAfzVED8IkE3N3oH71szzcludqw==')
        self.assertEqual(windows['executable'], {'relpath': 'bin/codex.exe', 'sha256': '2692c8c7bb2cf8b0aefe638741fc90236f4b824c59578ce84994f9de58200993'})
        expected_windows = [('codex-code-mode-host', 'bin/codex-code-mode-host.exe', '07f3869f0849cd54b31cec1f86ec796f004501bd3a215135c1facc883a2b9988', True), ('rg', 'codex-path/rg.exe', '14231169855ec5205cf5a1b6f1db358ff4aed4247c86b69ce8aae647c77f6680', False)]
        self.assertEqual([(h['name'], h['relpath'], h['sha256'], h['gates_nested_sandbox_off']) for h in windows['helpers']], expected_windows)
        # Today's rows, measured from the vendors' own release places with
        # the pipeline's evidence checks (npm registry signatures verified,
        # tarballs SRI-matched, candidate probe plus smoke run).
        today = cli['versions'][1]
        self.assertEqual((today['version'], today['admission']), ('0.180.0', 'signed'))
        self.assertEqual(len(today['platforms']), 2)
        self.assertEqual(today['platforms'][1]['npm_platform_version'], '0.180.0-win32-x64')
        current = today['platforms'][0]
        self.assertEqual((current['os'], current['arch'], current['npm_platform_version'], current['package_root']), ('linux', 'x86_64', '0.180.0-linux-x64', 'package/vendor/x86_64-unknown-linux-musl'))
        self.assertEqual(current['archive_sri'], 'sha512-J4NDVus5omTCK+onN+a8KFUcXmP2ddc3FB/FPikrGQfIU5eJyMZ/5gu5bvp49+9pbbvx2YwO6VDMqmT+arcyQg==')
        self.assertEqual(current['executable'], {'relpath': 'bin/codex', 'sha256': '046cfe6da4cb02263537141873d63f8a7b457062aabc4a47d99a08c37ccec51b'})
        expected_current = [('codex-code-mode-host', 'bin/codex-code-mode-host', '9bfdaf2e6b076332cef23bc463e7546688400a5cb2ea9ccce45d31c0be907012', True), ('bwrap', 'codex-resources/bwrap', '91a245ea678a7ae642f383a22576c3c476d0d6d3e2321a553f3ed8d4d487ed74', True), ('rg', 'codex-path/rg', 'a60f4ad2206cb0234c077d9789231fd8a0f9895ff2e2dbbb3d2c944dc14b2613', False)]
        self.assertEqual([(h['name'], h['relpath'], h['sha256'], h['gates_nested_sandbox_off']) for h in current['helpers']], expected_current)
        muse_today = by_id['meta.muse']['versions'][1]
        self.assertEqual(len(muse_today['platforms']), 1)
        muse_linux = muse_today['platforms'][0]
        self.assertEqual((muse_linux['os'], muse_linux['arch']), ('linux', 'x86_64'))
        self.assertEqual(muse_linux['manifest_sha256'], '987080744b3928c3dd9b6ad1165632991b089c044609af7daec1efcd303d4202')
        self.assertEqual(muse_linux['manifest_url'], 'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.28-R10562.1&file=manifest.json')
        self.assertEqual(muse_linux['executable'], {'relpath': 'muse', 'sha256': '987080744b3928c3dd9b6ad1165632991b089c044609af7daec1efcd303d4202'})
        self.assertEqual(muse_linux['helpers'], [])
        self.assertEqual((config['runtime_id'], config['protocol_id'], config['min_version'], config['npm_package'], config['vendor_evidence_kind']), (cli['runtime_id'], cli['protocol_id'], cli['min_version'], cli['npm_package'], cli['vendor_evidence_kind']))
        self.assertEqual(config['npm_key'], 'MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEY6Ya7W++7aUPzvMTrezH6Ycx3c+HOKYCcNGybJZSCJq/fd7Qa8uuAKtdIkUQtQiEKERhAmE5lMMJhP8OkDOa2g==')
        self.assertEqual((config['platforms'][0]['os'], config['platforms'][0]['arch'], config['platforms'][0]['npm_platform']), ('linux', 'x86_64', 'linux-x64'))
        self.assertEqual(config['platforms'][0]['package_root'], platform['package_root'])
        self.assertEqual(config['platforms'][0]['executable']['relpath'], platform['executable']['relpath'])
        self.assertEqual(config['platforms'][0]['helpers'], [{k: v for k, v in h.items() if k != 'sha256'} for h in platform['helpers']])
        windows = [p for p in config['platforms'] if p['os'] == 'windows' and p['arch'] == 'x86_64']
        self.assertEqual(len(windows), 1)
        self.assertEqual(windows[0]['npm_platform'], 'win32-x64')
        self.assertEqual(windows[0]['executable']['relpath'], 'bin/codex.exe')
        muse_blocks = [c for c in full_config['clis'] if c['runtime_id'] == 'meta.muse']
        self.assertEqual(len(muse_blocks), 1)
        self.assertEqual(muse_blocks[0]['vendor_evidence_kind'], 'meta-manifest-sha256')
        self.assertEqual(muse_blocks[0]['protocol_id'], 'meta.muse.one-shot.v1')
        self.assertTrue(any(p['os'] == 'windows' and p['arch'] == 'x86_64' for p in muse_blocks[0]['platforms']))

    def test_sequence_expiry_and_deny_carry(self):
        result = self.invoke('--expiry-days', '7', '--deny', 'test@1.0.2')
        self.assertEqual(result.returncode, 0, result.stderr)
        doc = self.document()
        self.assertEqual(doc['sequence'], 1)
        self.assertEqual(doc['deny'], [{'runtime_id': 'test', 'version': '1.0.2'}])
        issued = datetime.datetime.strptime(doc['issued_at'], '%Y-%m-%dT%H:%M:%SZ')
        expires = datetime.datetime.strptime(doc['expires_at'], '%Y-%m-%dT%H:%M:%SZ')
        self.assertEqual(expires - issued, datetime.timedelta(days=7))
        self.assertEqual(expires.strftime('%Y-%m-%dT%H:%M:%SZ'), doc['expires_at'])
        second_hash = 'a' * 64
        result = self.invoke('--deny', 'test@1.0.3#' + second_hash)
        self.assertEqual(result.returncode, 0, result.stderr)
        doc = self.document()
        self.assertEqual(doc['sequence'], 2)
        self.assertEqual(doc['deny'], [{'runtime_id': 'test', 'version': '1.0.2'}, {'runtime_id': 'test', 'version': '1.0.3', 'executable_sha256': second_hash}])
        issued = datetime.datetime.strptime(doc['issued_at'], '%Y-%m-%dT%H:%M:%SZ')
        expires = datetime.datetime.strptime(doc['expires_at'], '%Y-%m-%dT%H:%M:%SZ')
        self.assertEqual(expires - issued, datetime.timedelta(days=30))

    def test_floor_deny_preserves_rows_and_invalid_selectors_fail(self):
        for deny in ('test@1.0.0', 'test#' + '0' * 64, 'test@1.0.0#' + '0' * 64):
            with self.subTest(deny=deny):
                self.seed_current()
                result = self.invoke('--deny', deny)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(self.document()['clis'][0]['versions'][0], self.floor['clis'][0]['versions'][0])
                self.assertEqual(len(self.document()['deny']), 1)
        previous = self.seed_current()
        for deny in ('test', 'test#' + 'A' * 64):
            with self.subTest(deny=deny):
                self.assertNotEqual(self.invoke('--deny', deny).returncode, 0)
                self.assertEqual((self.root / 'current').read_bytes(), previous)

    def test_sequence_overflow_refused(self):
        for seq in (2**64 - 1, True, -1):
            previous = self.seed_current(dict(self.floor, sequence=seq))
            self.assertNotEqual(self.invoke().returncode, 0)
            self.assertEqual((self.root / 'current').read_bytes(), previous)

    def test_existing_floor_deny_is_preserved(self):
        self.seed_current(dict(self.floor, deny=[{'runtime_id': 'test', 'version': '1.0.0'}]))
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.document()['deny'], [{'runtime_id': 'test', 'version': '1.0.0'}])

    def test_standby_key_and_rotation(self):
        self.assertEqual(self.invoke().returncode, 0)
        old = (self.root / 'current').read_bytes()
        cmd('openssl', 'genpkey', '-algorithm', 'ED25519', '-out', str(self.root / 'key2'))
        (self.root / 'key2').chmod(0o600)
        der = cmd('openssl', 'pkey', '-in', str(self.root / 'key2'), '-pubout', '-outform', 'DER').stdout
        (self.root / 'pub2').write_text(base64.b64encode(der[-32:]).decode())
        failed = self.invoke('--key', str(self.root / 'key2'), '--pubkey-file', str(self.root / 'pub'), '--key-id', 'wefton-cli-list-2', '--deny', 'test@1.0.2')
        self.assertNotEqual(failed.returncode, 0)
        self.assertEqual((self.root / 'current').read_bytes(), old)
        result = self.invoke('--key', str(self.root / 'key2'), '--pubkey-file', str(self.root / 'pub2'), '--current-pubkey-file', str(self.root / 'pub'), '--key-id', 'wefton-cli-list-2', '--deny', 'test@1.0.2')
        self.assertEqual(result.returncode, 0, result.stderr)
        envelope = json.loads((self.root / 'current').read_bytes())
        self.assertEqual(envelope['key_id'], 'wefton-cli-list-2')
        payload = base64.b64decode(envelope['payload'])
        (self.root / 'payload').write_bytes(payload)
        (self.root / 'sig').write_bytes(base64.b64decode(envelope['signature']))
        cmd('openssl', 'pkey', '-in', str(self.root / 'key2'), '-pubout', '-out', str(self.root / 'pub2.pem'))
        cmd('openssl', 'pkeyutl', '-verify', '-pubin', '-inkey', str(self.root / 'pub2.pem'), '-rawin', '-in', str(self.root / 'payload'), '-sigfile', str(self.root / 'sig'))
        self.assertEqual(json.loads(payload)['sequence'], 2)
        self.assertNotEqual((self.root / 'current').read_bytes(), old)
        result = self.invoke('--key', str(self.root / 'key2'), '--pubkey-file', str(self.root / 'pub2'), '--key-id', 'wefton-cli-list-2', '--deny', 'test@1.0.4')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(base64.b64decode(json.loads((self.root / 'current').read_bytes())['payload']))['sequence'], 3)

    def test_linux_signs_when_meta_and_windows_fail(self):
        self.seed_current()
        windows = {'os': 'windows', 'arch': 'x86_64', 'package_root': 'package/vendor', 'executable': {'relpath': 'bin/app'}, 'helpers': []}
        self.config['clis'][0]['platforms'] = [windows, self.config['clis'][0]['platforms'][0]]
        self.config['clis'].append({'runtime_id': 'meta.test', 'protocol_id': 'meta.v1', 'min_version': '1.0.0', 'vendor_evidence_kind': 'meta-manifest-sha256', 'platforms': [{'os': 'windows', 'arch': 'x86_64'}]})
        self.write_config()
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        doc = self.document()
        self.assertEqual(doc['sequence'], 1)
        ids = [cli['runtime_id'] for cli in doc['clis']]
        self.assertNotIn('meta.test', ids)
        self.assertTrue(all(cli['versions'] for cli in doc['clis']))
        cli = next(cli for cli in doc['clis'] if cli['runtime_id'] == 'test')
        version = next(v for v in cli['versions'] if v['version'] == '1.1.0')
        self.assertEqual([(row['os'], row['arch']) for row in version['platforms']], [('linux', 'x86_64')])
        outcomes = {(o['runtime_id'], o.get('os'), o['outcome']) for o in self.log()}
        self.assertIn(('test', 'windows', 'platform_failed'), outcomes)
        self.assertIn(('test', 'linux', 'signed'), outcomes)
        self.assertIn(('meta.test', None, 'metadata_failed'), outcomes)

    def test_publishes_configured_hosts_for_the_signed_windows_row(self):
        endpoints = ['api.example.org', 'login.example.org']
        rows = self.config['clis'][0]['platforms']
        rows.append(dict(rows[0], os='windows', npm_platform='win32-x64', egress_hosts=endpoints))
        self.write_config()
        self.fixture(npm_platform='win32-x64')
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        doc = self.document()
        version = next(row for row in doc['clis'][0]['versions'] if row['version'] == '1.1.0')
        windows = next(row for row in version['platforms'] if row['os'] == 'windows')
        linux = next(row for row in version['platforms'] if row['os'] == 'linux')
        self.assertEqual(windows.get('egress_hosts'), endpoints)
        self.assertEqual(windows['executable']['sha256'], hashlib.sha256(b'app').hexdigest())
        self.assertNotIn('egress_hosts', linux)

    def test_publishes_signed_fallback_models(self):
        platform = self.config['clis'][0]['platforms'][0]
        platform['fallback_models'] = {'default': 'fixture-default', 'ids': ['fixture-default', 'fixture-other']}
        self.write_config()
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        doc = self.document()
        version = next(row for row in doc['clis'][0]['versions'] if row['version'] == '1.1.0')
        self.assertEqual(version['platforms'][0]['fallback_models'], platform['fallback_models'])

    def test_resigns_existing_non_floor_row_with_fallback_models(self):
        self.assertEqual(self.invoke().returncode, 0)
        before = self.document()
        platform = self.config['clis'][0]['platforms'][0]
        platform['fallback_models'] = {'default': 'fixture-default', 'ids': ['fixture-default']}
        self.write_config()
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        after = self.document()
        self.assertGreater(after['sequence'], before['sequence'])
        row = next(row for row in after['clis'][0]['versions'] if row['version'] == '1.1.0')
        self.assertEqual(row['platforms'][0]['fallback_models'], platform['fallback_models'])

    def test_refuses_invalid_fallback_models_without_publication(self):
        before = self.seed_current()
        platform = self.config['clis'][0]['platforms'][0]
        for models in [
            {'default': 'missing', 'ids': ['fixture']},
            {'default': 'fixture', 'ids': ['fixture', 'fixture']},
            {'default': 'fixture', 'ids': []},
            {'default': 'fixture', 'ids': ['fixture\n']},
        ]:
            with self.subTest(models=models):
                platform['fallback_models'] = models
                self.write_config()
                result = self.invoke()
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertEqual((self.root / 'current').read_bytes(), before)

    def test_refuses_invalid_endpoint_configuration_without_publication(self):
        before = self.seed_current()
        linux = self.config['clis'][0]['platforms'][0]
        for os_name, hosts in [
            ('linux', ['api.example.org']), ('windows', []), ('windows', ['127.0.0.1']),
            ('windows', ['api.example.org', 'api.example.org']), ('windows', ['*.example.org']),
            ('windows', ['login.example.org', 'api.example.org']),
            ('windows', ['api.example.org\n']),
        ]:
            with self.subTest(os_name=os_name, hosts=hosts):
                self.config['clis'][0]['platforms'] = [dict(linux, os=os_name, egress_hosts=hosts)]
                self.write_config()
                result = self.invoke()
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn(b'invalid configured egress host set', result.stderr)
                self.assertEqual((self.root / 'current').read_bytes(), before)

    def test_dry_run(self):
        p = self.invoke('--dry-run')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn(b'signed', p.stdout)
        self.assertFalse((self.root / 'current').exists())

    def test_linux_rows_sign_through_the_candidate_probe(self):
        # The fixture harness asserts CANDIDATE_PROBE=1 (exit 9 otherwise) and
        # answers the candidate verdict: reaching `signed` through it proves
        # the Linux probe path runs the candidate probe.
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('package'), o['outcome']) for o in self.log()], [('pkg', 'signed')])
        row = self.document()['clis'][0]['versions'][-1]['platforms'][0]
        self.assertEqual(row['executable']['sha256'], hashlib.sha256(b'app').hexdigest())

    def test_linux_probe_requires_the_candidate_verdict(self):
        # An old-style local_verified answer without the candidate marker is refused.
        self.script('wefton', 'echo \'{"runtimes":[{"runtime_id":"test","admission":"local_verified","protocolCompatible":true}]}\'')
        previous = self.seed_current()
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(self.log()[0]['outcome'], 'setup_failed')
        self.assertEqual((self.root / 'current').read_bytes(), previous)
        # A candidate verdict carrying a refusal reason is refused too.
        self.script('wefton', 'echo \'{"hostProbe":[{"runtime":"test","candidate":true,"admitted":false,"reason":"selected_launch_unverified","protocolCompatible":true}]}\'')
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(self.log()[0]['outcome'], 'setup_failed')
        self.assertEqual((self.root / 'current').read_bytes(), previous)

    def test_probe_missing_fields_refused_with_a_named_error(self):
        # A candidate row missing any required field is refused
        # with the named setup_failed outcome, never signed.
        base = {'runtime': 'test', 'status': 'candidate', 'candidate': True,
                'admitted': False, 'version': '1.1.0', 'protocolId': 'test.v1',
                'protocolCompatible': True}
        for missing in ('status', 'candidate', 'admitted', 'version', 'protocolId',
                        'protocolCompatible', 'runtime'):
            with self.subTest(missing=missing):
                previous = self.seed_current()
                row = {k: v for k, v in base.items() if k != missing}
                self.script('wefton', "echo '%s'" % json.dumps({'hostProbe': [row]}))
                p = self.invoke()
                self.assertEqual(p.returncode, 0, p.stderr)
                self.assertEqual(self.log()[0]['outcome'], 'setup_failed')
                self.assertEqual((self.root / 'current').read_bytes(), previous)

    def test_probe_unknown_verdict_refused_with_a_named_error(self):
        # Unknown verdict shapes (old-style admission rows,
        # unknown status, bare objects) are refused, never signed.
        cases = [
            '{"runtimes":[{"runtime_id":"test","admission":"local_verified","protocolCompatible":true}]}',
            json.dumps({'hostProbe': [{'runtime': 'test', 'status': 'probed',
                                       'candidate': True, 'admitted': False,
                                       'version': '1.1.0', 'protocolId': 'test.v1',
                                       'protocolCompatible': True}]}),
            json.dumps({'hostProbe': [{'runtime': 'test', 'status': 'mystery',
                                       'candidate': True, 'admitted': False,
                                       'version': '1.1.0', 'protocolId': 'test.v1',
                                       'protocolCompatible': True}]}),
            '{"runtime":"test","reason":"selected_launch_unverified"}',
        ]
        for body in cases:
            with self.subTest(body=body):
                previous = self.seed_current()
                self.script('wefton', "echo '%s'" % body)
                p = self.invoke()
                self.assertEqual(p.returncode, 0, p.stderr)
                self.assertEqual(self.log()[0]['outcome'], 'setup_failed')
                self.assertEqual((self.root / 'current').read_bytes(), previous)

    def test_probe_verdict_reason_mismatch_refused_with_a_named_error(self):
        # A verdict disagreeing with its reason (candidate success
        # carrying a reason, admitted true, wrong version/protocol, refused
        # without a reason) is refused, never signed. Includes the
        # repro: candidate true, admitted true, different protocolId.
        good = {'runtime': 'test', 'status': 'candidate', 'candidate': True,
                'admitted': False, 'version': '1.1.0', 'protocolId': 'test.v1',
                'protocolCompatible': True}
        cases = [
            dict(good, reason='selected_launch_unverified'),
            dict(good, admitted=True),
            dict(good, admitted=True, protocolId='other.protocol.v9'),
            dict(good, version='9.9.9'),
            dict(good, protocolId='other.protocol.v9'),
            dict(good, runtime='other.runtime'),
            dict(good, protocolCompatible=False),
            {'runtime': 'test', 'status': 'refused', 'candidate': True,
             'admitted': False, 'protocolCompatible': False},
        ]
        for row in cases:
            with self.subTest(row=row):
                previous = self.seed_current()
                self.script('wefton', "echo '%s'" % json.dumps({'hostProbe': [row]}))
                p = self.invoke()
                self.assertEqual(p.returncode, 0, p.stderr)
                self.assertEqual(self.log()[0]['outcome'], 'setup_failed')
                self.assertEqual((self.root / 'current').read_bytes(), previous)

    def test_probe_extra_rows_refused_with_a_named_error(self):
        # More than one probe row is refused, even when each row
        # alone would pass.
        good = {'runtime': 'test', 'status': 'candidate', 'candidate': True,
                'admitted': False, 'version': '1.1.0', 'protocolId': 'test.v1',
                'protocolCompatible': True}
        for rows in ([good, dict(good)], [], [{'runtime': 'test'}]):
            with self.subTest(rows=rows):
                previous = self.seed_current()
                self.script('wefton', "echo '%s'" % json.dumps({'hostProbe': rows}))
                p = self.invoke()
                self.assertEqual(p.returncode, 0, p.stderr)
                self.assertEqual(self.log()[0]['outcome'], 'setup_failed')
                self.assertEqual((self.root / 'current').read_bytes(), previous)

    def test_pin_signs_the_pinned_version_instead_of_latest(self):
        self.fixture(version='1.0.5', tarball='pinned.tgz')
        self.fixture(version='1.1.0')
        self.script('wefton', 'ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = test && test "$RUNTIME_VERSION" = 1.0.5 && test -f "$RUNTIME_BINARY" && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" && test -f "$VENDOR_EVIDENCE_DIR/vendor.json" && test "$CANDIDATE_PROBE" = 1 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"test","status":"candidate","candidate":true,"admitted":false,"version":"1.0.5","protocolId":"test.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'')
        self.script('smoke', 'test "$RUNTIME_VERSION" = 1.0.5')
        p = self.invoke('--pin', 'test=1.0.5')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o['version'], o['outcome']) for o in self.log()], [('1.0.5', 'signed')])
        versions = [v['version'] for v in self.document()['clis'][0]['versions']]
        self.assertIn('1.0.5', versions)
        self.assertNotIn('1.1.0', versions)

    def test_pin_denied_by_final_policy_is_revoked_not_signed(self):
        self.fixture(version='1.0.5', tarball='pinned.tgz')
        self.fixture(version='1.1.0')
        self.script('wefton', 'ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = test && test "$RUNTIME_VERSION" = 1.0.5 && test -f "$RUNTIME_BINARY" && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" && test -f "$VENDOR_EVIDENCE_DIR/vendor.json" && test "$CANDIDATE_PROBE" = 1 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"test","status":"candidate","candidate":true,"admitted":false,"version":"1.0.5","protocolId":"test.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'')
        self.script('smoke', 'test "$RUNTIME_VERSION" = 1.0.5')
        p = self.invoke('--pin', 'test=1.0.5', '--deny', 'test@1.0.5')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o['version'], o['outcome']) for o in self.log()], [('1.0.5', 'revoked')])
        doc = self.document()
        self.assertIn({'runtime_id': 'test', 'version': '1.0.5'}, doc['deny'])
        versions = [v['version'] for v in doc['clis'][0]['versions']]
        self.assertNotIn('1.0.5', versions)

    def test_pin_below_the_minimum_signs_nothing(self):
        p = self.invoke('--pin', 'test=0.9.0')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(self.log(), [])
        self.assertFalse((self.root / 'current').exists())

    def test_pin_rejects_bad_input_before_network(self):
        count = Quiet.requests
        for pin in ('test', '=1.0.5', 'test=', 'test=banana', 'nope=1.0.5'):
            with self.subTest(pin=pin):
                p = self.invoke('--pin', pin)
                self.assertNotEqual(p.returncode, 0, pin)
                self.assertIn(b'pipeline refused', p.stderr)
        self.assertEqual(Quiet.requests, count)
        self.assertFalse((self.root / 'current').exists())

    def test_pin_unknown_runtime_refusal_is_sanitized_and_bilingual(self):
        # A refusal never echoes raw pin input: an unknown pin ID
        # carrying a newline and a marker reaches neither stdout nor stderr,
        # and the refusal carries a stable code with EN + zh-TW text.
        count = Quiet.requests
        marker = 'evil\nMARKER-LEAKED'
        p = self.invoke('--pin', marker + '=1.0.5')
        self.assertNotEqual(p.returncode, 0)
        self.assertNotIn(b'MARKER-LEAKED', p.stdout + p.stderr)
        self.assertEqual(len(p.stderr.decode().strip().splitlines()), 1, p.stderr)
        self.assertIn(b'pin_unknown_runtime', p.stderr)
        self.assertIn('未知', p.stderr.decode())
        self.assertEqual(Quiet.requests, count)
        self.assertFalse((self.root / 'current').exists())

    def test_probe_protocol_mismatch_is_refused(self):
        # A candidate verdict whose fields disagree (protocol
        # compatible yet carrying a protocol mismatch) is refused, not signed.
        good = {'runtime': 'test', 'status': 'candidate', 'candidate': True,
                'admitted': False, 'version': '1.1.0', 'protocolId': 'test.v1',
                'protocolCompatible': True, 'protocolMismatch': ['schema-x']}
        previous = self.seed_current()
        self.script('wefton', "echo '%s'" % json.dumps({'hostProbe': [good]}))
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(self.log()[0]['outcome'], 'setup_failed')
        self.assertEqual((self.root / 'current').read_bytes(), previous)

    def test_pin_signs_without_consulting_latest(self):
        # A valid pinned package signs even when the latest metadata is
        # missing: the pin is selected before latest is consulted.
        self.fixture(version='1.0.5', tarball='pinned.tgz')
        self.fixture(version='1.1.0')
        (self.root / 'pkg' / 'latest').write_text('{}')
        self.script('wefton', 'ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = test && test "$RUNTIME_VERSION" = 1.0.5 && test -f "$RUNTIME_BINARY" && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" && test -f "$VENDOR_EVIDENCE_DIR/vendor.json" && test "$CANDIDATE_PROBE" = 1 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"test","status":"candidate","candidate":true,"admitted":false,"version":"1.0.5","protocolId":"test.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'')
        self.script('smoke', 'test "$RUNTIME_VERSION" = 1.0.5')
        p = self.invoke('--pin', 'test=1.0.5')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o['version'], o['outcome']) for o in self.log()], [('1.0.5', 'signed')])
        versions = [v['version'] for v in self.document()['clis'][0]['versions']]
        self.assertIn('1.0.5', versions)
        self.assertNotIn('1.1.0', versions)

    def test_setup_probe_invokes_the_candidate_flag_through_the_adapter(self):
        # The pipeline runs the configured setup command through the adapter,
        # which appends the product's candidate-probe selection: this is the
        # pipeline-to-product path, with no coordinator update in between.
        self.script('wefton', 'echo "$@" > "%s/argv"; ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = test && test "$RUNTIME_VERSION" = 1.1.0 && test -f "$RUNTIME_BINARY" && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" && test "$CANDIDATE_PROBE" = 1 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"test","status":"candidate","candidate":true,"admitted":false,"version":"1.1.0","protocolId":"test.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'' % self.root)
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(self.log()[0]['outcome'], 'signed')
        argv = (self.root / 'argv').read_text()
        for flag in ('--candidate-probe', '--runtime', '--runtime-binary', '--runtime-list-file', '--vendor-evidence'):
            self.assertIn(flag, argv, argv)

    def test_candidate_probe_adapter_runs_the_product_command(self):
        adapter = PIPE.parent / 'candidate_probe.py'
        self.script('stub', 'echo "$@" > "%s/stub_argv"' % self.root)
        env = os.environ.copy()
        env.update(RUNTIME_ID='test', RUNTIME_BINARY='/tmp/bin', SETUP_DATA_DIR='/tmp/data')
        p = subprocess.run(['python3', str(adapter), str(self.root / 'stub')],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn('--candidate-probe --runtime test --runtime-binary /tmp/bin --data-dir /tmp/data',
                      (self.root / 'stub_argv').read_text())
        p = subprocess.run(['python3', str(adapter)],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.assertEqual(p.returncode, 2)
        env = os.environ.copy()
        env.pop('RUNTIME_ID', None)
        p = subprocess.run(['python3', str(adapter), 'true'],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        self.assertEqual(p.returncode, 2)

    def serve_https(self, files):
        # Loopback HTTPS with a throwaway CA: meta-manifest artifact URLs must
        # be https, so entry tests that download one need a trusted server.
        import ssl
        tls = self.root / 'tls'
        tls.mkdir()
        for name, data in files.items():
            (tls / name).write_bytes(data)
        cmd('openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-keyout', str(tls / 'ca.key'),
            '-out', str(tls / 'ca.pem'), '-days', '2', '-nodes', '-subj', '/CN=wefton-test-ca')
        cmd('openssl', 'req', '-newkey', 'rsa:2048', '-keyout', str(tls / 'srv.key'),
            '-out', str(tls / 'srv.csr'), '-nodes', '-subj', '/CN=127.0.0.1',
            '-addext', 'subjectAltName=IP:127.0.0.1')
        (tls / 'ext.cnf').write_text('subjectAltName=IP:127.0.0.1\n')
        cmd('openssl', 'x509', '-req', '-in', str(tls / 'srv.csr'), '-CA', str(tls / 'ca.pem'),
            '-CAkey', str(tls / 'ca.key'), '-CAcreateserial', '-out', str(tls / 'srv.pem'),
            '-days', '2', '-extfile', str(tls / 'ext.cnf'))
        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(tls)))
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(str(tls / 'srv.pem'), str(tls / 'srv.key'))
        server.socket = context.wrap_socket(server.socket, server_side=True)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()

        def stop():
            server.shutdown()
            server.server_close()
            thread.join()

        self.addCleanup(stop)
        return 'https://127.0.0.1:%s' % server.server_port, tls / 'ca.pem', tls

    def invoke_with_ca(self, ca_pem, *extra):
        env = os.environ.copy()
        env['WEFTON_RUNTIME_LIST_URL'] = 'must-be-removed'
        env['SSL_CERT_FILE'] = str(ca_pem)
        return subprocess.run(self.args + list(extra), stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)

    def test_linux_meta_row_signs_through_the_candidate_probe(self):
        # A Linux meta-manifest row runs the product candidate probe (plus
        # smoke) before it can sign; a non-candidate verdict is refused.
        exe = b'muse-linux-exe-bytes'
        sha = hashlib.sha256(exe).hexdigest()
        base, ca, tls = self.serve_https_strict({'muse-exe': exe})
        manifest = {'version': '1.4.28', 'artifacts': {'x86_linux': {'version': '1.4.28', 'url': base + '/muse-exe', 'sha256': sha}}}
        (tls / 'manifest.json').write_text(json.dumps(manifest))
        self.config['clis'] = [{'runtime_id': 'meta.muse', 'protocol_id': 'meta.muse.one-shot.v1', 'min_version': '1.0.0', 'vendor_evidence_kind': 'meta-manifest-sha256', 'manifest_url': base + '/manifest.json', 'platforms': [{'os': 'linux', 'arch': 'x86_64', 'manifest_artifact': 'x86_linux', 'executable': {'relpath': 'muse'}, 'helpers': []}]}]
        self.write_config()
        self.script('wefton', 'echo "$@" > "%s/argv"; ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = meta.muse && test "$RUNTIME_VERSION" = 1.4.28 && test -f "$RUNTIME_BINARY" && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" && test -f "$VENDOR_EVIDENCE_DIR/vendor.json" && test "$CANDIDATE_PROBE" = 1 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"meta.muse","status":"candidate","candidate":true,"admitted":false,"version":"1.4.28","protocolId":"meta.muse.one-shot.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'' % self.root)
        self.script('smoke', 'test "$RUNTIME_ID" = meta.muse && test "$RUNTIME_VERSION" = 1.4.28')
        p = self.invoke_with_ca(ca)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log()], [('linux', 'signed')])
        doc = self.document()
        muse = next(c for c in doc['clis'] if c['runtime_id'] == 'meta.muse')
        row = next(v for v in muse['versions'] if v['version'] == '1.4.28')['platforms'][0]
        self.assertEqual(row['executable']['sha256'], sha)
        self.assertIn('--candidate-probe', (self.root / 'argv').read_text())
        # A non-candidate verdict for a new version is refused, not signed.
        manifest['version'] = '1.4.29'
        manifest['artifacts']['x86_linux']['version'] = '1.4.29'
        (tls / 'manifest.json').write_text(json.dumps(manifest))
        self.script('wefton', 'echo \'{"runtimes":[{"runtime_id":"meta.muse","admission":"local_verified","protocolCompatible":true}]}\'')
        p = self.invoke_with_ca(ca)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('version'), o['outcome']) for o in self.log()], [('1.4.29', 'setup_failed')])
        muse = next(c for c in self.document()['clis'] if c['runtime_id'] == 'meta.muse')
        self.assertNotIn('1.4.29', [v['version'] for v in muse['versions']])

    def test_meta_linux_row_requires_a_setup_command(self):
        # Linux meta rows probe, so a meta block with a Linux platform needs a
        # setup command before any network access, like npm blocks do.
        self.config['clis'] = [{'runtime_id': 'meta.muse', 'protocol_id': 'meta.muse.one-shot.v1', 'min_version': '1.0.0', 'vendor_evidence_kind': 'meta-manifest-sha256', 'manifest_url': self.url + '/manifest.json', 'platforms': [{'os': 'linux', 'arch': 'x86_64', 'manifest_artifact': 'x86_linux', 'executable': {'relpath': 'muse'}, 'helpers': []}]}]
        self.write_config()
        args = self.args[:]
        i = args.index('--setup-cmd')
        del args[i:i + 2]
        count = Quiet.requests
        p = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.assertNotEqual(p.returncode, 0)
        self.assertIn(b'setup command is required', p.stderr)
        self.assertEqual(Quiet.requests, count)

    def run_production_codex(self, version='0.164.0'):
        # The production codex block and floor through the pipeline entry.
        # Only the signing transport is redirected: the registry answers
        # locally and the test key signs, while every configured value under
        # test (package roots, relpaths, minimums, floor rows) stays verbatim.
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        codex = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'openai.codex')))
        codex['npm_key'] = self.npmkey
        self.config['clis'] = [codex]
        self.write_config()
        for platform, npm_platform, tarball in [(p, p['npm_platform'], 'codex-%s.tgz' % p['os']) for p in codex['platforms']]:
            files = [(platform['package_root'] + '/' + platform['executable']['relpath'], ('codex-' + platform['os']).encode())]
            for helper in platform['helpers']:
                files.append((platform['package_root'] + '/' + helper['relpath'], ('codex-' + helper['name']).encode()))
            self.fixture(npm_platform=npm_platform, package='@openai/codex', tarball=tarball, files=files, version=version)
        self.script('wefton', 'ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = openai.codex && test "$RUNTIME_VERSION" = %s && test -f "$RUNTIME_BINARY" && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" && test -f "$VENDOR_EVIDENCE_DIR/vendor.json" && test "$CANDIDATE_PROBE" = 1 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"openai.codex","status":"candidate","candidate":true,"admitted":false,"version":"%s","protocolId":"openai.codex.app-server.v2","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'' % (version, version))
        self.script('smoke', 'test "$RUNTIME_ID" = openai.codex && test "$RUNTIME_VERSION" = %s' % version)
        floor_index = self.args.index('--floor')
        self.args[floor_index + 1] = str(PIPE.parent / 'floor.json')
        return self.invoke()

    def test_production_codex_config_signs_through_the_entry(self):
        # The production codex values (Windows package root, relpaths,
        # minimum) flow through the entry into signed rows: with the old
        # Windows package root the Windows evidence misses its files.
        p = self.run_production_codex()
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(sorted((o['os'], o['outcome']) for o in self.log()),
                         [('linux', 'signed'), ('windows', 'signed')])
        doc = self.document()
        codex = next(c for c in doc['clis'] if c['runtime_id'] == 'openai.codex')
        rows = {platform['os']: platform for platform in next(v for v in codex['versions'] if v['version'] == '0.164.0')['platforms']}
        self.assertEqual(rows['linux']['package_root'], 'package/vendor/x86_64-unknown-linux-musl')
        self.assertEqual(rows['windows']['package_root'], 'package/vendor/x86_64-pc-windows-msvc')
        self.assertEqual(rows['linux']['executable']['sha256'], hashlib.sha256(b'codex-linux').hexdigest())
        self.assertEqual(rows['windows']['executable']['sha256'], hashlib.sha256(b'codex-windows').hexdigest())

    def test_production_floor_rows_are_retained_through_the_entry(self):
        # The production floor loads through the entry and its rows (notably
        # the Windows 0.163.0 row the failure fix added) are retained verbatim in
        # the signed output.
        p = self.run_production_codex()
        self.assertEqual(p.returncode, 0, p.stderr)
        doc = self.document()
        codex = next(c for c in doc['clis'] if c['runtime_id'] == 'openai.codex')
        kept = next(v for v in codex['versions'] if v['version'] == '0.163.0')['platforms']
        rows = {(platform['os'], platform['arch']): platform for platform in kept}
        self.assertIn(('windows', 'x86_64'), rows)
        self.assertEqual(rows[('linux', 'x86_64')]['executable']['sha256'],
                         '399ff69c431c066e40de318fba45c2b07f45a76b19939d247ee4828fc70c4215')
        self.assertEqual(rows[('windows', 'x86_64')]['executable']['sha256'],
                         '2692c8c7bb2cf8b0aefe638741fc90236f4b824c59578ce84994f9de58200993')
        self.assertEqual(rows[('windows', 'x86_64')]['package_root'], 'package/vendor/x86_64-pc-windows-msvc')

    def test_production_muse_release_manifest_reads_through_the_entry(self):
        # The production Muse URL is the release-manifest form the pipeline
        # reads (not the channel pointer), and a manifest of that form signs
        # the production Windows platform through the entry. The production
        # host is unreachable from the test seat, so the entry leg serves the
        # same form locally; the exact production URL is pinned directly.
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        muse = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'meta.muse')))
        self.assertEqual(muse['manifest_url'], 'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.28-R10562.1&file=manifest.json')
        # This tests the pinned release-manifest form, not the channel
        # pointer; the observed two-look path is covered elsewhere.
        muse.pop('latest_url', None)
        exe = b'muse-windows-exe-bytes'
        sha = hashlib.sha256(exe).hexdigest()
        base, ca, tls = self.serve_https_strict({'muse.exe': exe})
        manifest = {'version': '1.4.28-R10562.1', 'artifacts': {'x86_windows': {'version': '1.4.28-R10562.1', 'url': base + '/muse.exe', 'sha256': sha}}}
        (tls / 'manifest.json').write_text(json.dumps(manifest))
        muse['manifest_url'] = base + '/manifest.json?channel=muse&version=1.4.28-R10562.1&file=manifest.json'
        muse['platforms'] = [p for p in muse['platforms'] if p['os'] == 'windows' and p['arch'] == 'x86_64']
        self.assertEqual(len(muse['platforms']), 1)
        self.config['clis'] = [muse]
        self.write_config()
        p = self.invoke_with_ca(ca)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log()], [('windows', 'signed')])
        doc = self.document()
        signed = next(c for c in doc['clis'] if c['runtime_id'] == 'meta.muse')
        row = next(v for v in signed['versions'] if v['version'] == '1.4.28-R10562.1')['platforms'][0]
        self.assertEqual(row['executable'], {'relpath': 'bin/muse.exe', 'sha256': sha})
        self.assertEqual(row['manifest_sha256'], sha)


    def test_meta_version_mismatch_refused(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location('pipeline_mod', PIPE)
        mod = importlib.util.module_from_spec(spec); spec.loader.exec_module(mod)
        exe = b'muse-exe-bytes'
        sha = hashlib.sha256(exe).hexdigest()
        manifest = {'version': '9.0.0', 'artifacts': {'x86_windows': {'version': '9.0.0', 'url': 'https://example.invalid/muse.exe', 'sha256': sha}}}
        (self.root / 'muse.exe').write_bytes(exe)
        orig = mod.fetch
        mod.fetch = lambda url: json.dumps(manifest).encode() if 'manifest' in url else exe
        try:
            cfg = {'vendor_evidence_kind': 'meta-manifest-sha256', 'manifest_url': self.url + '/manifest.json', 'runtime_id': 'meta.muse'}
            platform = {'os': 'windows', 'arch': 'x86_64', 'manifest_artifact': 'x86_windows', 'executable': {'relpath': 'bin/muse.exe'}, 'helpers': []}
            status, row = mod.candidate_meta(cfg, platform, '1.4.25', None, self.root)
            self.assertEqual(status, 'evidence_failed')
            self.assertIsNone(row)
            manifest['artifacts']['x86_windows']['version'] = '1.4.25'; manifest['version'] = '1.4.25'
            status, row = mod.candidate_meta(cfg, platform, '1.4.25', None, self.root)
            self.assertEqual(status, 'signed')
            self.assertEqual(row['manifest_sha256'], sha)
            self.assertEqual(row['executable']['sha256'], sha)
        finally:
            mod.fetch = orig

    def test_meta_missing_version_refused(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location('pipeline_mod2', PIPE)
        mod = importlib.util.module_from_spec(spec); spec.loader.exec_module(mod)
        exe = b'muse-exe-bytes'
        sha = hashlib.sha256(exe).hexdigest()
        manifest = {'artifacts': {'x86_windows': {'url': 'https://example.invalid/muse.exe', 'sha256': sha}}}
        (self.root / 'muse.exe').write_bytes(exe)
        orig = mod.fetch
        mod.fetch = lambda url: json.dumps(manifest).encode() if 'manifest' in url else exe
        try:
            cfg = {'vendor_evidence_kind': 'meta-manifest-sha256', 'manifest_url': self.url + '/manifest.json', 'runtime_id': 'meta.muse'}
            platform = {'os': 'windows', 'arch': 'x86_64', 'manifest_artifact': 'x86_windows', 'executable': {'relpath': 'bin/muse.exe'}, 'helpers': []}
            status, row = mod.candidate_meta(cfg, platform, '1.4.25', None, self.root)
            self.assertEqual(status, 'evidence_failed')
            self.assertIsNone(row)
        finally:
            mod.fetch = orig

    def test_meta_missing_helper_hash_refused(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location('pipeline_mod3', PIPE)
        mod = importlib.util.module_from_spec(spec); spec.loader.exec_module(mod)
        exe = b'muse-exe-bytes'
        sha = hashlib.sha256(exe).hexdigest()
        manifest = {'version': '1.4.25', 'artifacts': {'x86_windows': {'version': '1.4.25', 'url': 'https://example.invalid/muse.exe', 'sha256': sha}}}
        orig = mod.fetch
        mod.fetch = lambda url: json.dumps(manifest).encode() if 'manifest' in url else exe
        try:
            cfg = {'vendor_evidence_kind': 'meta-manifest-sha256', 'manifest_url': 'https://example.invalid/manifest.json', 'runtime_id': 'meta.muse'}
            platform = {'os': 'windows', 'arch': 'x86_64', 'manifest_artifact': 'x86_windows', 'executable': {'relpath': 'bin/muse.exe'}, 'helpers': [{'name': 'helper', 'relpath': 'bin/helper.exe'}]}
            status, row = mod.candidate_meta(cfg, platform, '1.4.25', None, self.root)
            self.assertEqual(status, 'evidence_failed')
            self.assertIsNone(row)
            platform['helpers'] = [{'name': 'helper', 'relpath': 'bin/helper.exe', 'sha256': 'A' * 64}]
            status, row = mod.candidate_meta(cfg, platform, '1.4.25', None, self.root)
            self.assertEqual(status, 'evidence_failed')
            self.assertIsNone(row)
            platform['helpers'] = [{'name': 'helper', 'relpath': '../helper.exe', 'sha256': 'b' * 64}]
            status, row = mod.candidate_meta(cfg, platform, '1.4.25', None, self.root)
            self.assertEqual(status, 'evidence_failed')
            self.assertIsNone(row)
        finally:
            mod.fetch = orig

    def test_linux_signs_when_meta_fails(self):
        self.config['clis'].append({'runtime_id': 'meta.muse', 'protocol_id': 'meta.muse.one-shot.v1', 'min_version': '1.0.0', 'vendor_evidence_kind': 'meta-manifest-sha256', 'manifest_url': self.url + '/no-such-manifest.json', 'platforms': [{'os': 'windows', 'arch': 'x86_64', 'manifest_artifact': 'x86_windows', 'executable': {'relpath': 'bin/muse.exe'}, 'helpers': []}]})
        self.write_config()
        self.seed_current()
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        doc = self.document()
        test_cli = [c for c in doc['clis'] if c['runtime_id'] == 'test'][0]
        self.assertTrue(any(v['version'] == '1.1.0' for v in test_cli['versions']), doc)

    def serve_https_strict(self, files):
        # Loopback HTTPS with a CA Python 3.14 accepts (basic constraints
        # and key usage extensions): the shared serve_https fixture predates
        # that strictness, so A1 tests serve their own.
        import ssl
        tls = self.root / 'tls-strict'
        tls.mkdir()
        for name, data in files.items():
            (tls / name).write_bytes(data)
        cmd('openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-keyout', str(tls / 'ca.key'),
            '-out', str(tls / 'ca.pem'), '-days', '2', '-nodes', '-subj', '/CN=wefton-test-ca',
            '-addext', 'basicConstraints=critical,CA:TRUE', '-addext', 'keyUsage=critical,keyCertSign,cRLSign')
        cmd('openssl', 'req', '-newkey', 'rsa:2048', '-keyout', str(tls / 'srv.key'),
            '-out', str(tls / 'srv.csr'), '-nodes', '-subj', '/CN=127.0.0.1',
            '-addext', 'subjectAltName=IP:127.0.0.1')
        (tls / 'ext.cnf').write_text('subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n')
        cmd('openssl', 'x509', '-req', '-in', str(tls / 'srv.csr'), '-CA', str(tls / 'ca.pem'),
            '-CAkey', str(tls / 'ca.key'), '-CAcreateserial', '-out', str(tls / 'srv.pem'),
            '-days', '2', '-extfile', str(tls / 'ext.cnf'))
        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(tls)))
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(str(tls / 'srv.pem'), str(tls / 'srv.key'))
        server.socket = context.wrap_socket(server.socket, server_side=True)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()

        def stop():
            server.shutdown()
            server.server_close()
            thread.join()

        self.addCleanup(stop)
        return 'https://127.0.0.1:%s' % server.server_port, tls / 'ca.pem', tls

    def test_linux_muse_and_agy_require_verified_candidate(self):
        # An explicitly selected Linux row is verified even
        # when it already exists. A matching verified Muse row reports
        # already_current (not silence); a refused one reports setup_failed
        # (not silence); and the agy archive row passes the same common
        # Linux gate with the trusted envelope and staged evidence.
        exe = b'muse-linux-exe-bytes'
        sha = hashlib.sha256(exe).hexdigest()
        base, ca, tls = self.serve_https_strict({'muse-exe': exe})
        manifest_url = base + '/manifest.json'
        manifest = {'version': '1.4.28', 'artifacts': {'x86_linux': {'version': '1.4.28', 'url': base + '/muse-exe', 'sha256': sha}}}
        (tls / 'manifest.json').write_text(json.dumps(manifest))
        self.config['clis'] = [{'runtime_id': 'meta.muse', 'protocol_id': 'meta.muse.one-shot.v1', 'min_version': '1.0.0', 'vendor_evidence_kind': 'meta-manifest-sha256', 'manifest_url': manifest_url, 'platforms': [{'os': 'linux', 'arch': 'x86_64', 'manifest_artifact': 'x86_linux', 'executable': {'relpath': 'muse'}, 'helpers': []}]}]
        self.write_config()
        previous = json.loads(json.dumps(self.floor))
        # The pinned row carries the same measured download fields a fresh
        # candidate row does, so the re-verified identical bytes compare
        # already_current instead of row_changed.
        previous['clis'].append({'runtime_id': 'meta.muse', 'protocol_id': 'meta.muse.one-shot.v1', 'min_version': '1.0.0', 'vendor_evidence_kind': 'meta-manifest-sha256', 'versions': [{'version': '1.4.28', 'admission': 'signed', 'platforms': [{'os': 'linux', 'arch': 'x86_64', 'executable': {'relpath': 'muse', 'sha256': sha}, 'helpers': [], 'manifest_sha256': sha, 'manifest_url': manifest_url, 'download': {'url': base + '/muse-exe', 'size': len(exe)}, 'archive_sri': 'sha512-' + base64.b64encode(hashlib.sha512(exe).digest()).decode()}]}]})
        seeded = self.seed_current(previous)
        self.script('wefton', 'touch "%s/probed"; ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); cmp -s "$RUNTIME_LIST_FILE" "%s/current" && grep -q meta-manifest-sha256 "$VENDOR_EVIDENCE_DIR/vendor.json" && test -f "$VENDOR_EVIDENCE_DIR/artifact" && test "$RUNTIME_ID" = meta.muse && test "$RUNTIME_VERSION" = 1.4.28 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"meta.muse","status":"candidate","candidate":true,"admitted":false,"version":"1.4.28","protocolId":"meta.muse.one-shot.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'' % (self.root, self.root))
        self.script('smoke', 'test "$RUNTIME_ID" = meta.muse')
        p = self.invoke_with_ca(ca, '--pin', 'meta.muse=1.4.28')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log()], [('linux', 'already_current')])
        self.assertTrue((self.root / 'probed').exists(), 'the pinned existing row is re-verified, not skipped')
        self.assertEqual((self.root / 'current').read_bytes(), seeded, 'already_current changes nothing')
        (self.root / 'probed').unlink()
        # A refused verdict for the same pinned row surfaces setup_failed.
        self.script('wefton', 'touch "%s/probed"; echo \'{"front":"machine","hostProbe":[{"runtime":"meta.muse","status":"refused","candidate":true,"admitted":false,"reason":"selected_launch_unverified","protocolCompatible":false}],"outcome":"candidate","exit":0}\'' % self.root)
        p = self.invoke_with_ca(ca, '--pin', 'meta.muse=1.4.28')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log()], [('linux', 'setup_failed')])
        self.assertTrue((self.root / 'probed').exists())
        self.assertEqual((self.root / 'current').read_bytes(), seeded)
        # The agy archive row passes the same gate: staged tarball plus SRI
        # and member manifest, trusted envelope, measured verdict.
        agy = b'agy-linux-exe-bytes'
        agy_sha = hashlib.sha256(agy).hexdigest()
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            info = tarfile.TarInfo('antigravity')
            info.mode = 0o755
            info.size = len(agy)
            tar.addfile(info, io.BytesIO(agy))
        archive = stream.getvalue()
        # Archive evidence downloads over https only, like binary rows;
        # the tarball joins the strict-TLS loopback server above.
        (tls / 'agy.tar.gz').write_bytes(archive)
        sri = 'sha512-' + base64.b64encode(hashlib.sha512(archive).digest()).decode()
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        agy_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'google.agy')))
        agy_cfg['archive_url'] = base + '/agy.tar.gz'
        agy_cfg['archive_sri'] = sri
        # This exercises the pinned-archive path with a local fixture; the
        # observed two-look path is covered by test_observed_candidate.py.
        agy_cfg.pop('latest_url', None)
        self.config['clis'] = [agy_cfg]
        self.write_config()
        self.script('wefton', 'touch "%s/probed-agy"; ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); cmp -s "$RUNTIME_LIST_FILE" "%s/current" && grep -q https-archive-sha512 "$VENDOR_EVIDENCE_DIR/vendor.json" && test -f "$VENDOR_EVIDENCE_DIR/tarball" && test "$RUNTIME_ID" = google.agy && test "$RUNTIME_VERSION" = 1.6.7 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"google.agy","status":"candidate","candidate":true,"admitted":false,"version":"1.6.7","protocolId":"google.agy.print.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"fetched"}],"outcome":"candidate","exit":0}\'' % (self.root, self.root))
        self.script('smoke', 'test "$RUNTIME_ID" = google.agy')
        p = self.invoke_with_ca(ca, '--pin', 'google.agy=1.6.7')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log() if o['runtime_id'] == 'google.agy'], [('linux', 'signed')])
        self.assertTrue((self.root / 'probed-agy').exists())
        row = next(v for v in next(c for c in self.document()['clis'] if c['runtime_id'] == 'google.agy')['versions'] if v['version'] == '1.6.7')['platforms'][0]
        self.assertEqual(row['archive_sri'], sri)
        self.assertEqual(row['executable'], {'relpath': 'antigravity', 'sha256': agy_sha})
        self.assertEqual(row['helpers'], [])

    def test_grok_binary_row_signs_with_reviewed_evidence_and_staged_artifact(self):
        # The xai.grok block carries the reviewed https_binary
        # release evidence, and the pinned Linux row signs through the
        # same common gate as archive rows: bounded download, SHA-512,
        # candidate probe plus `--version` smoke, staged artifact bytes
        # with the SRI manifest. Anything else fails closed.
        repo = PIPE.parents[2]
        reviewed = json.loads((repo / 'crates' / 'artifacts' / 'data' / 'reviewed_releases.json').read_text())
        grok_reviewed = next(r for r in reviewed if r['runtime_id'] == 'xai.grok')
        linux_reviewed = next(a for a in grok_reviewed['artifacts'] if a['os'] == 'linux' and a['arch'] == 'x86_64')
        self.assertEqual(grok_reviewed['source_kind'], 'https_binary')
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        grok_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'xai.grok')))
        self.assertEqual((grok_reviewed['version'], grok_cfg['binary_version']), ('2.0.31', '2.0.31'))
        self.assertEqual(grok_cfg['binary_url'], linux_reviewed['url'])
        self.assertEqual(grok_cfg['binary_sri'], linux_reviewed['sri'])
        self.assertEqual(grok_cfg['binary_max_bytes'], linux_reviewed['max_bytes'])
        self.assertEqual((grok_cfg['protocol_id'], grok_cfg['min_version'], grok_cfg['vendor_evidence_kind']),
                         ('xai.grok.acp.v1', '2.0.21', 'https-binary-sha512'))
        self.assertEqual(grok_cfg['platforms'], [{'os': 'linux', 'arch': 'x86_64',
                                                  'executable': {'relpath': linux_reviewed['entry']}, 'helpers': []}])
        exe = b'grok-linux-exe-bytes'
        exe_sha = hashlib.sha256(exe).hexdigest()
        base, ca, tls = self.serve_https_strict({'grok.bin': exe})
        sri = 'sha512-' + base64.b64encode(hashlib.sha512(exe).digest()).decode()
        grok_cfg['binary_url'] = base + '/grok.bin'
        grok_cfg['binary_sri'] = sri
        self.config['clis'] = [grok_cfg]
        self.write_config()
        self.seed_current()
        self.script('wefton', 'touch "%s/probed-grok"; ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); cmp -s "$RUNTIME_LIST_FILE" "%s/current" && grep -q https-binary-sha512 "$VENDOR_EVIDENCE_DIR/vendor.json" && test -f "$VENDOR_EVIDENCE_DIR/artifact" && test ! -f "$VENDOR_EVIDENCE_DIR/tarball" && test "$RUNTIME_ID" = xai.grok && test "$RUNTIME_VERSION" = 2.0.31 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"xai.grok","status":"candidate","candidate":true,"admitted":false,"version":"2.0.31","protocolId":"xai.grok.acp.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"fetched"}],"outcome":"candidate","exit":0}\'' % (self.root, self.root))
        self.script('smoke', 'test "$RUNTIME_ID" = xai.grok && test "$RUNTIME_VERSION" = 2.0.31')
        p = self.invoke_with_ca(ca, '--pin', 'xai.grok=2.0.31')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log() if o['runtime_id'] == 'xai.grok'], [('linux', 'signed')])
        self.assertTrue((self.root / 'probed-grok').exists())
        row = next(v for v in next(c for c in self.document()['clis'] if c['runtime_id'] == 'xai.grok')['versions'] if v['version'] == '2.0.31')['platforms'][0]
        self.assertEqual(row['archive_sri'], sri)
        self.assertEqual(row['executable'], {'relpath': 'grok', 'sha256': exe_sha})
        self.assertEqual(row['helpers'], [])

    def test_grok_binary_row_fails_closed_without_pin_or_on_bad_bytes(self):
        # A binary row without a pin signs nothing; a wrong
        # SRI, an over-bound download, or an empty body is evidence_failed.
        exe = b'grok-linux-exe-bytes'
        sri = 'sha512-' + base64.b64encode(hashlib.sha512(exe).digest()).decode()
        base, ca, tls = self.serve_https_strict({'grok.bin': exe, 'empty.bin': b''})
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        grok_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'xai.grok')))
        grok_cfg['binary_url'] = base + '/grok.bin'
        grok_cfg['binary_sri'] = sri
        self.config['clis'] = [grok_cfg]
        self.write_config()
        self.seed_current()
        self.script('wefton', 'exit 9')
        self.script('smoke', 'exit 9')
        p = self.invoke_with_ca(ca)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log() if o['runtime_id'] == 'xai.grok'],
                         [(None, 'pin_required')])
        self.script('wefton', 'echo \'{"front":"machine","hostProbe":[{"runtime":"xai.grok","status":"candidate","candidate":true,"admitted":false,"version":"2.0.31","protocolId":"xai.grok.acp.v1","protocolCompatible":true,"artifactSha256":"%s","listSource":"fetched"}],"outcome":"candidate","exit":0}\'' % hashlib.sha256(exe).hexdigest())
        self.script('smoke', 'true')
        grok_cfg['binary_sri'] = 'sha512-' + base64.b64encode(hashlib.sha512(b'other').digest()).decode()
        self.config['clis'] = [grok_cfg]
        self.write_config()
        p = self.invoke_with_ca(ca, '--pin', 'xai.grok=2.0.31')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log() if o['runtime_id'] == 'xai.grok'],
                         [('linux', 'evidence_failed')])
        grok_cfg['binary_sri'] = sri
        grok_cfg['binary_max_bytes'] = len(exe) - 1
        self.config['clis'] = [grok_cfg]
        self.write_config()
        p = self.invoke_with_ca(ca, '--pin', 'xai.grok=2.0.31')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log() if o['runtime_id'] == 'xai.grok'],
                         [('linux', 'evidence_failed')])
        grok_cfg['binary_max_bytes'] = 333447168
        grok_cfg['binary_url'] = base + '/empty.bin'
        self.config['clis'] = [grok_cfg]
        self.write_config()
        p = self.invoke_with_ca(ca, '--pin', 'xai.grok=2.0.31')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log() if o['runtime_id'] == 'xai.grok'],
                         [('linux', 'evidence_failed')])

    def test_pi_archive_row_signs_with_reviewed_evidence_and_staged_tarball(self):
        # The pi.pi block carries the reviewed https_archive release
        # evidence, and the pinned Linux row signs through the archive
        # gate: bounded download, SHA-512, member extraction and
        # measurement, candidate probe plus `--version` smoke, staged
        # tarball with the SRI member manifest. The row carries the
        # declared package.json helper measured from the reviewed
        # archive; anything else fails closed.
        repo = PIPE.parents[2]
        reviewed = json.loads((repo / 'crates' / 'artifacts' / 'data' / 'reviewed_releases.json').read_text())
        pi_reviewed = next(r for r in reviewed if r['runtime_id'] == 'pi.pi')
        linux_reviewed = next(a for a in pi_reviewed['artifacts'] if a['os'] == 'linux' and a['arch'] == 'x86_64')
        self.assertEqual(pi_reviewed['source_kind'], 'https_archive')
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        pi_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'pi.pi')))
        self.assertEqual((pi_reviewed['version'], pi_cfg['archive_version']), ('1.12.0', '1.12.0'))
        self.assertEqual(pi_cfg['archive_url'], linux_reviewed['url'])
        self.assertEqual(pi_cfg['archive_sri'], linux_reviewed['sri'])
        self.assertEqual(pi_cfg['archive_member'], linux_reviewed['entry'])
        self.assertEqual(pi_cfg['archive_max_bytes'], linux_reviewed['max_bytes'])
        self.assertEqual((pi_cfg['protocol_id'], pi_cfg['min_version'], pi_cfg['vendor_evidence_kind']),
                         ('pi.pi.one-shot.v1', '1.10.0', 'https-archive-sha512'))
        self.assertEqual(pi_cfg['platforms'], [{'os': 'linux', 'arch': 'x86_64',
                                                'executable': {'relpath': linux_reviewed['entry']},
                                                'helpers': [{'name': 'package.json', 'relpath': 'pi/package.json',
                                                             'gates_nested_sandbox_off': False}]}])
        exe = b'pi-linux-exe-bytes'
        exe_sha = hashlib.sha256(exe).hexdigest()
        helper = b'{"name":"@earendil-works/pi-coding-agent","version":"1.12.0"}'
        helper_sha = hashlib.sha256(helper).hexdigest()
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            for name, data in (('pi/pi', exe), ('pi/package.json', helper)):
                info = tarfile.TarInfo(name)
                info.mode = 0o755 if name == 'pi/pi' else 0o644
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
        archive = stream.getvalue()
        base, ca, tls = self.serve_https_strict({'pi.tar.gz': archive})
        sri = 'sha512-' + base64.b64encode(hashlib.sha512(archive).digest()).decode()
        pi_cfg['archive_url'] = base + '/pi.tar.gz'
        pi_cfg['archive_sri'] = sri
        self.config['clis'] = [pi_cfg]
        self.write_config()
        self.seed_current()
        self.script('wefton', 'touch "%s/probed-pi"; ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); cmp -s "$RUNTIME_LIST_FILE" "%s/current" && grep -q https-archive-sha512 "$VENDOR_EVIDENCE_DIR/vendor.json" && test -f "$VENDOR_EVIDENCE_DIR/tarball" && test "$RUNTIME_ID" = pi.pi && test "$RUNTIME_VERSION" = 1.12.0 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"pi.pi","status":"candidate","candidate":true,"admitted":false,"version":"1.12.0","protocolId":"pi.pi.one-shot.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"fetched"}],"outcome":"candidate","exit":0}\'' % (self.root, self.root))
        self.script('smoke', 'test \"$RUNTIME_ID\" = pi.pi && test \"$RUNTIME_VERSION\" = 1.12.0')
        p = self.invoke_with_ca(ca, '--pin', 'pi.pi=1.12.0')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log() if o['runtime_id'] == 'pi.pi'], [('linux', 'signed')])
        self.assertTrue((self.root / 'probed-pi').exists())
        row = next(v for v in next(c for c in self.document()['clis'] if c['runtime_id'] == 'pi.pi')['versions'] if v['version'] == '1.12.0')['platforms'][0]
        self.assertEqual(row['archive_sri'], sri)
        self.assertEqual(row['executable'], {'relpath': 'pi/pi', 'sha256': exe_sha})
        self.assertEqual(row['helpers'], [{'name': 'package.json', 'relpath': 'pi/package.json',
                                           'gates_nested_sandbox_off': False, 'sha256': helper_sha}])

    def test_pi_archive_row_fails_closed_without_its_declared_helper(self):
        # An archive whose bytes lack a declared helper signs nothing:
        # the row must carry every helper, never silently drop one.
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        pi_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'pi.pi')))
        exe = b'pi-linux-exe-bytes'
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            info = tarfile.TarInfo('pi/pi')
            info.mode = 0o755
            info.size = len(exe)
            tar.addfile(info, io.BytesIO(exe))
        archive = stream.getvalue()
        base, ca, tls = self.serve_https_strict({'pi.tar.gz': archive})
        pi_cfg['archive_url'] = base + '/pi.tar.gz'
        pi_cfg['archive_sri'] = 'sha512-' + base64.b64encode(hashlib.sha512(archive).digest()).decode()
        self.config['clis'] = [pi_cfg]
        self.write_config()
        self.seed_current()
        self.script('wefton', 'exit 9')
        self.script('smoke', 'exit 9')
        p = self.invoke_with_ca(ca, '--pin', 'pi.pi=1.12.0')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log() if o['runtime_id'] == 'pi.pi'],
                         [('linux', 'evidence_failed')])

    def test_grok_and_pi_pins_sign_exactly_two_rows_together(self):
        # List 5 is list 4 plus exactly these two rows. With
        # explicit pins for both, one run signs exactly the grok binary
        # row and the pi archive row through the common Linux gate, and
        # nothing else.
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        self.assertEqual(json.loads((PIPE.parent / 'pins.json').read_text())['pins'], {})
        grok_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'xai.grok')))
        pi_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'pi.pi')))
        grok_exe = b'grok-linux-exe-bytes'
        grok_sha = hashlib.sha256(grok_exe).hexdigest()
        pi_exe = b'pi-linux-exe-bytes'
        pi_sha = hashlib.sha256(pi_exe).hexdigest()
        pi_helper = b'{"name":"@earendil-works/pi-coding-agent","version":"1.12.0"}'
        pi_helper_sha = hashlib.sha256(pi_helper).hexdigest()
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            for name, data in (('pi/pi', pi_exe), ('pi/package.json', pi_helper)):
                info = tarfile.TarInfo(name)
                info.mode = 0o755 if name == 'pi/pi' else 0o644
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
        archive = stream.getvalue()
        base, ca, tls = self.serve_https_strict({'grok.bin': grok_exe, 'pi.tar.gz': archive})
        grok_sri = 'sha512-' + base64.b64encode(hashlib.sha512(grok_exe).digest()).decode()
        pi_sri = 'sha512-' + base64.b64encode(hashlib.sha512(archive).digest()).decode()
        grok_cfg['binary_url'] = base + '/grok.bin'
        grok_cfg['binary_sri'] = grok_sri
        pi_cfg['archive_url'] = base + '/pi.tar.gz'
        pi_cfg['archive_sri'] = pi_sri
        self.config['clis'] = [grok_cfg, pi_cfg]
        self.write_config()
        self.seed_current()
        self.script('wefton', 'ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); case "$RUNTIME_ID/$RUNTIME_VERSION" in xai.grok/2.0.31) PROTO=xai.grok.acp.v1; KIND=https-binary-sha512; NEED=artifact;; pi.pi/1.12.0) PROTO=pi.pi.one-shot.v1; KIND=https-archive-sha512; NEED=tarball;; *) exit 9;; esac; grep -q "$KIND" "$VENDOR_EVIDENCE_DIR/vendor.json" && test -f "$VENDOR_EVIDENCE_DIR/$NEED" || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"\'"$RUNTIME_ID"\'","status":"candidate","candidate":true,"admitted":false,"version":"\'"$RUNTIME_VERSION"\'","protocolId":"\'"$PROTO"\'","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"fetched"}],"outcome":"candidate","exit":0}\'')
        self.script('smoke', 'case "$RUNTIME_ID/$RUNTIME_VERSION" in xai.grok/2.0.31|pi.pi/1.12.0) true;; *) exit 9;; esac')
        p = self.invoke_with_ca(ca, '--pin', 'xai.grok=2.0.31', '--pin', 'pi.pi=1.12.0')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(sorted((o['runtime_id'], o.get('os'), o['outcome']) for o in self.log()),
                         [('pi.pi', 'linux', 'signed'), ('xai.grok', 'linux', 'signed')])
        doc = self.document()
        grok_row = next(v for v in next(c for c in doc['clis'] if c['runtime_id'] == 'xai.grok')['versions'] if v['version'] == '2.0.31')['platforms'][0]
        pi_row = next(v for v in next(c for c in doc['clis'] if c['runtime_id'] == 'pi.pi')['versions'] if v['version'] == '1.12.0')['platforms'][0]
        self.assertEqual((grok_row['archive_sri'], grok_row['executable']), (grok_sri, {'relpath': 'grok', 'sha256': grok_sha}))
        self.assertEqual((pi_row['archive_sri'], pi_row['executable']), (pi_sri, {'relpath': 'pi/pi', 'sha256': pi_sha}))
        self.assertEqual(pi_row['helpers'], [{'name': 'package.json', 'relpath': 'pi/package.json',
                                              'gates_nested_sandbox_off': False, 'sha256': pi_helper_sha}])

    def test_committed_pi_row_carries_reviewed_helper_with_real_hashes(self):
        # The publisher row for pi.pi from the committed clis.json block,
        # over the reference tarball: only the URL points at the
        # loopback server, the reviewed SRI stays intact, and the signed
        # row carries the real executable and package.json hashes the
        # program's setup, candidate probe, and launch all require.
        approved = PIPE.parents[2].parent / 'pi-single' / '1.12.0' / 'pi-linux-x64.tar.gz'
        if not (approved.is_file() and not approved.is_symlink()):
            self.skipTest('skipped: owner-approved pi tarball is missing: %s' % approved)
        archive = approved.read_bytes()
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        pi_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'pi.pi')))
        reviewed_sri = 'sha512-' + base64.b64encode(hashlib.sha512(archive).digest()).decode()
        self.assertEqual(pi_cfg['archive_sri'], reviewed_sri,
                         'the approved tarball is not the reviewed pi bytes')
        measured = {}
        with tarfile.open(fileobj=io.BytesIO(archive), mode='r:gz') as tar:
            for member in ('pi/pi', 'pi/package.json'):
                extracted = tar.extractfile(member)
                self.assertIsNotNone(extracted, 'approved tarball lacks %s' % member)
                measured[member] = hashlib.sha256(extracted.read()).hexdigest()
        base, ca, tls = self.serve_https_strict({'pi.tar.gz': archive})
        pi_cfg['archive_url'] = base + '/pi.tar.gz'
        self.config['clis'] = [pi_cfg]
        self.write_config()
        self.seed_current()
        self.script('wefton', 'touch "%s/probed-pi"; ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); cmp -s "$RUNTIME_LIST_FILE" "%s/current" && grep -q https-archive-sha512 "$VENDOR_EVIDENCE_DIR/vendor.json" && test -f "$VENDOR_EVIDENCE_DIR/tarball" && test "$RUNTIME_ID" = pi.pi && test "$RUNTIME_VERSION" = 1.12.0 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"pi.pi","status":"candidate","candidate":true,"admitted":false,"version":"1.12.0","protocolId":"pi.pi.one-shot.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"fetched"}],"outcome":"candidate","exit":0}\'' % (self.root, self.root))
        self.script('smoke', 'test "$RUNTIME_ID" = pi.pi && test "$RUNTIME_VERSION" = 1.12.0')
        p = self.invoke_with_ca(ca, '--pin', 'pi.pi=1.12.0')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log() if o['runtime_id'] == 'pi.pi'], [('linux', 'signed')])
        row = next(v for v in next(c for c in self.document()['clis'] if c['runtime_id'] == 'pi.pi')['versions'] if v['version'] == '1.12.0')['platforms'][0]
        self.assertEqual(row['executable'], {'relpath': 'pi/pi', 'sha256': measured['pi/pi']})
        self.assertEqual(row['helpers'], [{'name': 'package.json', 'relpath': 'pi/package.json',
                                           'gates_nested_sandbox_off': False,
                                           'sha256': measured['pi/package.json']}])
        self.assertEqual(row['executable']['sha256'],
                         '2d007aff676b071f630ec3e4f9aa8a2cff265a284cc83eac3a421e041bac6dbe')
        self.assertEqual(row['helpers'][0]['sha256'],
                         'a6fd11b09c565d411230d339989661b3e7a86c9bd7f1cdf1399ebff3d1c4325d')

    def test_committed_grok_row_carries_real_hash(self):
        # The publisher row for xai.grok from the committed clis.json
        # block, over the reference executable of record: only the
        # URL points at the loopback server, the reviewed SRI stays
        # intact, and the signed row carries the real executable hash
        # with no helpers, which setup, probe, and launch accept for a
        # non-pi runtime.
        approved = PIPE.parents[2].parent / 'grok-dl' / 'agent-host-2.0.31-linux-x86_64'
        if not (approved.is_file() and not approved.is_symlink()):
            self.skipTest('skipped: owner-approved grok executable is missing: %s' % approved)
        exe = approved.read_bytes()
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        grok_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'xai.grok')))
        reviewed_sri = 'sha512-' + base64.b64encode(hashlib.sha512(exe).digest()).decode()
        self.assertEqual(grok_cfg['binary_sri'], reviewed_sri,
                         'the approved executable is not the reviewed grok bytes')
        exe_sha = hashlib.sha256(exe).hexdigest()
        base, ca, tls = self.serve_https_strict({'grok.bin': exe})
        grok_cfg['binary_url'] = base + '/grok.bin'
        self.config['clis'] = [grok_cfg]
        self.write_config()
        self.seed_current()
        self.script('wefton', 'touch "%s/probed-grok"; ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); cmp -s "$RUNTIME_LIST_FILE" "%s/current" && grep -q https-binary-sha512 "$VENDOR_EVIDENCE_DIR/vendor.json" && test -f "$VENDOR_EVIDENCE_DIR/artifact" && test "$RUNTIME_ID" = xai.grok && test "$RUNTIME_VERSION" = 2.0.31 || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"xai.grok","status":"candidate","candidate":true,"admitted":false,"version":"2.0.31","protocolId":"xai.grok.acp.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"fetched"}],"outcome":"candidate","exit":0}\'' % (self.root, self.root))
        self.script('smoke', 'test "$RUNTIME_ID" = xai.grok && test "$RUNTIME_VERSION" = 2.0.31')
        p = self.invoke_with_ca(ca, '--pin', 'xai.grok=2.0.31')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o.get('os'), o['outcome']) for o in self.log() if o['runtime_id'] == 'xai.grok'], [('linux', 'signed')])
        row = next(v for v in next(c for c in self.document()['clis'] if c['runtime_id'] == 'xai.grok')['versions'] if v['version'] == '2.0.31')['platforms'][0]
        self.assertEqual(row['executable'], {'relpath': 'grok', 'sha256': exe_sha})
        self.assertEqual(row['helpers'], [])
        self.assertEqual(exe_sha, '096dcc26c625c745dc045761b5ca3025c2c95b954f049af1de4b4af6ec6287fc')

    def test_candidate_verdict_binds_artifact_and_envelope(self):
        # The verdict binds non-admission, measured
        # version, protocol and artifact digest to a verified policy
        # source. Each field mutates independently; only the intact
        # verdict signs.
        sha = hashlib.sha256(b'app').hexdigest()
        good = {'runtime': 'test', 'status': 'candidate', 'candidate': True,
                'admitted': False, 'version': '1.1.0', 'protocolId': 'test.v1',
                'protocolCompatible': True, 'artifactSha256': sha, 'listSource': 'cached'}
        envelope = {'front': 'machine', 'outcome': 'candidate', 'exit': 0}

        def verdict(row, env=None):
            doc = dict(env if env is not None else envelope)
            doc['hostProbe'] = [row]
            return json.dumps(doc)

        cases = []
        for missing in ('artifactSha256', 'listSource', 'front', 'outcome', 'exit'):
            if missing in good:
                row = {k: v for k, v in good.items() if k != missing}
                cases.append((verdict(row), 'missing-' + missing))
            else:
                env = {k: v for k, v in envelope.items() if k != missing}
                cases.append((verdict(dict(good), env), 'missing-' + missing))
        for field, wrong in [('artifactSha256', '0' * 64), ('artifactSha256', sha.upper()),
                             ('artifactSha256', sha[:63]), ('artifactSha256', 123),
                             ('listSource', 'rejected'), ('listSource', 'floor'),
                             ('admitted', True), ('version', '9.9.9'),
                             ('protocolId', 'other.protocol.v9'), ('runtime', 'other.runtime'),
                             ('candidate', 1), ('protocolCompatible', 1), ('status', 'probed'),
                             ('front', 'web'), ('outcome', 'setup'), ('exit', '0'), ('exit', 1)]:
            if field in good:
                cases.append((verdict(dict(good, **{field: wrong})), '%s=%r' % (field, wrong)))
            else:
                cases.append((verdict(dict(good), dict(envelope, **{field: wrong})), '%s=%r' % (field, wrong)))
        cases.append((verdict(dict(good, reason='selected_launch_unverified')), 'reason-on-success'))
        cases.append((verdict(dict(good, admission='signed')), 'admission-on-success'))
        cases.append((verdict(dict(good, evidenceRef='x')), 'evidence-on-success'))
        doc = dict(envelope)
        doc['hostProbe'] = [dict(good), dict(good)]
        cases.append((json.dumps(doc), 'extra-row'))
        cases.append((verdict(dict(good)) + '\n{"second":1}', 'trailing-document'))
        dup = verdict(dict(good)).replace('"version": "1.1.0"', '"version": "9.9.9", "version": "1.1.0"')
        cases.append((dup, 'duplicate-key'))
        big = dict(envelope)
        big['hostProbe'] = [dict(good, note='x' * (2 * 1024 * 1024))]
        cases.append((json.dumps(big), 'oversized'))
        seeded = self.seed_current()
        for body, name in cases:
            with self.subTest(mutation=name):
                self.script('wefton', "echo '%s'" % body)
                p = self.invoke()
                self.assertEqual(p.returncode, 0, p.stderr)
                self.assertEqual(self.log()[0]['outcome'], 'setup_failed', name)
                self.assertEqual((self.root / 'current').read_bytes(), seeded, name)
        self.script('wefton', "echo '%s'" % verdict(dict(good)))
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(self.log()[0]['outcome'], 'signed')
        self.assertEqual(self.document()['clis'][0]['versions'][-1]['platforms'][0]['executable']['sha256'], sha)

    def test_pin_without_latest_verifies_exact_version_metadata(self):
        # A pinned release fetches only its version
        # document, and the returned package/version names must match the
        # request. Zero umbrella requests throughout, plus a positive
        # control with latest missing.
        self.fixture(version='1.0.5', tarball='pinned.tgz')
        doc_path = self.root / 'pkg' / '1.0.5-linux-x64'
        obj = json.loads(doc_path.read_text())
        obj['name'] = 'wrong-pkg'
        doc_path.write_text(json.dumps(obj))
        count = Quiet.requests
        p = self.invoke('--pin', 'test=1.0.5')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o['version'], o['outcome']) for o in self.log()], [('1.0.5', 'evidence_failed')])
        self.assertEqual(Quiet.requests - count, 1, 'only the version document is fetched')
        obj['name'] = 'pkg'
        obj['version'] = '9.9.9'
        doc_path.write_text(json.dumps(obj))
        count = Quiet.requests
        p = self.invoke('--pin', 'test=1.0.5')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o['version'], o['outcome']) for o in self.log()], [('1.0.5', 'evidence_failed')])
        self.assertEqual(Quiet.requests - count, 1, 'only the version document is fetched')
        obj['version'] = '1.0.5-linux-x64'
        doc_path.write_text(json.dumps(obj))
        (self.root / 'pkg' / 'latest').unlink()
        self.script('wefton', 'ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = test && test "$RUNTIME_VERSION" = 1.0.5 && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"test","status":"candidate","candidate":true,"admitted":false,"version":"1.0.5","protocolId":"test.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'')
        self.script('smoke', 'test "$RUNTIME_VERSION" = 1.0.5')
        count = Quiet.requests
        p = self.invoke('--pin', 'test=1.0.5')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual([(o['version'], o['outcome']) for o in self.log()], [('1.0.5', 'signed')])
        self.assertEqual(Quiet.requests - count, 2, 'document plus tarball, never the umbrella')

    def test_publisher_refusals_never_echo_input(self):
        # Parser and exception diagnostics never echo
        # supplied values: stable codes with both languages, and run logs
        # carry only sanitized text.
        p = self.invoke('--expiry-days', 'banana-MARKER-P9')
        self.assertEqual(p.returncode, 2, p.stderr)
        self.assertNotIn(b'MARKER-P9', p.stdout + p.stderr)
        self.assertIn(b'pipeline_argument_invalid', p.stderr)
        self.assertIn(b'invalid arguments', p.stderr)
        self.assertIn('參數無效', p.stderr.decode())
        args = [a for a in self.args if a != '--current']
        del args[args.index(str(self.root / 'current'))]
        p = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.assertEqual(p.returncode, 2, p.stderr)
        self.assertIn(b'pipeline_argument_invalid', p.stderr)
        marker = 'MARKER-PATH-' + 'c71d'
        p = self.invoke('--config', '/nonexistent/' + marker)
        self.assertEqual(p.returncode, 1, p.stderr)
        self.assertNotIn(marker.encode(), p.stdout + p.stderr)
        self.assertIn(b'publisher_io_failed', p.stderr)
        self.assertIn(b'publisher input or command failed', p.stderr)
        self.assertIn('發佈輸入或命令失敗', p.stderr.decode())
        p = self.invoke('--deny', 'test')
        self.assertEqual(p.returncode, 1, p.stderr)
        self.assertIn(b'deny requires runtime and version or lowercase sha256', p.stderr)
        self.assertIn(b'pipeline_refused', p.stderr)
        self.config['clis'][0]['runtime_id'] = 'test-evil\nMARKER-L1'
        self.write_config()
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        logs = sorted((self.root / 'out' / 'runs').glob('*.json'))
        raw = logs[-1].read_bytes()
        self.assertNotIn(b'MARKER-L1', raw)
        logged = json.loads(raw)['outcomes'][0]['runtime_id']
        self.assertEqual(logged, 'invalid_runtime')

    def test_candidate_adapter_redacts_launch_failure(self):
        # A failed executable launch names only its fixed
        # bilingual outcome: the command, its path and the OS error stay
        # out of diagnostics.
        adapter = PIPE.parent / 'candidate_probe.py'
        marker = 'MARKER-BIN-' + 'e88a'
        env = os.environ.copy()
        env.update(RUNTIME_ID='test', RUNTIME_BINARY='/nonexistent/' + marker)
        p = subprocess.run(['python3', str(adapter), '/nonexistent/' + marker],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        self.assertEqual(p.returncode, 127, p.stderr)
        self.assertNotIn(marker.encode(), p.stdout + p.stderr)
        self.assertNotIn(b'No such file', p.stdout + p.stderr)
        self.assertIn(b'candidate_adapter_launch_failed', p.stderr)
        self.assertIn(b'cannot run the setup command', p.stderr)
        self.assertIn('無法執行設定命令', p.stderr.decode())
        p = subprocess.run(['python3', str(adapter)],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.assertEqual(p.returncode, 2)
        self.assertIn(b'candidate_adapter_invalid', p.stderr)
        self.assertIn('配接器的參數無效', p.stderr.decode())
        env = os.environ.copy()
        env.pop('RUNTIME_BINARY', None)
        p = subprocess.run(['python3', str(adapter), 'true'],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        self.assertEqual(p.returncode, 2)
        self.assertIn(b'candidate_adapter_invalid', p.stderr)
        self.assertNotIn(b'RUNTIME_BINARY', p.stdout + p.stderr)
        self.script('stub', 'echo "$@" > "%s/stub_argv"' % self.root)
        env = os.environ.copy()
        env.update(RUNTIME_ID='test', RUNTIME_BINARY='/tmp/bin', RUNTIME_LIST_FILE='/tmp/list', VENDOR_EVIDENCE_DIR='/tmp/ev')
        p = subprocess.run(['python3', str(adapter), str(self.root / 'stub')],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn('--runtime-list-file /tmp/list --vendor-evidence /tmp/ev',
                      (self.root / 'stub_argv').read_text())

    def test_dry_run_signs_agy_and_codex_rows_with_fixture_key(self):
        # A1 GOAL 2: the production config plus pins produce the google.agy
        # 1.5.31 and openai.codex 0.178.0 linux rows through the candidate
        # probe. The dry-run against a throwaway fixture key prints the
        # outcomes JSON listing both new rows as signed; the follow-up real
        # run keeps the Codex floor rows and lands sequence 2 -> 3.
        repo = PIPE.parents[2]
        reviewed = json.loads((repo / 'crates' / 'artifacts' / 'data' / 'reviewed_releases.json').read_text())
        agy_reviewed = next(r for r in reviewed if r['runtime_id'] == 'google.agy')
        linux_reviewed = next(a for a in agy_reviewed['artifacts'] if a['os'] == 'linux' and a['arch'] == 'x86_64')
        full_config = json.loads((PIPE.parent / 'clis.json').read_text())
        agy_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'google.agy')))
        self.assertEqual((agy_reviewed['version'], agy_cfg['archive_version']), ('1.6.7', '1.6.7'))
        self.assertEqual(agy_cfg['archive_url'], linux_reviewed['url'])
        self.assertEqual(agy_cfg['archive_sri'], linux_reviewed['sri'])
        self.assertEqual(agy_cfg['archive_member'], linux_reviewed['entry'])
        self.assertEqual(agy_cfg['archive_max_bytes'], linux_reviewed['max_bytes'])
        self.assertEqual((agy_cfg['protocol_id'], agy_cfg['min_version'], agy_cfg['vendor_evidence_kind']),
                         ('google.agy.print.v1', '1.5.30', 'https-archive-sha512'))
        codex_cfg = json.loads(json.dumps(next(c for c in full_config['clis'] if c['runtime_id'] == 'openai.codex')))
        codex_cfg['npm_key'] = self.npmkey
        # Pinned-archive path with a local fixture; the observed two-look
        # path is covered by test_observed_candidate.py.
        agy_cfg.pop('latest_url', None)
        agy_cfg['archive_url'] = self.url + '/agy.tar.gz'
        agy_cfg['archive_version'] = '1.5.31'
        self.config['clis'] = [codex_cfg, agy_cfg]
        self.write_config()
        for platform in codex_cfg['platforms']:
            files = [(platform['package_root'] + '/' + platform['executable']['relpath'], ('codex-' + platform['os']).encode())]
            for helper in platform['helpers']:
                files.append((platform['package_root'] + '/' + helper['relpath'], ('codex-' + helper['name']).encode()))
            self.fixture(npm_platform=platform['npm_platform'], package='@openai/codex',
                         tarball='codex-%s.tgz' % platform['os'], files=files, version='0.178.0')
        agy = b'agy-1.5.31-exe-bytes'
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            info = tarfile.TarInfo('antigravity')
            info.mode = 0o755
            info.size = len(agy)
            tar.addfile(info, io.BytesIO(agy))
        agy_base, agy_ca, agy_tls = self.serve_https_strict({'agy.tar.gz': stream.getvalue()})
        agy_cfg['archive_url'] = agy_base + '/agy.tar.gz'
        agy_cfg['archive_sri'] = 'sha512-' + base64.b64encode(hashlib.sha512(stream.getvalue()).digest()).decode()
        self.config['clis'] = [codex_cfg, agy_cfg]
        self.write_config()
        floor_index = self.args.index('--floor')
        self.args[floor_index + 1] = str(PIPE.parent / 'floor.json')
        production_floor = json.loads((PIPE.parent / 'floor.json').read_text())
        document = json.loads(json.dumps(production_floor))
        document['sequence'] = 2
        seeded = self.seed_current(document)
        current_path = str(self.root / 'current')
        self.script('wefton', 'case "$RUNTIME_ID" in openai.codex) want=0.178.0; protocol=openai.codex.app-server.v2;; google.agy) want=1.5.31; protocol=google.agy.print.v1;; *) exit 9;; esac;'
                    ' ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1);'
                    ' cmp -s "$RUNTIME_LIST_FILE" "%s" || exit 9;'
                    ' test -f "$VENDOR_EVIDENCE_DIR/vendor.json" || exit 9;'
                    ' test "$RUNTIME_VERSION" = "$want" || exit 9;'
                    ' echo "{\\"front\\":\\"machine\\",\\"hostProbe\\":[{\\"runtime\\":\\"$RUNTIME_ID\\",\\"status\\":\\"candidate\\",\\"candidate\\":true,\\"admitted\\":false,\\"version\\":\\"$want\\",\\"protocolId\\":\\"$protocol\\",\\"protocolCompatible\\":true,\\"artifactSha256\\":\\"$ARTIFACT\\",\\"listSource\\":\\"cached\\"}],\\"outcome\\":\\"candidate\\",\\"exit\\":0}"' % current_path)
        self.script('smoke', 'true')
        p = self.invoke_with_ca(agy_ca, '--pin', 'openai.codex=0.178.0', '--pin', 'google.agy=1.5.31', '--dry-run')
        self.assertEqual(p.returncode, 0, p.stderr)
        outcomes = json.loads(p.stdout.decode())['outcomes']
        by_key = {(o['runtime_id'], o.get('os')): o['outcome'] for o in outcomes}
        self.assertEqual(by_key[('google.agy', 'linux')], 'signed')
        self.assertEqual(by_key[('openai.codex', 'linux')], 'signed')
        self.assertEqual(by_key[('openai.codex', 'windows')], 'signed')
        self.assertEqual((self.root / 'current').read_bytes(), seeded, 'dry-run signs nothing')
        p = self.invoke_with_ca(agy_ca, '--pin', 'openai.codex=0.178.0', '--pin', 'google.agy=1.5.31')
        self.assertEqual(p.returncode, 0, p.stderr)
        doc = self.document()
        self.assertEqual(doc['sequence'], 3)
        codex = next(c for c in doc['clis'] if c['runtime_id'] == 'openai.codex')
        kept = next(v for v in codex['versions'] if v['version'] == '0.163.0')['platforms']
        self.assertEqual({(r['os'], r['arch']) for r in kept}, {('linux', 'x86_64'), ('windows', 'x86_64')})
        new = next(v for v in codex['versions'] if v['version'] == '0.178.0')['platforms']
        self.assertEqual(new[0]['executable']['sha256'], hashlib.sha256(b'codex-linux').hexdigest())

    def test_run_capped_bounds_output_and_kills_tree(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location('pipeline_capped', PIPE)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        out = self.root / 'capped.out'
        code, _ = mod.run_capped(['sh', '-c', 'yes | head -c 100000'], {}, 10, out, 4096)
        self.assertEqual(code, 'over')
        self.assertTrue(not out.exists() or out.stat().st_size <= 4096)
        witness = self.root / 'grandchild-survived'
        if witness.exists():
            witness.unlink()
        code, _ = mod.run_capped(
            ['sh', '-c', '(sleep 2; touch "%s") & sleep 30' % witness],
            {}, 1, self.root / 'timeout.out', 1024 * 1024,
        )
        self.assertIsNone(code)
        time.sleep(2.5)
        self.assertFalse(witness.exists())
        code, data = mod.run_capped(['sh', '-c', 'echo hi'], {}, 10, out, 1024)
        self.assertEqual(code, 0)
        self.assertEqual(data, b'hi\n')

    def test_candidate_verdict_refuses_admission_fields_and_unknown_keys(self):
        # A verdict carrying admission-only fields (`ready`,
        # `binaryHash`) or unknown keys is refused, never signed -- one
        # case per contradictory field, plus an unknown envelope key.
        sha = hashlib.sha256(b'app').hexdigest()
        good = {'runtime': 'test', 'status': 'candidate', 'candidate': True,
                'admitted': False, 'version': '1.1.0', 'protocolId': 'test.v1',
                'protocolCompatible': True, 'artifactSha256': sha, 'listSource': 'cached'}
        envelope = {'front': 'machine', 'outcome': 'candidate', 'exit': 0}

        def verdict(row, env=None):
            doc = dict(env if env is not None else envelope)
            doc['hostProbe'] = [row]
            return json.dumps(doc)

        cases = [
            (verdict(dict(good, ready=True)), 'ready-on-success'),
            (verdict(dict(good, binaryHash='f' * 64)), 'binaryHash-on-success'),
            (verdict(dict(good, admission='signed')), 'admission-on-success'),
            (verdict(dict(good, note='extra')), 'unknown-row-key'),
            (verdict(dict(good), dict(envelope, extra=1)), 'unknown-envelope-key'),
        ]
        seeded = self.seed_current()
        for body, name in cases:
            with self.subTest(mutation=name):
                self.script('wefton', "echo '%s'" % body)
                p = self.invoke()
                self.assertEqual(p.returncode, 0, p.stderr)
                self.assertEqual(self.log()[0]['outcome'], 'setup_failed', name)
                self.assertEqual((self.root / 'current').read_bytes(), seeded, name)
        self.script('wefton', "echo '%s'" % verdict(dict(good)))
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(self.log()[0]['outcome'], 'signed')

    def test_run_capped_kills_descendants_on_success(self):
        # A descendant that outlives a successful child is killed and
        # verified quiet before the call returns: the witness it would
        # write never appears.
        import importlib.util
        spec = importlib.util.spec_from_file_location('pipeline_success_tree', PIPE)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        witness = self.root / 'success-grandchild-survived'
        if witness.exists():
            witness.unlink()
        code, data = mod.run_capped(
            ['sh', '-c', '(sleep 3; touch "%s") & echo done' % witness],
            {}, 10, self.root / 'success.out', 1024 * 1024,
        )
        self.assertEqual(code, 0)
        self.assertEqual(data, b'done\n')
        time.sleep(3.5)
        self.assertFalse(witness.exists())

    def test_run_log_binds_validated_identifiers_only(self):
        # The run log carries only validated identifiers. A printable
        # but unvalidated runtime id never reaches the file.
        import importlib.util
        spec = importlib.util.spec_from_file_location('pipeline_outcome', PIPE)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        marker = 'MARKER-PRINTABLE-94'
        self.assertEqual(
            mod.sanitized_outcome({'runtime_id': marker, 'outcome': 'signed'})['runtime_id'],
            'invalid_runtime',
        )
        self.assertEqual(
            mod.sanitized_outcome({'runtime_id': 'test', 'version': marker, 'outcome': 'signed'})['version'],
            'unreadable',
        )
        self.assertEqual(
            mod.sanitized_outcome({'runtime_id': 'test', 'package': marker, 'outcome': 'signed'})['package'],
            'invalid_package',
        )
        self.assertEqual(
            mod.sanitized_outcome({'runtime_id': 'test', 'version': '1.1.0', 'outcome': 'signed',
                                   'package': 'pkg'})['version'],
            '1.1.0',
        )
        self.config['clis'][0]['runtime_id'] = marker
        self.write_config()
        p = self.invoke()
        self.assertEqual(p.returncode, 0, p.stderr)
        raw = sorted((self.root / 'out' / 'runs').glob('*.json'))[-1].read_bytes()
        self.assertNotIn(marker.encode(), raw)
        self.assertEqual(json.loads(raw)['outcomes'][0]['runtime_id'], 'invalid_runtime')

    def test_invalid_out_dir_is_a_coded_refusal_without_traceback(self):
        # An invalid --out-dir and a log-write failure give a coded
        # bilingual error: no traceback, no echoed path.
        marker = 'MARKER-OUTDIR-' + 'd94e'
        blocked = self.root / ('blocked-' + marker)
        blocked.write_text('a file, not a directory')
        args = [a for a in self.args]
        args[args.index(str(self.root / 'out'))] = str(blocked)
        p = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.assertEqual(p.returncode, 1, p.stderr)
        self.assertNotIn(marker.encode(), p.stdout + p.stderr)
        self.assertNotIn(b'Traceback', p.stdout + p.stderr)
        self.assertIn(b'pipeline_log_failed', p.stderr)
        self.assertIn('無法寫入執行紀錄', p.stderr.decode())

class RecheckTest(unittest.TestCase):
    """Whole-document recheck: the check job rebuilds the expected list
    itself -- verified previous with every configured block identity
    rebuilt from the committed config, committed deny, re-derived rows --
    and the whole proposed document must match. Any difference outside the
    approved changes, or a fresh row that is not the resolved version or
    is deny-listed, refuses the run before signing."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.ca_pem = None
        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(self.root)))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = 'http://127.0.0.1:%s' % self.server.server_port
        cmd('openssl', 'ecparam', '-name', 'prime256v1', '-genkey', '-noout', '-out', str(self.root / 'ec'))
        self.npmkey = base64.b64encode(cmd('openssl', 'pkey', '-in', str(self.root / 'ec'), '-pubout', '-outform', 'DER').stdout).decode()
        self.config = {'clis': [{'runtime_id': 'test', 'protocol_id': 'test.v1', 'min_version': '1.0.0', 'npm_package': 'pkg', 'vendor_evidence_kind': 'npm-registry-signature', 'npm_key': self.npmkey, 'platforms': [{'os': 'linux', 'arch': 'x86_64', 'npm_platform': 'linux-x64', 'package_root': 'package/vendor', 'executable': {'relpath': 'bin/app'}, 'helpers': [{'name': 'helper', 'relpath': 'bin/helper', 'gates_nested_sandbox_off': True}]}]}]}
        (self.root / 'config').write_text(json.dumps(self.config))
        (self.root / 'floor').write_text(json.dumps({'schema': 1, 'issued_at': '2026-01-01T00:00:00Z', 'clis': []}))
        (self.root / 'pins').write_text(json.dumps({'pins': {}}))
        (self.root / 'deny').write_text(json.dumps({'deny': []}))
        self.old_row = {'os': 'linux', 'arch': 'x86_64', 'npm_platform_version': '1.0.0-linux-x64', 'archive_sri': 'sha512-seed', 'package_root': 'package/vendor',
                        'executable': {'relpath': 'bin/app', 'sha256': '00' * 32},
                        'helpers': [{'name': 'helper', 'relpath': 'bin/helper', 'sha256': '11' * 32, 'gates_nested_sandbox_off': True}]}
        self.previous = {'schema': 1, 'sequence': 5, 'issued_at': '2026-01-01T00:00:00Z', 'expires_at': '2027-01-01T00:00:00Z', 'deny': [],
                         'clis': [{'runtime_id': 'test', 'protocol_id': 'test.v1', 'min_version': '1.0.0', 'npm_package': 'pkg', 'vendor_evidence_kind': 'npm-registry-signature',
                                   'versions': [{'version': '1.0.0', 'admission': 'signed', 'platforms': [dict(self.old_row)]}]}]}
        (self.root / 'previous').write_text(json.dumps(self.previous))
        self.script('wefton', 'ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = test && test "$RUNTIME_VERSION" = 1.1.0 && test -f "$RUNTIME_BINARY" && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" && test -f "$VENDOR_EVIDENCE_DIR/vendor.json" && test "$CANDIDATE_PROBE" = 1 && test -z "${WEFTON_RUNTIME_LIST_URL+x}" || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"test","status":"candidate","candidate":true,"admitted":false,"version":"1.1.0","protocolId":"test.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'')
        self.script('smoke', 'test "$RUNTIME_ID" = test && test "$RUNTIME_VERSION" = 1.1.0 && test -f "$RUNTIME_BINARY" && test -z "${WEFTON_RUNTIME_LIST_URL+x}"')
        self.fixture()

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()
        self.temp.cleanup()

    def script(self, name, body):
        path = self.root / name
        path.write_text('#!/bin/sh\n' + body + '\n')
        path.chmod(0o755)

    def fixture(self, version='1.1.0'):
        directory = self.root / 'pkg'
        directory.mkdir(parents=True, exist_ok=True)
        (directory / 'latest').write_text(json.dumps({'name': 'pkg', 'version': version}))
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            for name, data in [('package/vendor/bin/app', b'app'), ('package/vendor/bin/helper', b'helper')]:
                info = tarfile.TarInfo(name)
                info.mode = 0o755
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
        archive = stream.getvalue()
        archive_url, self.ca_pem, _ = self.serve_https_strict({'package.tgz': archive}, label='npm')
        integrity = 'sha512-' + base64.b64encode(hashlib.sha512(archive).digest()).decode()
        message = ('pkg@' + version + '-linux-x64:' + integrity).encode()
        signature = cmd('openssl', 'dgst', '-sha256', '-sign', str(self.root / 'ec'), input=message).stdout
        dist = {'integrity': integrity, 'tarball': archive_url + '/package.tgz', 'signatures': [{'keyid': KEYID, 'sig': base64.b64encode(signature).decode()}]}
        (directory / (version + '-linux-x64')).write_text(json.dumps({'dist': dist}))

    def test_env(self):
        env = os.environ.copy()
        if self.ca_pem is not None:
            env['SSL_CERT_FILE'] = str(self.ca_pem)
        return env

    def candidate_doc(self):
        sys.path.insert(0, str(PIPE.parent))
        try:
            import pipeline
        finally:
            sys.path.pop(0)
        now = int(time.time())
        observe = ['--current', str(self.root / 'previous'),
                   '--floor', str(self.root / 'floor'), '--config', str(self.root / 'config'),
                   '--pins', str(self.root / 'pins'), '--registry', self.url,
                   '--state', str(self.root / 'state')]
        with patch.dict(os.environ, self.test_env()), patch.object(pipeline.urllib.request, '_opener', None):
            self.assertEqual(pipeline.ci_observe_cmd(observe, now=now - 7200), 0)
            self.assertEqual(pipeline.ci_observe_cmd(observe, now=now), 0)
        p = subprocess.run(['python3', str(PIPE), 'candidate', '--current', str(self.root / 'previous'),
                            '--floor', str(self.root / 'floor'), '--config', str(self.root / 'config'),
                            '--pins', str(self.root / 'pins'), '--deny-file', str(self.root / 'deny'),
                            '--setup-cmd', str(self.root / 'wefton'), '--smoke-cmd', str(self.root / 'smoke'),
                            '--registry', self.url, '--out', str(self.root / 'candidate'),
                            '--observations', str(self.root / 'state'),
                            '--out-dir', str(self.root / 'out')],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=self.test_env())
        self.assertEqual(p.returncode, 0, p.stderr)
        return json.loads((self.root / 'candidate').read_text())

    def recheck(self, document, *extra):
        (self.root / 'candidate').write_text(json.dumps(document))
        return subprocess.run(['python3', str(PIPE), 'recheck', '--previous', str(self.root / 'previous'),
                               '--candidate', str(self.root / 'candidate'), '--floor', str(self.root / 'floor'),
                               '--config', str(self.root / 'config'), '--pins', str(self.root / 'pins'),
                               '--deny-file', str(self.root / 'deny'), '--registry', self.url,
                               '--observations', str(self.root / 'state'),
                               '--out-dir', str(self.root / 'out'), *extra],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=self.test_env())

    def serve_https_strict(self, files, label='strict'):
        # Loopback HTTPS with a CA the test Python accepts (same shape as
        # the PipelineTest helper): the manifest fetch trusts it through
        # SSL_CERT_FILE in test_env above.
        import ssl
        tls = self.root / ('tls-' + label)
        tls.mkdir()
        for name, data in files.items():
            (tls / name).write_bytes(data)
        cmd('openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-keyout', str(tls / 'ca.key'),
            '-out', str(tls / 'ca.pem'), '-days', '2', '-nodes', '-subj', '/CN=wefton-test-ca',
            '-addext', 'basicConstraints=critical,CA:TRUE', '-addext', 'keyUsage=critical,keyCertSign,cRLSign')
        cmd('openssl', 'req', '-newkey', 'rsa:2048', '-keyout', str(tls / 'srv.key'),
            '-out', str(tls / 'srv.csr'), '-nodes', '-subj', '/CN=127.0.0.1',
            '-addext', 'subjectAltName=IP:127.0.0.1')
        (tls / 'ext.cnf').write_text('subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n')
        cmd('openssl', 'x509', '-req', '-in', str(tls / 'srv.csr'), '-CA', str(tls / 'ca.pem'),
            '-CAkey', str(tls / 'ca.key'), '-CAcreateserial', '-out', str(tls / 'srv.pem'),
            '-days', '2', '-extfile', str(tls / 'ext.cnf'))
        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(tls)))
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(str(tls / 'srv.pem'), str(tls / 'srv.key'))
        server.socket = context.wrap_socket(server.socket, server_side=True)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()

        def stop():
            server.shutdown()
            server.server_close()
            thread.join()

        self.addCleanup(stop)
        return 'https://127.0.0.1:%s' % server.server_port, tls / 'ca.pem', tls

    def test_recheck_accepts_the_probed_row(self):
        doc = self.candidate_doc()
        self.assertEqual(doc['sequence'], self.previous['sequence'])
        self.assertEqual(doc['clis'][0]['versions'][-1]['version'], '1.1.0')
        p = self.recheck(doc, '--dry-run')
        self.assertEqual(p.returncode, 0, p.stderr)
        p = self.recheck(doc)
        self.assertEqual(p.returncode, 0, p.stderr)

    def test_recheck_refuses_block_field_mutations(self):
        doc = self.candidate_doc()
        cases = {
            'npm_package': lambda d: d['clis'][0].update(npm_package='@attacker/copilot'),
            'protocol_id': lambda d: d['clis'][0].update(protocol_id='attacker.protocol'),
            'evidence_kind': lambda d: d['clis'][0].update(vendor_evidence_kind='none'),
            'min_version': lambda d: d['clis'][0].update(min_version='0.0.1'),
            'empty_block': lambda d: d['clis'].append({'runtime_id': 'evil.runtime', 'protocol_id': 'evil.v1', 'min_version': '0.0.1', 'vendor_evidence_kind': 'none', 'versions': []}),
            'empty_block_for_a_configured_id': lambda d: d['clis'].append({'runtime_id': 'test', 'protocol_id': 'test.v1', 'min_version': '1.0.0', 'npm_package': 'pkg', 'vendor_evidence_kind': 'npm-registry-signature', 'versions': []}),
            'top_level_key': lambda d: d.update(extra_top_level_key=1),
        }
        for name, mutate in cases.items():
            # Both the dry run and the real CI mode refuse: the whole
            # document must equal the re-derived one either way.
            for extra in (['--dry-run'], []):
                with self.subTest(mutation=name, mode=extra or ['ci']):
                    mutated = json.loads(json.dumps(doc))
                    mutate(mutated)
                    p = self.recheck(mutated, *extra)
                    self.assertEqual(p.returncode, 1, name)
                    self.assertIn(b'pipeline refused', p.stderr, name)

    def test_previous_differs_from_config_signs_the_config_values(self):
        # The previous block carries an older evidence kind and a lower
        # minimum than the committed config. A candidate that adopts the
        # config values passes, with a summary line naming the applied
        # fields -- in dry-run and in the real CI mode.
        self.previous['clis'][0]['vendor_evidence_kind'] = 'none'
        self.previous['clis'][0].pop('npm_package')
        self.previous['clis'][0]['min_version'] = '0.9.0'
        (self.root / 'previous').write_text(json.dumps(self.previous))
        doc = json.loads(json.dumps(self.previous))
        doc['clis'][0]['vendor_evidence_kind'] = 'npm-registry-signature'
        doc['clis'][0]['min_version'] = '1.0.0'
        doc['clis'][0]['npm_package'] = 'pkg'
        for extra in (['--dry-run'], []):
            with self.subTest(mode=extra or ['ci']):
                p = self.recheck(doc, *extra)
                self.assertEqual(p.returncode, 0, p.stderr)
                self.assertIn(b'vendor block changed by config on main: test', p.stdout)
                self.assertIn(b'vendor_evidence_kind', p.stdout)
                self.assertIn(b'min_version', p.stdout)
                self.assertIn(b'npm_package', p.stdout)

    def test_candidate_keeping_the_previous_value_is_refused(self):
        # A candidate that keeps the previous signed value where the
        # config differs is refused in both modes: the committed config
        # is the single source for every configured block.
        self.previous['clis'][0]['vendor_evidence_kind'] = 'none'
        self.previous['clis'][0].pop('npm_package')
        self.previous['clis'][0]['min_version'] = '0.9.0'
        (self.root / 'previous').write_text(json.dumps(self.previous))
        doc = json.loads(json.dumps(self.previous))
        for extra in (['--dry-run'], []):
            with self.subTest(mode=extra or ['ci']):
                p = self.recheck(doc, *extra)
                self.assertEqual(p.returncode, 1, p.stderr)
                self.assertIn(b'pipeline refused', p.stderr)

    def test_candidate_block_matching_neither_previous_nor_config_is_refused(self):
        # A candidate that rewrites a signed block to a third value --
        # neither the previous identity nor the config -- is refused in
        # both modes.
        self.previous['clis'][0]['vendor_evidence_kind'] = 'none'
        self.previous['clis'][0]['min_version'] = '0.9.0'
        (self.root / 'previous').write_text(json.dumps(self.previous))
        doc = json.loads(json.dumps(self.previous))
        doc['clis'][0]['vendor_evidence_kind'] = 'meta-manifest-sha256'
        doc['clis'][0]['min_version'] = '9.9.9'
        for extra in (['--dry-run'], []):
            with self.subTest(mode=extra or ['ci']):
                p = self.recheck(doc, *extra)
                self.assertEqual(p.returncode, 1, p.stderr)
                self.assertIn(b'pipeline refused', p.stderr)

    def test_candidate_adopting_the_config_value_for_a_signed_block_is_accepted(self):
        # The committed config is the single source for every configured
        # block: a candidate that carries the config values where the
        # previous list differs passes in both modes.
        self.previous['clis'][0]['vendor_evidence_kind'] = 'none'
        self.previous['clis'][0]['min_version'] = '0.9.0'
        (self.root / 'previous').write_text(json.dumps(self.previous))
        doc = json.loads(json.dumps(self.previous))
        doc['clis'][0]['vendor_evidence_kind'] = 'npm-registry-signature'
        doc['clis'][0]['min_version'] = '1.0.0'
        for extra in (['--dry-run'], []):
            with self.subTest(mode=extra or ['ci']):
                p = self.recheck(doc, *extra)
                self.assertEqual(p.returncode, 0, p.stderr)

    def test_recheck_refuses_rewritten_row(self):
        doc = self.candidate_doc()
        doc['clis'][0]['versions'][0]['platforms'][0]['executable']['sha256'] = 'ff' * 32
        p = self.recheck(doc)
        self.assertEqual(p.returncode, 1, p.stderr)
        self.assertIn(b'pipeline refused', p.stderr)

    def test_recheck_ties_fresh_rows_to_the_resolved_version(self):
        # The registry latest is 1.1.0: a fresh row for a version that was
        # never probed is refused, even with a well-formed hash.
        doc = json.loads(json.dumps(self.previous))
        cli = doc['clis'][0]
        cli['versions'].append({'version': '9.9.9', 'admission': 'signed', 'platforms': [
            {'os': 'linux', 'arch': 'x86_64', 'npm_platform_version': '9.9.9-linux-x64',
             'archive_sri': 'sha512-x', 'package_root': 'package/vendor',
             'executable': {'relpath': 'bin/app', 'sha256': 'ab' * 32}, 'helpers': []}]})
        p = self.recheck(doc)
        self.assertEqual(p.returncode, 1, p.stderr)
        self.assertIn(b'pipeline refused', p.stderr)

    def test_recheck_refuses_deny_listed_fresh_row(self):
        doc = self.candidate_doc()
        sha = doc['clis'][0]['versions'][-1]['platforms'][0]['executable']['sha256']
        entry = {'runtime_id': 'test', 'version': '1.1.0', 'executable_sha256': sha}
        doc['deny'] = [entry]
        (self.root / 'deny').write_text(json.dumps({'deny': [entry]}))
        p = self.recheck(doc)
        self.assertEqual(p.returncode, 1, p.stderr)
        self.assertIn(b'pipeline refused', p.stderr)

    def test_recheck_accepts_a_pinned_meta_row(self):
        # A pinned meta.muse row fetches its manifest in recheck and
        # passes when the re-derived row equals the pin. Without the
        # fetch, recheck refuses with "evidence re-download failed"
        # before any comparison.
        exe = b'muse-linux-exe-bytes'
        sha = hashlib.sha256(exe).hexdigest()
        base, ca, tls = self.serve_https_strict({'muse-exe': exe})
        self.ca_pem = ca
        manifest = {'version': '1.4.28', 'artifacts': {'x86_linux': {'version': '1.4.28', 'url': base + '/muse-exe', 'sha256': sha}}}
        (tls / 'manifest.json').write_text(json.dumps(manifest))
        self.config = {'clis': [{'runtime_id': 'meta.muse', 'protocol_id': 'meta.muse.one-shot.v1', 'min_version': '1.0.0', 'vendor_evidence_kind': 'meta-manifest-sha256', 'manifest_url': base + '/manifest.json', 'platforms': [{'os': 'linux', 'arch': 'x86_64', 'manifest_artifact': 'x86_linux', 'executable': {'relpath': 'muse'}, 'helpers': []}]}]}
        (self.root / 'config').write_text(json.dumps(self.config))
        (self.root / 'pins').write_text(json.dumps({'pins': {'meta.muse': '1.4.28'}}))
        self.previous = {'schema': 1, 'sequence': 5, 'issued_at': '2026-01-01T00:00:00Z', 'expires_at': '2027-01-01T00:00:00Z', 'deny': [], 'clis': []}
        (self.root / 'previous').write_text(json.dumps(self.previous))
        self.script('wefton', 'ARTIFACT=$(sha256sum "$RUNTIME_BINARY" | cut -d" " -f1); test "$RUNTIME_ID" = meta.muse && test "$RUNTIME_VERSION" = 1.4.28 && test -f "$RUNTIME_BINARY" && test -f "$RUNTIME_LIST_FILE" && test -d "$VENDOR_EVIDENCE_DIR" && test -f "$VENDOR_EVIDENCE_DIR/vendor.json" && test "$CANDIDATE_PROBE" = 1 && test -z "${WEFTON_RUNTIME_LIST_URL+x}" || exit 9; echo \'{"front":"machine","hostProbe":[{"runtime":"meta.muse","status":"candidate","candidate":true,"admitted":false,"version":"1.4.28","protocolId":"meta.muse.one-shot.v1","protocolCompatible":true,"artifactSha256":"\'"$ARTIFACT"\'","listSource":"cached"}],"outcome":"candidate","exit":0}\'')
        self.script('smoke', 'test "$RUNTIME_ID" = meta.muse && test "$RUNTIME_VERSION" = 1.4.28 && test -f "$RUNTIME_BINARY" && test -z "${WEFTON_RUNTIME_LIST_URL+x}"')
        doc = self.candidate_doc()
        self.assertEqual(doc['clis'][0]['versions'][0]['version'], '1.4.28')
        p = self.recheck(doc)
        self.assertEqual(p.returncode, 0, p.stderr)


class ConfigDriftPayloadTest(unittest.TestCase):
    """The signed payload carries the config values: a dry run over the
    public sequence-4 fixture rebuilds every vendor block from the
    committed config, prints the drift summary, and the sequence-5
    payload carries the config evidence kind and minimum."""

    def test_dry_run_payload_over_the_sequence_4_fixture_carries_the_config_values(self):
        # The six-runtime fixture carries the floor blocks the packed floor
        # holds; its envelope signature is stale by design (re-signing needs
        # the production key) and nothing here verifies it.
        tools = PIPE.parent
        root = PIPE.parents[2]
        with tempfile.TemporaryDirectory() as td:
            out = Path(td)
            candidate = out / 'candidate.json'
            p = subprocess.run(
                ['python3', str(PIPE), 'candidate',
                 '--current', str(FIXTURES / 'ed25519-list-4-six-runtime.json'),
                 '--floor', str(root / 'crates/contracts/assets/runtime-list-floor.json'),
                 '--config', str(tools / 'clis.json'),
                 '--pins', str(tools / 'pins.json'),
                 '--deny-file', str(tools / 'deny.json'),
                 '--force-renew', 'true',
                 '--out', str(candidate), '--out-dir', str(out), '--dry-run'],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            self.assertEqual(p.returncode, 0, p.stderr)
            self.assertIn(b'vendor block changed by config on main:'
                         b' google.agy vendor_evidence_kind', p.stdout)
            previous = json.loads(base64.b64decode(
                json.loads((FIXTURES / 'ed25519-list-4-six-runtime.json').read_text())['payload']))
            (out / 'previous.json').write_text(json.dumps(previous))
            p = subprocess.run(
                ['python3', str(PIPE), 'recheck',
                 '--previous', str(out / 'previous.json'),
                 '--candidate', str(candidate),
                 '--floor', str(root / 'crates/contracts/assets/runtime-list-floor.json'),
                 '--config', str(tools / 'clis.json'),
                 '--pins', str(tools / 'pins.json'),
                 '--deny-file', str(tools / 'deny.json'),
                 '--out-dir', str(out), '--dry-run'],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            self.assertEqual(p.returncode, 0, p.stderr)
            payload = out / 'payload.json'
            p = subprocess.run(
                ['python3', str(PIPE), 'payload',
                 '--previous', str(out / 'previous.json'),
                 '--candidate', str(candidate),
                 '--out', str(payload), '--dry-run'],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            self.assertEqual(p.returncode, 0, p.stderr)
            signed = json.loads(payload.read_text())
            self.assertEqual(signed['sequence'], previous['sequence'] + 1)
            config = json.loads((tools / 'clis.json').read_text())
            wanted = {cfg['runtime_id']: cfg for cfg in config['clis']}
            by_id = {cli['runtime_id']: cli for cli in signed['clis']}
            for rid, cli in by_id.items():
                if rid not in wanted:
                    continue
                for key in ('protocol_id', 'min_version', 'vendor_evidence_kind', 'npm_package'):
                    if key in wanted[rid]:
                        self.assertEqual(cli.get(key), wanted[rid][key])
            self.assertEqual(by_id['google.agy']['vendor_evidence_kind'],
                             wanted['google.agy']['vendor_evidence_kind'])
            self.assertEqual(by_id['meta.muse']['min_version'],
                             wanted['meta.muse']['min_version'])


class CheckUsesPinnedTest(unittest.TestCase):
    """The pin check requires every `uses:` line to equal a committed lock
    entry exactly: owner/repo[/path]@40-hex-SHA with only `# v<semver>`
    after it. A format-only check passes `@v5 # was @<sha>`,
    `@<sha>-floating` and a well-formed SHA that matches no tag."""

    SCRIPT = Path(__file__).resolve().parents[1] / 'ci' / 'check-uses-pinned.sh'
    LOCK = Path(__file__).resolve().parents[1] / 'ci' / 'action-pins.lock'
    SHA = 'fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09'

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.lock = self.root / 'lock'
        self.lock.write_text('actions/checkout v5.1.0 %s\n' % self.SHA)

    def tearDown(self):
        self.temp.cleanup()

    def check(self, workflow_text, lock=None):
        workflow = self.root / 'workflow.yml'
        workflow.write_text(workflow_text)
        return subprocess.run(['sh', str(self.SCRIPT), str(workflow),
                               str(self.LOCK if lock is None else lock)],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def line(self, ref, comment=' # v5.1.0'):
        return '- uses: actions/checkout@%s%s\n' % (ref, comment)

    def test_accepts_the_committed_workflow_and_lock(self):
        root = Path(__file__).resolve().parents[3]
        p = subprocess.run(['sh', str(self.SCRIPT),
                            str(root / '.github/workflows/runtime-list.yml'),
                            str(self.LOCK)],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.assertEqual(p.returncode, 0, p.stderr)

    def test_accepts_a_pin_without_a_comment(self):
        p = self.check(self.line(self.SHA, ''), lock=self.lock)
        self.assertEqual(p.returncode, 0, p.stderr)

    def test_refuses_floating_tag_with_sha_comment(self):
        p = self.check(self.line('v5', ' # was @%s' % self.SHA), lock=self.lock)
        self.assertEqual(p.returncode, 1, p.stdout)
        self.assertIn(b'check-uses-pinned', p.stderr)

    def test_refuses_sha_suffixed_ref(self):
        p = self.check(self.line(self.SHA + '-floating'), lock=self.lock)
        self.assertEqual(p.returncode, 1, p.stdout)

    def test_refuses_short_sha(self):
        p = self.check(self.line('fbc6f399'), lock=self.lock)
        self.assertEqual(p.returncode, 1, p.stdout)

    def test_refuses_bare_tags(self):
        for ref in ('v5', 'v5.1.0', 'main'):
            with self.subTest(ref=ref):
                p = self.check(self.line(ref), lock=self.lock)
                self.assertEqual(p.returncode, 1, ref)

    def test_refuses_a_well_formed_sha_not_in_the_lock(self):
        p = self.check(self.line('a' * 40), lock=self.lock)
        self.assertEqual(p.returncode, 1, p.stdout)
        self.assertIn(b'not in', p.stderr)

    def test_refuses_a_tag_comment_mismatch(self):
        lock = self.root / 'other-lock'
        lock.write_text('actions/checkout v4.0.0 %s\n' % self.SHA)
        p = self.check(self.line(self.SHA), lock=lock)
        self.assertEqual(p.returncode, 1, p.stdout)

    def test_refuses_a_floating_tag_in_every_uses_spelling(self):
        # The `uses` key parses in every YAML spelling, so a floating
        # tag is refused however it is written: quoted, a space before
        # the colon, or a flow mapping.
        lines = [
            '- "uses": actions/checkout@v5 # v5.1.0\n',
            "- 'uses': actions/checkout@v5 # v5.1.0\n",
            '- uses : actions/checkout@v5 # v5.1.0\n',
            '- {uses: actions/checkout@v5}\n',
        ]
        for text in lines:
            with self.subTest(spelling=text.strip()):
                p = self.check(text, lock=self.lock)
                self.assertEqual(p.returncode, 1, p.stdout)
                self.assertIn(b'check-uses-pinned', p.stderr)

    def test_accepts_a_pin_in_every_uses_spelling(self):
        # An exact lock match passes however the `uses` key is spelled,
        # so the wider parsing never blocks a pinned workflow.
        lines = [
            '- "uses": actions/checkout@%s # v5.1.0\n' % self.SHA,
            "- 'uses': actions/checkout@%s # v5.1.0\n" % self.SHA,
            '- uses : actions/checkout@%s # v5.1.0\n' % self.SHA,
            '- {uses: actions/checkout@%s}\n' % self.SHA,
            '- {uses: actions/checkout@%s} # v5.1.0\n' % self.SHA,
        ]
        for text in lines:
            with self.subTest(spelling=text.strip()):
                p = self.check(text, lock=self.lock)
                self.assertEqual(p.returncode, 0, p.stderr)


class CheckSequenceTest(unittest.TestCase):
    """Publish recognises every accepted list form: a plain body, an
    Ed25519-signed envelope (wefton-cli-list-1/-2, the bootstrap and
    break-glass shape) and a keyless envelope. The sequence is read from
    the signed body of any recognised form; an unknown form is refused
    with a clear line."""

    SCRIPT = Path(__file__).resolve().parents[1] / 'ci' / 'check-sequence.py'

    def setUp(self):
        import shutil
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        for name in ('ed25519-list-4.json', 'keyless-list-4.json', 'keyless-list-5.json'):
            shutil.copy(FIXTURES / name, self.root / name)
        body = json.loads(base64.b64decode(json.loads(
            (self.root / 'ed25519-list-4.json').read_text())['payload']))
        body['sequence'] = 5
        (self.root / 'plain-5.json').write_text(json.dumps(body))
        body['sequence'] = 4
        (self.root / 'plain-4.json').write_text(json.dumps(body))

    def tearDown(self):
        self.temp.cleanup()

    def check(self, live, incoming, *extra):
        return subprocess.run(['python3', str(self.SCRIPT), '--live', str(self.root / live),
                               '--incoming', str(self.root / incoming), *extra],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def test_accepts_the_ed25519_bootstrap_list(self):
        # The live branch tip is the sequence-4 Ed25519-signed list, and
        # the incoming list is the keyless sequence 5.
        for live in ('ed25519-list-4.json', 'keyless-list-4.json', 'plain-4.json'):
            with self.subTest(live=live):
                p = self.check(live, 'keyless-list-5.json')
                self.assertEqual(p.returncode, 0, p.stderr)
                self.assertIn(b'sequence 4 -> 5', p.stdout)

    def test_accepts_a_plain_incoming_list(self):
        p = self.check('ed25519-list-4.json', 'plain-5.json')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn(b'sequence 4 -> 5', p.stdout)

    def test_dry_run_prints_would_publish(self):
        p = self.check('ed25519-list-4.json', 'keyless-list-5.json', '--dry-run')
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn(b'would publish sequence 5', p.stdout)

    def test_refuses_an_equal_or_lower_sequence(self):
        p = self.check('ed25519-list-4.json', 'keyless-list-4.json')
        self.assertEqual(p.returncode, 1, p.stderr)
        self.assertIn(b'not above live 4', p.stderr)
        p = self.check('keyless-list-5.json', 'keyless-list-4.json')
        self.assertEqual(p.returncode, 1, p.stderr)

    def test_refuses_an_unknown_form_with_a_clear_line(self):
        (self.root / 'unknown.json').write_text(json.dumps({'envelope': 'v9'}))
        p = self.check('ed25519-list-4.json', 'unknown.json')
        self.assertEqual(p.returncode, 1, p.stderr)
        self.assertIn(b'unrecognized list file', p.stderr)
        self.assertIn(b'unknown.json', p.stderr)
        (self.root / 'binary.json').write_bytes(b'\x00\x01not json')
        p = self.check('binary.json', 'keyless-list-5.json')
        self.assertEqual(p.returncode, 1, p.stderr)
        self.assertIn(b'unrecognized list file', p.stderr)

    def test_refuses_an_unknown_signing_key_id(self):
        body = json.loads((self.root / 'plain-5.json').read_text())
        envelope = {'key_id': 'wefton-cli-list-9',
                    'payload': base64.b64encode(json.dumps(body).encode()).decode(),
                    'signature': base64.b64encode(b'not-a-signature').decode()}
        (self.root / 'other-key.json').write_text(json.dumps(envelope))
        p = self.check('ed25519-list-4.json', 'other-key.json')
        self.assertEqual(p.returncode, 1, p.stderr)
        self.assertIn(b'unrecognized list file', p.stderr)


if __name__ == '__main__':
    unittest.main()
