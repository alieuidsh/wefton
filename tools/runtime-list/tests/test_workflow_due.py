import importlib.util
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
spec = importlib.util.spec_from_file_location('workflow_due', ROOT / 'workflow_due.py')
due = importlib.util.module_from_spec(spec)
spec.loader.exec_module(due)

class WorkflowDueTest(unittest.TestCase):
    def test_due_quiet_change_and_failure(self):
        state, looked = due.observe_pointer(None, 100, lambda: '1.0.0')
        self.assertTrue(looked)
        state, looked = due.observe_pointer(state, 101, lambda: self.fail('early'))
        self.assertFalse(looked)
        state, looked = due.observe_pointer(state, 43300, lambda: '1.0.1')
        self.assertTrue(looked)
        self.assertEqual(state['next_look'], 50500)
        def fail():
            raise OSError('offline')
        state, looked = due.observe_pointer(state, 50500, fail)
        self.assertFalse(looked)
        self.assertEqual(state['version'], '1.0.1')
        self.assertGreater(state['next_look'], 50500)

    def test_manual_or_push_forces_work_and_expiry_renews(self):
        self.assertTrue(due.should_run(False, 'push', False))
        self.assertTrue(due.should_run(False, 'workflow_dispatch', False))
        self.assertTrue(due.should_run(False, 'schedule', True))
        self.assertFalse(due.should_run(False, 'schedule', False))

    def test_workflow_gate_precedes_expensive_candidate(self):
        workflow = (ROOT.parents[1] / '.github/workflows/runtime-list.yml').read_text()
        self.assertIn('cron: "*/30 * * * *"', workflow)
        self.assertIn('needs.observe.outputs.should_run', workflow)
        self.assertIn('workflow_due.py --state observation-state.json', workflow)

    def test_observation_and_publication_share_one_nonexecuting_job(self):
        workflow = (ROOT.parents[1] / '.github/workflows/runtime-list.yml').read_text()
        self.assertNotIn('  publish-observation:', workflow)
        self.assertIn('persist-credentials: false', workflow)
        self.assertLess(workflow.index('workflow_due.py --state'), workflow.index('ref: ${{ env.LIST_BRANCH }}'))

    def test_muse_stable_pointer_selects_exact_matching_manifest(self):
        from types import SimpleNamespace
        from unittest.mock import patch
        import json
        cfg = {'runtime_id': 'meta.muse', 'vendor_evidence_kind': 'meta-manifest-sha256',
               'manifest_url': 'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.0-R1.1&file=manifest.json',
               'platforms': [{'manifest_artifact': 'x86_linux'}],
               'latest_url': 'https://api.meta.ai/muse-code/channels/muse-stable'}
        url = 'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.5.4-R11531.1&file=manifest.json'
        responses = {'https://api.meta.ai/muse-code/channels/muse-stable': json.dumps({'version':'1.5.4-R11531.1', 'state':'public', 'manifest_url':url}).encode(),
                     url: json.dumps({'version':'1.5.4-R11531.1'}).encode()}
        with patch.object(due.pipeline, 'fetch_vendor_metadata', side_effect=lambda address, **_: responses[address]):
            version, manifest = due.pipeline.ci_latest_for(cfg, {}, SimpleNamespace())
        self.assertEqual(version, '1.5.4-R11531.1')
        self.assertEqual(manifest['version'], version)

    def test_agy_latest_pointer_is_fixed_and_validated(self):
        from unittest.mock import patch
        with patch.object(due.pipeline, 'fetch_vendor_metadata', return_value=b'1.6.3\n') as fetch:
            self.assertEqual(due.agy_latest(), '1.6.3')
        fetch.assert_called_once_with('https://storage.googleapis.com/antigravity-public/antigravity-cli/latest')
        with patch.object(due.pipeline, 'fetch_vendor_metadata', return_value=b'1.6.3/evil'):
            with self.assertRaises(ValueError):
                due.agy_latest()

    def test_muse_manifest_observations_require_two_looks_per_platform(self):
        import hashlib
        version = '1.5.4-R1.1'
        url = f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file=muse-x86-linux'
        sha = hashlib.sha256(b'fixture').hexdigest()
        cfg = {'platforms': [{'os':'linux', 'arch':'x86_64', 'manifest_artifact':'x86_linux'}]}
        manifest = {'version':version, 'artifacts':{'x86_linux':{'url':url, 'size':7, 'checksum':sha}}}
        records = {}
        due.observe_muse(records, cfg, version, manifest, 100)
        key = 'meta.muse/linux/x86_64'
        self.assertFalse(clock_qualified(records[key], (version, url, 7, sha), 100))
        due.observe_muse(records, cfg, version, manifest, 7300)
        self.assertTrue(clock_qualified(records[key], (version, url, 7, sha), 7300))


    def test_agy_metadata_observation_requires_equal_address_size_and_hash(self):
        version = '1.6.3'
        url = f'https://storage.googleapis.com/antigravity-public/antigravity-cli/{version}-123/linux-x64/cli_linux_x64.tar.gz'
        info = {'version':version, 'url':url, 'sha512':'a' * 128}
        records = {}
        due.observe_agy(records, version, info, 100, lambda _: 123)
        self.assertFalse(clock_qualified(records['google.agy'], (version,url,123,'a'*128), 100))
        due.observe_agy(records, version, info, 7300, lambda _: 123)
        self.assertTrue(clock_qualified(records['google.agy'], (version,url,123,'a'*128), 7300))

def clock_qualified(state, artifact, now):
    import observation_clock
    return observation_clock.qualified(state, artifact, now)

class InvalidManifestTest(unittest.TestCase):
    def test_muse_nonstring_checksum_fails_closed(self):
        cfg = {'platforms': [{'os':'linux','arch':'x86_64','manifest_artifact':'x86_linux'}]}
        manifest = {'artifacts':{'x86_linux':{'url':'https://bad', 'size':7, 'checksum':9}}}
        with self.assertRaises(ValueError):
            due.observe_muse({}, cfg, '1.5.4-R1.1', manifest, 0)

    def test_agy_malformed_manifest_fails_closed(self):
        with self.assertRaises(ValueError):
            due.observe_agy({}, '1.2.3', [], 0, lambda _: 1)

class PointerEventTest(unittest.TestCase):
    def test_event_resets_due_after_coalescing(self):
        state, _ = due.observe_pointer(None, 0, lambda: '1.0.0')
        _, looked = due.observe_pointer(state, 100, lambda: '1.0.0', force_event=True)
        self.assertFalse(looked)
        _, looked = due.observe_pointer(state, 400, lambda: '1.0.0', force_event=True)
        self.assertTrue(looked)
