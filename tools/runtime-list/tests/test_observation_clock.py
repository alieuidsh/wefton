import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from observation_clock import observe, failed, event


class ObservationClockTest(unittest.TestCase):
    def test_two_identical_observations_and_changed_artifact(self):
        a = ('1.0', 'https://example.test/a', 5, 'a' * 128)
        b = ('1.0', 'https://example.test/a', 5, 'b' * 128)
        state, accepted = observe(None, a, 100)
        self.assertFalse(accepted)
        state, accepted = observe(state, a, 7299)
        self.assertFalse(accepted)
        state, accepted = observe(state, a, 7300)
        self.assertTrue(accepted)
        state, accepted = observe(state, a, 7301)
        self.assertTrue(accepted)
        self.assertEqual(state['confirmed_at'], 7300)
        state, accepted = observe(state, b, 7301)
        self.assertFalse(accepted)
        self.assertEqual(state['first_seen'], 7301)
        state, accepted = observe(state, b, 14501)
        self.assertTrue(accepted)

    def test_quiet_events_and_backoff(self):
        a = ('1', 'https://example.test/a', 1, 'a' * 128)
        state, _ = observe(None, a, 0)
        state, _ = observe(state, a, 7200)
        self.assertEqual(state['next_look'], 7200 + 43200)
        self.assertEqual(event(state, 7600)['next_look'], 7600)
        self.assertEqual(event(state, 7250)['next_look'], state['next_look'])
        state = failed(state, 8000)
        self.assertGreater(state['next_look'], 8000)
        self.assertEqual(state['first_seen'], 0)

    def test_interval_adapts_to_time_since_release(self):
        from observation_clock import interval_for_age
        self.assertEqual(interval_for_age(0), 2 * 3600)
        self.assertEqual(interval_for_age(7 * 86400), 12 * 3600)
        self.assertEqual(interval_for_age(28 * 86400), 24 * 3600)
        self.assertEqual(interval_for_age(100 * 86400), 24 * 3600)
        with self.assertRaises(ValueError):
            interval_for_age(-1)

    def test_recent_change_shortens_spacing_after_confirmation(self):
        a = ('1', 'https://example.test/a', 1, 'a' * 128)
        b = ('2', 'https://example.test/b', 1, 'b' * 128)
        state, _ = observe(None, a, 0)
        state, _ = observe(state, a, 7200)
        state, _ = observe(state, b, 8000)
        state, accepted = observe(state, b, 15200)
        self.assertTrue(accepted)
        self.assertLess(state['next_look'] - 15200, 3 * 3600)

    def test_damaged_or_future_state_restarts_observation(self):
        a = ('1', 'https://example.test/a', 1, 'a' * 128)
        for old in ({}, {'last_seen': 999999}, {'last_seen': 'bad'}):
            state, accepted = observe(old, a, 50)
            self.assertFalse(accepted)
            self.assertEqual(state['first_seen'], 50)

    def test_invalid_artifact_cannot_become_an_observation(self):
        for artifact in (('', 'https://example.test/a', 1, 'a' * 128),
                         ('1', 'https://example.test/a', 0, 'a' * 128),
                         ('1', 'https://example.test/a', 1, 'bad')):
            with self.assertRaises(ValueError):
                observe(None, artifact, 0)

    def test_persisted_state_survives_reload_and_damage_restarts(self):
        import tempfile
        from observation_clock import load_state, save_state
        a = ('1', 'https://example.test/a', 1, 'a' * 128)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'observations.json'
            self.assertEqual(load_state(path), {})
            state, accepted = observe(None, a, 100)
            save_state(path, {'xai.grok': state})
            state, accepted = observe(load_state(path)['xai.grok'], a, 7300)
            self.assertTrue(accepted)
            path.write_text('{')
            self.assertEqual(load_state(path), {})

    def test_due_checks_next_look_and_damaged_state(self):
        from observation_clock import due
        a = ('1', 'https://example.test/a', 1, 'a' * 128)
        state, _ = observe(None, a, 100)
        self.assertFalse(due(state, 7299))
        self.assertTrue(due(state, 7300))
        self.assertTrue(due({}, 100))
        self.assertTrue(due(state, 99))

    def test_qualification_requires_matching_state_two_looks(self):
        from observation_clock import qualified
        a = ('1', 'https://example.test/a', 1, 'a' * 128)
        b = ('1', 'https://example.test/a', 1, 'b' * 128)
        state, _ = observe(None, a, 100)
        self.assertFalse(qualified(state, a, 100))
        state, _ = observe(state, a, 7300)
        self.assertTrue(qualified(state, a, 7300))
        self.assertFalse(qualified(state, b, 7300))
        self.assertFalse(qualified(state, a, 7299))

    def test_sha256_manifest_evidence_can_be_confirmed(self):
        artifact = ('1.5.4-R1.1', 'https://lookaside.facebook.com/muse', 539285880, 'a' * 64)
        state, accepted = observe(None, artifact, 0)
        self.assertFalse(accepted)
        state, accepted = observe(state, artifact, 7200)
        self.assertTrue(accepted)

    def test_older_branch_state_cannot_preserve_confirmation(self):
        from observation_clock import discard_older
        a = ('1', 'https://example.test/a', 1, 'a' * 128)
        old, _ = observe(None, a, 0)
        old, _ = observe(old, a, 7200)
        newer, _ = observe(old, a, 50400)
        self.assertEqual(discard_older({'r':old}, {'r':newer}), {})
        self.assertEqual(discard_older({'r':newer}, {'r':old}), {'r':newer})
        self.assertEqual(discard_older({'r':old}, None), {})

    def test_workflow_checks_previous_branch_state_before_observing(self):
        workflow = (Path(__file__).resolve().parents[3] / '.github/workflows/runtime-list.yml').read_text()
        self.assertIn('FETCH_HEAD^:observation-state.json', workflow)
        self.assertIn('state_guard.py observation-state.json previous-state.json', workflow)

    def test_new_record_cannot_begin_confirmed(self):
        from observation_clock import discard_older
        a = ('1', 'https://example.test/a', 1, 'a' * 128)
        state, _ = observe(None, a, 0)
        state, _ = observe(state, a, 7200)
        self.assertEqual(discard_older({'r':state}, {}), {})

    def test_branch_state_cannot_forge_earlier_first_seen_or_new_confirmed_artifact(self):
        from observation_clock import discard_older
        a = ('1', 'https://example.test/a', 1, 'a' * 128)
        previous, _ = observe(None, a, 100)
        forged = dict(previous, first_seen=0, last_seen=7300, confirmed=True)
        self.assertEqual(discard_older({'r':forged}, {'r':previous}), {})
        changed = dict(previous, artifact=['2', 'https://example.test/b', 1, 'b'*128], last_seen=7300, confirmed=True)
        self.assertEqual(discard_older({'r':changed}, {'r':previous}), {})

    def test_changed_artifact_records_difference_without_echoing_input(self):
        a = ('1', 'https://example.test/a', 1, 'a' * 128)
        b = ('1', 'https://example.test/a', 1, 'b' * 128)
        state, _ = observe(None, a, 0)
        state, _ = observe(state, b, 7200)
        self.assertEqual(state['last_difference'], 'artifact_changed')
