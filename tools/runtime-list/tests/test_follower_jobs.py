"""The follower in job order: one writer of observation-state.json.

The observe job makes the vanished and replaces sightings and commits
the state; the candidate job only reads them; the recheck job confirms
by its own look. These tests run the jobs in the order and with the
files the workflow hands over: every run starts from the committed
file.
"""
import functools
import hashlib
import http.server
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

PIPE = Path(__file__).resolve().parents[1] / 'pipeline.py'
sys.path.insert(0, str(PIPE.parent))
import pipeline


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def gone_404(url):
    return 404


class FollowerJobOrderTest(unittest.TestCase):
    # The reviewer's four runs, 13 hours apart, every address 404: the
    # first run only records the sighting, the later runs deny.
    HOUR = 3600

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Quiet, directory=str(self.root)))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.floor = {'schema': 1, 'issued_at': '2026-01-01T00:00:00Z', 'expires_at': '2100-01-01T00:00:00Z', 'clis': []}
        self.previous = {
            'schema': 1,
            'issued_at': '2026-01-01T00:00:00Z',
            'expires_at': '2100-01-01T00:00:00Z',
            'sequence': 9,
            'key_id': 'wefton-cli-list-1',
            'renewals': {'issued_at': '2026-01-01T00:00:00Z', 'expires_at': '2100-01-01T00:00:00Z'},
            'deny': [],
            'clis': [{'runtime_id': 'xai.grok', 'protocol_id': 'xai.grok.rest.v1',
                       'min_version': '1.0.0', 'vendor_evidence_kind': 'https-archive-sha512',
                       'versions': [{'version': '2.0.25', 'admission': 'signed', 'platforms': [
                           {'os': 'linux', 'arch': 'x86_64',
                            'download': {'url': 'https://x.ai/cli/unified/agent-host-2.0.25-linux-x86_64', 'size': 3},
                            'archive_sri': 'sha512-old',
                            'executable': {'relpath': 'grok', 'sha256': '0' * 64},
                            'helpers': []}]}]}],
        }
        (self.root / 'floor').write_text(json.dumps(self.floor))
        (self.root / 'previous').write_text(json.dumps(self.previous))
        (self.root / 'config').write_text(json.dumps({'clis': []}))
        (self.root / 'pins').write_text(json.dumps({'pins': {}}))
        (self.root / 'deny').write_text(json.dumps({'deny': []}))
        # The committed file every run starts from.
        (self.root / 'state').write_text(json.dumps({}))
        self.observe_args = ['--current', str(self.root / 'previous'),
                             '--floor', str(self.root / 'floor'),
                             '--config', str(self.root / 'config'),
                             '--pins', str(self.root / 'pins'),
                             '--state', str(self.root / 'state')]
        self.candidate_args = ['--current', str(self.root / 'previous'),
                               '--floor', str(self.root / 'floor'),
                               '--config', str(self.root / 'config'),
                               '--pins', str(self.root / 'pins'),
                               '--deny-file', str(self.root / 'deny'),
                               '--out', str(self.root / 'candidate'),
                               '--out-dir', str(self.root / 'out'),
                               '--observations', str(self.root / 'state')]
        self.recheck_args = ['--previous', str(self.root / 'previous'),
                             '--candidate', str(self.root / 'candidate'),
                             '--floor', str(self.root / 'floor'),
                             '--config', str(self.root / 'config'),
                             '--pins', str(self.root / 'pins'),
                             '--observations', str(self.root / 'state'),
                             '--deny-file', str(self.root / 'deny'),
                             '--out-dir', str(self.root / 'out')]

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)
        self.temp.cleanup()

    def job(self, mode, args, now):
        with patch.object(sys, 'argv', [str(PIPE), mode, *args]), patch.object(pipeline.time, 'time', return_value=now):
            self.assertEqual(pipeline.main(), 0)

    def run_jobs(self, now):
        self.assertEqual(pipeline.ci_observe_cmd(self.observe_args, now=now), 0)
        committed = json.loads((self.root / 'state').read_text())
        self.assertEqual(pipeline.ci_candidate_cmd(self.candidate_args, now=now), 0)
        candidate = json.loads((self.root / 'candidate').read_text())
        changed = candidate['deny'] != self.previous.get('deny', [])
        rechecked = None
        if changed:
            self.assertEqual(pipeline.ci_recheck_cmd(self.recheck_args, now=now), 0)
            rechecked = json.loads((self.root / 'candidate').read_text())['deny']
        return committed, candidate['deny'], rechecked

    def test_four_runs_13h_apart_all_404_end_in_deny(self):
        t0 = 1_700_000_000
        with patch.object(pipeline, '_download_status', side_effect=gone_404):
            for step in range(4):
                committed, deny, rechecked = self.run_jobs(t0 + step * 13 * self.HOUR)
                if step == 0:
                    self.assertEqual(deny, [], 'the first all-gone look only records the sighting')
                else:
                    self.assertEqual(deny, [{'runtime_id': 'xai.grok', 'version': '2.0.25'}])
                    self.assertEqual(rechecked, deny)
        first = committed['vanished/xai.grok/2.0.25']
        self.assertEqual(first['first_gone'], t0)
        self.assertEqual(first['confirmed_at'], t0 + 13 * self.HOUR)

    def test_four_workflow_runs_confirm_only_equal_looks_without_pins(self):
        rid = 'openai.codex'
        registry = 'https://registry.npmjs.org'
        package = '@openai/codex'
        cfg = {'runtime_id': rid, 'protocol_id': 'openai.codex.app-server.v1',
               'min_version': '1.0.0', 'vendor_evidence_kind': 'npm-registry-signature',
               'npm_package': package, 'platforms': [{'os': 'linux', 'arch': 'x86_64'}]}
        old, gone, transient, new = '1.0.0', '1.1.0', '1.2.0', '1.3.0'
        def row(version, body):
            return {'os': 'linux', 'arch': 'x86_64', 'archive_sri': 'sha512-fixture',
                    'npm_platform_version': version + '-linux-x64',
                    'download': {'url': f'{registry}/artifacts/{version}', 'size': len(body)},
                    'executable': {'relpath': 'codex', 'sha256': hashlib.sha256(body).hexdigest()},
                    'helpers': []}
        def version_entry(version, body):
            return {'version': version, 'admission': 'signed', 'platforms': [row(version, body)]}
        self.floor['clis'] = [{k: v for k, v in cfg.items() if k != 'platforms'}
                              | {'versions': [version_entry(old, b'original')]}]
        self.previous['clis'] = [self.floor['clis'][0]
                                | {'versions': [version_entry(old, b'original'),
                                                version_entry(gone, b'gone')]}]
        for name, value in [('previous', self.previous), ('floor', self.floor), ('config', {'clis': [cfg]})]:
            (self.root / name).write_text(json.dumps(value))
        (self.root / old).write_bytes(b'replacement')
        (self.root / transient).write_bytes(b'one look')
        (self.root / new).write_bytes(b'new release')
        fetch = pipeline.fetch
        base = f'http://127.0.0.1:{self.server.server_port}'

        def latest(config, pins, args):
            self.assertEqual(pins, {})
            return json.loads(fetch(base + '/latest'))['version'], None

        def measure(config, platform, version, args, work, **kwargs):
            try:
                data = fetch(f'{base}/{version}')
            except OSError:
                return 'yanked', None
            return 'signed', row(version, data)

        head_status = pipeline._download_status

        def status(url):
            if f'/{gone}' in url:
                return head_status(base + '/missing')
            return head_status(base + f'/{old}')

        with patch.object(pipeline, 'ci_latest_for', side_effect=latest), \
             patch.object(pipeline, 'candidate', side_effect=measure), \
             patch.object(pipeline, '_download_status', side_effect=status):
            for step, hours in enumerate((0, 2, 4, 13)):
                (self.root / 'latest').write_text(json.dumps({'version': transient if step == 0 else new}))
                now = 1_700_000_000 + hours * self.HOUR
                self.job('observe', self.observe_args, now)
                committed = (self.root / 'state').read_bytes()
                self.job('candidate', self.candidate_args, now + 1)
                next_list = json.loads((self.root / 'candidate').read_text())
                self.job('recheck', self.recheck_args, now + 2)
                self.assertEqual((self.root / 'state').read_bytes(), committed)
                versions = {v['version']: v for v in next_list['clis'][0]['versions']}
                self.assertNotIn(transient, versions)
                self.assertEqual(new in versions, step >= 2)
                platforms = versions[old]['platforms']
                self.assertEqual(len(platforms), 1 if step == 0 else 2)
                if step >= 1:
                    self.assertEqual(platforms[1]['replaces'], platforms[0]['executable']['sha256'])
                self.assertEqual(next_list['deny'], [{'runtime_id': rid, 'version': gone}] if step == 3 else [])
                (self.root / 'previous').write_text(json.dumps(next_list))


