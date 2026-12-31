"""The npm package is not the native pi binary selected by setup fetch."""
import importlib.util
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import patch

path = Path(__file__).resolve().parents[1] / 'pipeline.py'
spec = importlib.util.spec_from_file_location('pi_pipeline', path)
pipeline = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pipeline)

class PiCandidateBoundary(unittest.TestCase):
    def test_npm_package_without_verified_dependency_closure_is_not_signed(self):
        cfg = {'runtime_id': 'pi.pi', 'vendor_evidence_kind': 'npm-registry-signature',
               'npm_package': '@earendil-works/pi-coding-agent'}
        platform = {'os': 'linux', 'arch': 'x86_64', 'npm_platform': 'linux-x64'}
        with patch.object(pipeline, 'fetch', side_effect=AssertionError('must refuse before network')):
            self.assertEqual(pipeline.candidate(cfg, platform, '1.10.0', SimpleNamespace(registry='https://registry.npmjs.org'), Path('.')),
                             ('no_evidence', None))
