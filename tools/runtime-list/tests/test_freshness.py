from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
import freshness
import pipeline


class FreshnessTest(unittest.TestCase):
    def test_bad_rows_and_failed_blame_keep_later_vendors_visible(self):
        rows = [{'runtime_id': f'cli{i}', 'min_version': '1.0.0',
                 'versions': [{'version': '1.0.0', 'admission': 'signed',
                               'platforms': [{'os': 'linux', 'arch': 'x86_64'}]}]}
                for i in range(6)]
        floor = {'schema': 1, 'clis': rows}
        rows[0]['versions'][0]['version'] = 'invalid'
        rows[1]['versions'] = []
        config = {'clis': [{'runtime_id': 'missing'}] +
                  [{'runtime_id': c['runtime_id']} for c in rows]}
        raw = json.dumps(floor, separators=(',', ':')).encode()
        output = io.StringIO()
        with (patch.object(sys, 'argv', ['freshness.py', '--live', 'saved']),
              patch.object(pipeline, 'ci_read_bytes', return_value=raw),
              patch.object(pipeline, 'ci_read_json', return_value=config),
              patch.object(freshness, 'newest', return_value='1.0.0'),
              patch.object(subprocess, 'check_output', side_effect=[
                  subprocess.TimeoutExpired('git', 15), subprocess.CalledProcessError(1, 'git'),
                  'missing timestamp', 'committer-time 1\n']),
              redirect_stdout(output)):
            self.assertEqual(freshness.main(), 1)
        lines = output.getvalue().splitlines()[1:]
        self.assertEqual([line.split()[0] for line in lines],
                         [c['runtime_id'] for c in config['clis']])
        self.assertTrue(all('failed' in line for line in lines[:-1]), lines)
        self.assertTrue(all('age lookup failed' in line for line in lines[3:6]), lines)
        self.assertEqual(lines[-1].split()[1:4], ['1.0.0'] * 3)
        self.assertNotIn('failed', lines[-1])

    def test_blame_uses_the_selected_runtime_even_with_reordered_keys(self):
        floor = ('{"clis":[{"runtime_id":"first","versions":[{"version":"1.2.3"}]},\n'
                 '{"versions":[{"version":\n "1.2.3"}],"runtime_id":"second"}]}')
        offset = freshness.version_offsets(floor)['second', '1.2.3']
        with patch.object(subprocess, 'check_output', return_value='committer-time 1\n') as git:
            self.assertEqual(freshness.age_days(floor, offset, 86401), 1)
            self.assertIn('3,3', git.call_args.args[0])
            self.assertEqual(git.call_args.kwargs['input'], floor)

    def test_bad_floor_does_not_silently_fail_or_skip_the_table(self):
        config = {'clis': [{'runtime_id': 'configured'}]}
        for raw in (b'{', b'{"schema":1,"clis":[{"runtime_id":"orphan"}]}'):
            output = io.StringIO()
            with (self.subTest(raw=raw), redirect_stdout(output),
                  patch.object(sys, 'argv', ['freshness.py', '--live', 'saved']),
                  patch.object(pipeline, 'ci_read_bytes', return_value=raw),
                  patch.object(pipeline, 'ci_read_json', return_value=config),
                  patch.object(freshness, 'newest') as newest):
                self.assertEqual(freshness.main(), 1)
                self.assertIn('configured', output.getvalue())
                if b'orphan' in raw:
                    self.assertIn('orphan: embedded version lookup failed', output.getvalue())
                newest.assert_not_called()

    def test_threshold_requires_both_age_and_lag(self):
        self.assertFalse(freshness.overdue('1.9.0', '1.10.0', 14))
        self.assertTrue(freshness.overdue('1.9.0', '1.10.0', 15))
        self.assertFalse(freshness.overdue('1.10.0', '1.10.0', 60))
        self.assertFalse(freshness.overdue('1.10.0', '1.9.0', 60))

    def test_vendor_lookup_uses_exact_package(self):
        with patch.object(pipeline, 'fetch', return_value=b'{"name":"other","version":"2.0.0"}') as fetch:
            with self.assertRaises(ValueError):
                pipeline.npm_latest('https://registry.npmjs.org', '@github/copilot')
            fetch.assert_called_once_with('https://registry.npmjs.org/@github/copilot/latest',
                                          limit=pipeline.DOC_LIMIT)

    def test_signed_tip_behind_floor_requires_observation(self):
        floor = pipeline.ci_read_json(ROOT / 'floor.json')
        config = pipeline.ci_read_json(ROOT / 'clis.json')
        prior = pipeline.ci_read_document(ROOT / 'tests/fixtures/ed25519-list-5.json')
        before = freshness.versions(prior)
        pipeline.ci_guard_effective(prior, floor, config)
        self.assertEqual(freshness.versions(prior), before)
        with patch.object(pipeline, 'ci_latest_for', return_value=('0.180.0', None)):
            rows = list(pipeline.workflow_measurements({'clis': config['clis'][:1]},
                                                       {}, prior, floor, None))
        self.assertTrue(any(v == '0.180.0' and plat['os'] == 'linux' and head is None
                            for _, plat, v, head, _ in rows))
        prior['clis'][0]['min_version'] = '0.0.1'
        with self.assertRaises(ValueError):
            pipeline.ci_guard_effective(prior, floor, config)