class IncompleteGateTest(unittest.TestCase):
    # pipeline.py refuses to make a candidate in which a newly attached
    # codex, muse or agy row lacks url, size, archive digest or
    # executable digest for linux x86_64; the message names the row.
    def row(self, **over):
        row = {'os': 'linux', 'arch': 'x86_64',
               'download': {'url': 'https://example.invalid/x.tgz', 'size': 8},
               'archive_sri': 'sha512-' + 'a' * 86,
               'executable': {'relpath': 'x', 'sha256': 'b' * 64},
               'helpers': []}
        row.update(over)
        return row

    def test_complete_rows_pass(self):
        for rid in ('openai.codex', 'meta.muse', 'google.agy'):
            self.assertIsNone(pipeline.incomplete_install_row(rid, '1.0.0', self.row()))

    def test_each_gap_names_the_row(self):
        cases = [
            ({'download': {}}, 'lacks a download url'),
            ({'download': {'url': '', 'size': 8}}, 'lacks a download url'),
            ({'download': {'url': 'https://example.invalid/x.tgz', 'size': 0}}, 'lacks a download size'),
            ({'archive_sri': ''}, 'lacks an archive digest'),
            ({'executable': {'relpath': 'x', 'sha256': 'zzz'}}, 'lacks an executable digest'),
        ]
        for patch, fragment in cases:
            message = pipeline.refuse_incomplete_rows([('meta.muse', '1.4.28', self.row(**patch))])
            self.assertIn('meta.muse 1.4.28 linux/x86_64 ' + fragment, message)
            self.assertIn('不簽署候選清單', message)

    def test_other_runtimes_and_platforms_pass_through(self):
        self.assertIsNone(pipeline.refuse_incomplete_rows([('xai.grok', '1.0.0', self.row(download={}))]))
        self.assertIsNone(pipeline.refuse_incomplete_rows(
            [('meta.muse', '1.4.28', self.row(os='windows', arch='x86_64', download={}))]))
        self.assertIsNone(pipeline.refuse_incomplete_rows([]))


if __name__ == '__main__':
    unittest.main()
