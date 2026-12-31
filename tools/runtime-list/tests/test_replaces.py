import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
import observation_clock as clock
spec = importlib.util.spec_from_file_location('pipeline', ROOT / 'pipeline.py')
pipeline = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pipeline)

OLD = 'a' * 64
NEW = 'b' * 64
RID = 'openai.codex'
VERSION = '0.200.0'


def row(sha, replaces=None):
    entry = {'os': 'linux', 'arch': 'x86_64',
             'executable': {'relpath': 'bin/codex', 'sha256': sha},
             'helpers': []}
    if replaces is not None:
        entry['replaces'] = replaces
    return entry


def document(rows, notes=None):
    doc = {'schema': 1, 'sequence': 1,
           'issued_at': '2026-01-01T00:00:00Z',
           'expires_at': '2099-01-01T00:00:00Z', 'deny': [],
           'clis': [{'runtime_id': RID, 'protocol_id': 'openai.codex.app-server.v1',
                     'min_version': '0.1.0',
                     'vendor_evidence_kind': 'npm-registry-signature',
                     'npm_package': '@openai/codex',
                     'versions': [{'version': VERSION, 'admission': 'signed',
                                   'platforms': rows}]}]}
    if notes is not None:
        doc['notes'] = notes
    return doc


def floor_with(rows):
    return {'schema': 1, 'issued_at': '2026-01-01T00:00:00Z',
            'clis': [{'runtime_id': RID, 'protocol_id': 'openai.codex.app-server.v1',
                      'min_version': '0.1.0',
                      'vendor_evidence_kind': 'npm-registry-signature',
                      'npm_package': '@openai/codex',
                      'versions': [{'version': VERSION, 'admission': 'signed',
                                    'platforms': rows}]}]}


def config():
    return {'clis': [{'runtime_id': RID, 'protocol_id': 'openai.codex.app-server.v1',
                      'min_version': '0.1.0',
                      'vendor_evidence_kind': 'npm-registry-signature',
                      'npm_package': '@openai/codex',
                      'platforms': [{'os': 'linux', 'arch': 'x86_64'}]}]}


class ReplacesTest(unittest.TestCase):
    def test_two_equal_looks_confirm_a_replaces_row(self):
        now = 1_700_000_000
        measured = row(NEW)
        measured['download'] = {'url': 'https://registry.npmjs.org/a', 'size': 100}
        key = pipeline.observation_key(RID, VERSION, measured)
        identity = pipeline.row_artifact(VERSION, measured)
        state, _ = clock.observe(None, identity, now)
        self.assertFalse(pipeline.row_confirmed({key: state}, RID, VERSION, measured, measured, now))
        state, _ = clock.observe(state, identity, now + 3600)
        self.assertFalse(pipeline.row_confirmed({key: state}, RID, VERSION, measured, measured, now + 3600))
        state, _ = clock.observe(state, identity, now + clock.MIN_INTERVAL)
        recorded = {key: state}
        before = json.dumps(recorded)
        self.assertTrue(pipeline.row_confirmed(recorded, RID, VERSION, measured, measured, now + clock.MIN_INTERVAL + 1))
        self.assertEqual(json.dumps(recorded), before)
        for changed in (measured | {'archive_sri': 'another archive'},
                        measured | {'download': {'url': 'https://registry.npmjs.org/b', 'size': 100}},
                        measured | {'executable': row(OLD)['executable']}):
            self.assertFalse(pipeline.row_confirmed(recorded, RID, VERSION, measured, changed, now + clock.MIN_INTERVAL))

    def test_release_notes_derive_from_rows(self):
        doc = document([row(OLD), row(NEW, replaces=OLD)])
        notes = pipeline.release_notes(doc)
        self.assertEqual(notes, [f'{RID} {VERSION} linux/x86_64: executable bytes changed; {NEW} replaces {OLD}'])
        synced = pipeline.sync_release_notes(document([row(OLD)]))
        self.assertNotIn('notes', synced)
        synced = pipeline.sync_release_notes(doc)
        self.assertEqual(synced['notes'], notes)

    def write_tree(self, root, previous, proposed):
        for name, value in {'previous': previous, 'candidate': proposed,
                            'floor': floor_with([row(OLD)]),
                            'config': config(), 'pins': {'pins': {}},
                            'deny': {'deny': []}}.items():
            (root / name).write_text(json.dumps(value))

    def recheck(self, root):
        args = ['--previous', str(root / 'previous'), '--candidate', str(root / 'candidate'),
                '--floor', str(root / 'floor'), '--config', str(root / 'config'),
                '--pins', str(root / 'pins'), '--deny-file', str(root / 'deny'),
                '--out-dir', str(root / 'out'), '--dry-run']
        return pipeline.ci_recheck_cmd(args)

    def test_recheck_accepts_an_added_row(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'out').mkdir()
            proposed = document([row(OLD), row(NEW, replaces=OLD)])
            pipeline.sync_release_notes(proposed)
            self.write_tree(root, document([row(OLD)]), proposed)
            self.assertEqual(self.recheck(root), 0)

    def test_recheck_refuses_a_changed_row(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'out').mkdir()
            # The hash moved in place, with no replaces link: refused.
            self.write_tree(root, document([row(OLD)]), document([row(NEW)]))
            self.assertNotEqual(self.recheck(root), 0)

    def test_recheck_refuses_a_dangling_replaces_link(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'out').mkdir()
            proposed = document([row(OLD), row(NEW, replaces='c' * 64)])
            pipeline.sync_release_notes(proposed)
            self.write_tree(root, document([row(OLD)]), proposed)
            self.assertNotEqual(self.recheck(root), 0)


if __name__ == '__main__':
    unittest.main()
