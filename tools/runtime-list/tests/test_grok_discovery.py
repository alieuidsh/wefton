import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('grok_discovery', Path(__file__).resolve().parents[1] / 'grok_discovery.py')
grok = importlib.util.module_from_spec(spec)
spec.loader.exec_module(grok)

class GrokDiscoveryTest(unittest.TestCase):
    def test_exact_pointer_and_version(self):
        self.assertEqual(grok.parse_pointer(b'2.0.25\n'), '2.0.25')
        for value in (b'1.0.116', b'2.0.25/../../evil', b'2.0.25\n2.0.26', b'2.0.25-rc1', b'02.0.25'):
            with self.subTest(value=value), self.assertRaises(ValueError):
                grok.parse_pointer(value)
        self.assertEqual(grok.artifact_url('2.0.25'), 'https://x.ai/cli/unified/agent-host-2.0.25-linux-x86_64')
        with self.assertRaises(ValueError):
            grok.artifact_url('2.0.25/evil')

    def test_seven_days_from_first_observation_and_clock_rollback(self):
        state, ready = grok.observe(None, '2.0.25', 100)
        self.assertFalse(ready)
        state, ready = grok.observe(state, '2.0.25', 100 + 7 * 86400 - 1)
        self.assertFalse(ready)
        state, ready = grok.observe(state, '2.0.25', 100 + 7 * 86400)
        self.assertTrue(ready)
        with self.assertRaises(ValueError): grok.observe(state, '2.0.25', 99)
        state, ready = grok.observe(state, '2.0.26', 100 + 7 * 86400)
        self.assertFalse(ready)
        with self.assertRaises(ValueError): grok.observe(state, '2.0.25', 100 + 7 * 86400 + 1)

class PipelineDiscoveryTest(unittest.TestCase):
    def test_candidate_remains_blocked_even_when_pinned(self):
        spec = importlib.util.spec_from_file_location('pipeline', Path(__file__).resolve().parents[1] / 'pipeline.py')
        pipeline = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(pipeline)
        cfg = {'runtime_id': 'xai.grok', 'vendor_evidence_kind': 'none'}
        result, outcome = pipeline.ci_latest_for(cfg, {'xai.grok': '1.0.116'}, None)
        self.assertIsNone(result)
        self.assertEqual(outcome['outcome'], 'no_evidence')

class ObservationFileTest(unittest.TestCase):
    def test_observations_persist_and_never_authorize(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory) / 'grok.json'
            fetch = lambda url: b'2.0.25\n' if url == grok.POINTER else self.fail(url)
            first = grok.poll(state, 100, fetch)
            self.assertFalse(first['mature'])
            self.assertEqual(first['artifact_url'], 'https://x.ai/cli/unified/agent-host-2.0.25-linux-x86_64')
            second = grok.poll(state, 100 + 7 * 86400, fetch)
            self.assertTrue(second['mature'])
            self.assertFalse(second['authorized'])
            with self.assertRaises(ValueError): grok.poll(state, 101, fetch)
            before = state.read_bytes()
            with self.assertRaises(ValueError): grok.poll(state, 100 + 8 * 86400, lambda _: b'1.0.116')
            self.assertEqual(state.read_bytes(), before)

class WorkflowObservationTest(unittest.TestCase):
    def test_workflow_reports_observation_without_signing_it(self):
        workflow = (Path(__file__).resolve().parents[3] / '.github/workflows/runtime-list.yml').read_text()
        self.assertIn('tools/runtime-list/grok_discovery.py --state', workflow)
        self.assertIn('name: grok-pointer-observation', workflow)

class ArtifactMeasurementTest(unittest.TestCase):
    def test_mature_measurement_is_fixed_bounded_and_not_authority(self):
        import hashlib, base64
        result = grok.measure_artifact('2.0.25', True, lambda url, limit: b'fixture')
        self.assertEqual(result['url'], grok.artifact_url('2.0.25'))
        self.assertEqual(result['size'], 7)
        self.assertEqual(result['sri'], 'sha512-' + base64.b64encode(hashlib.sha512(b'fixture').digest()).decode())
        self.assertFalse(result['authorized'])
        with self.assertRaises(ValueError): grok.measure_artifact('2.0.25', False, lambda *_: b'fixture')
        with self.assertRaises(ValueError): grok.measure_artifact('1.0.116', True, lambda *_: b'fixture')
        with self.assertRaises(ValueError): grok.measure_artifact('2.0.25', True, lambda *_: b'')

