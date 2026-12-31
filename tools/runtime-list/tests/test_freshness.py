from pathlib import Path
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
import freshness
import pipeline


class FreshnessTest(unittest.TestCase):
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