class ArtifactStagingTest(unittest.TestCase):
    def test_stages_exact_measured_bytes_without_overwrite(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / 'grok'
            result = grok.measure_artifact('2.0.25', True, lambda *_: b'fixture', destination=target)
            self.assertEqual(target.read_bytes(), b'fixture')
            self.assertEqual(result['size'], target.stat().st_size)
            with self.assertRaises(FileExistsError):
                grok.measure_artifact('2.0.25', True, lambda *_: b'evil', destination=target)
            self.assertEqual(target.read_bytes(), b'fixture')

    def test_empty_candidate_leaves_no_staged_file(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / 'grok'
            with self.assertRaises(ValueError):
                grok.measure_artifact('2.0.25', True, lambda *_: b'', destination=target)
            self.assertFalse(target.exists())

class MeasuredObservationTest(unittest.TestCase):
    def test_same_measured_artifact_twice_qualifies_changed_bytes_restart(self):
        version = '2.0.25'
        def measurement(data):
            return grok.measure_artifact(version, True, lambda *_: data)
        state, eligible = grok.observe_measurement(None, version, measurement(b'one'), 100)
        self.assertFalse(eligible)
        state, eligible = grok.observe_measurement(state, version, measurement(b'two'), 7300)
        self.assertFalse(eligible)
        state, eligible = grok.observe_measurement(state, version, measurement(b'two'), 14500)
        self.assertTrue(eligible)

    def test_measured_poll_persists_without_authorizing(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'state.json'
            pointer = lambda _: b'2.0.25'
            measure = lambda version: grok.measure_artifact(version, True, lambda *_: b'fixture')
            self.assertFalse(grok.poll_measured(path, 100, pointer, measure)['eligible'])
            result = grok.poll_measured(path, 7300, pointer, measure)
            self.assertTrue(result['eligible'])
            self.assertFalse(result['authorized'])

class DurableObservationWorkflowTest(unittest.TestCase):
    def test_workflow_persists_observations_separately_from_signed_list(self):
        workflow = (Path(__file__).resolve().parents[3] / '.github/workflows/runtime-list.yml').read_text()
        self.assertIn('FETCH_HEAD:observation-state.json', workflow)
        self.assertIn('git -C published-state add observation-state.json', workflow)
        self.assertIn('observation-state.json to runtime-list', workflow)

class DuePollTest(unittest.TestCase):
    def test_not_due_does_not_fetch_artifact_or_pointer(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'state.json'
            pointer = lambda _: b'2.0.25'
            measure = lambda version: grok.measure_artifact(version, True, lambda *_: b'fixture')
            grok.poll_measured(path, 100, pointer, measure)
            result = grok.poll_measured(path, 101, lambda _: self.fail('unexpected pointer'),
                                        lambda _: self.fail('unexpected artifact'))
            self.assertFalse(result['looked'])

    def test_failed_fetch_backs_off_without_counting_a_success(self):
        import tempfile, json
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'state.json'
            measure = lambda version: grok.measure_artifact(version, True, lambda *_: b'fixture')
            grok.poll_measured(path, 100, lambda _: b'2.0.25', measure)
            def unavailable(_):
                raise OSError('offline')
            result = grok.poll_measured(path, 7300, unavailable, measure)
            self.assertEqual(result['error'], 'look_failed')
            state = json.loads(path.read_text())['xai.grok']
            self.assertEqual(state['last_seen'], 100)
            self.assertGreater(state['next_look'], 7300)

class StateCompareAndSwapTest(unittest.TestCase):
    def test_state_publication_checks_live_tip(self):
        workflow = (Path(__file__).resolve().parents[3] / '.github/workflows/runtime-list.yml').read_text()
        self.assertIn('base_tip=$(git rev-parse FETCH_HEAD)', workflow)
        self.assertIn('steps.observe.outputs.base_tip', workflow)
        self.assertIn('git -C published-state rev-parse HEAD', workflow)

    def test_candidate_and_recheck_bind_same_observation_tip(self):
        workflow = (Path(__file__).resolve().parents[3] / '.github/workflows/runtime-list.yml').read_text()
        self.assertGreaterEqual(workflow.count('needs.observe.outputs.tip'), 2)
        self.assertGreaterEqual(workflow.count('git rev-parse FETCH_HEAD'), 3)

class MeasuredObservationCliTest(unittest.TestCase):
    def test_measured_observation_cli_exits_zero(self):
        import json
        import subprocess
        import sys
        import tempfile
        import time
        script = Path(__file__).resolve().parents[1] / 'grok_discovery.py'
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory) / 'state.json'
            state.write_text(json.dumps({'xai.grok.retry': {'until': int(time.time()) + 3600}}))
            done = subprocess.run(
                [sys.executable, '-B', str(script), '--state', str(state),
                 '--measured-observation', '--event', 'schedule'],
                capture_output=True, text=True, timeout=120,
            )
        self.assertEqual(done.returncode, 0, done.stderr)
        body = json.loads(done.stdout)
        self.assertFalse(body['authorized'])
        self.assertFalse(body['eligible'])
        self.assertFalse(body['looked'])

class EventPollTest(unittest.TestCase):
    def test_event_requests_new_look_after_coalescing(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'state.json'
            calls = []
            def pointer(url):
                calls.append(url)
                return b'2.0.25'
            measure = lambda version: grok.measure_artifact(version, True, lambda *_: b'fixture')
            grok.poll_measured(path, 0, pointer, measure)
            grok.poll_measured(path, 100, pointer, measure, force_event=True)
            self.assertEqual(len(calls), 1)
            grok.poll_measured(path, 400, pointer, measure, force_event=True)
            self.assertEqual(len(calls), 2)
