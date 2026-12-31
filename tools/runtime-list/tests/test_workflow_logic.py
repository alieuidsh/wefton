"""The runtime-list workflow's own logic against a local repository.

Mirrors the branch check, the live-list reads and the publish sequence
gate (`check-sequence.py`) with a local bare repository as the origin:
no branch, the owner's first list, a second list over it, a wrong number,
and a branch with no list at all.
"""

import base64
import json
import os
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

RUNTIME_LIST = Path(__file__).resolve().parents[1]
FIXTURES = RUNTIME_LIST / 'tests/fixtures'
CHECK_SEQUENCE = RUNTIME_LIST / 'ci/check-sequence.py'
WANT = 'v1/runtime-list.json'


def envelope_with_sequence(template, sequence):
    """The template envelope with its payload sequence replaced. The
    signature is stale afterwards, but the sequence gate does not check
    signatures; the verifier below it does."""
    data = json.loads((FIXTURES / template).read_text())
    payload = json.loads(base64.b64decode(data['payload']))
    payload['sequence'] = sequence
    data['payload'] = base64.b64encode(json.dumps(payload).encode()).decode()
    return json.dumps(data)


def git(workdir, *args, **kwargs):
    env = dict(os.environ)
    env.update({'GIT_AUTHOR_NAME': 't', 'GIT_AUTHOR_EMAIL': 't@t',
                'GIT_COMMITTER_NAME': 't', 'GIT_COMMITTER_EMAIL': 't@t',
                'GIT_CONFIG_NOSYSTEM': '1', 'HOME': str(workdir)})
    return subprocess.run(['git', *args], cwd=workdir, text=True,
                          capture_output=True, timeout=60, env=env, **kwargs)


class WorkflowLogicTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='list-logic-')
        self.root = Path(self.temp.name)
        self.origin = self.root / 'origin.git'
        done = git(self.root, 'init', '-q', '--bare', self.origin.name)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.clone = self.root / 'clone'
        done = git(self.root, 'clone', '-q', self.origin.name, self.clone.name)
        self.assertEqual(done.returncode, 0, done.stderr)

    def tearDown(self):
        self.temp.cleanup()

    def branch_exists(self):
        """The workflow's branch check (`git ls-remote --heads`)."""
        done = git(self.clone, 'ls-remote', '--heads', 'origin',
                   'refs/heads/runtime-list')
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.strip() != ''

    def read_live(self):
        """The workflow's live-list reads, all three jobs alike."""
        done = git(self.clone, 'fetch', '--no-tags', '--depth=1',
                   'origin', 'runtime-list')
        self.assertEqual(done.returncode, 0, done.stderr)
        done = git(self.clone, 'show', f'FETCH_HEAD:{WANT}')
        return done

    def push_list_branch(self, files):
        """The owner's bootstrap (step 3): one branch, the list at `v1/`."""
        work = self.root / 'rl'
        work.mkdir()
        self.assertEqual(git(work, 'init', '-q', '-b', 'runtime-list').returncode, 0)
        for name, content in files.items():
            path = work / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
        self.assertEqual(git(work, 'add', '-A').returncode, 0)
        self.assertEqual(git(work, 'commit', '-qm', 'first runtime list').returncode, 0)
        self.assertEqual(git(work, 'remote', 'add', 'origin', str(self.origin)).returncode, 0)
        done = git(work, 'push', '-q', 'origin', 'HEAD:runtime-list')
        self.assertEqual(done.returncode, 0, done.stderr)

    def check_sequence(self, live, incoming):
        return subprocess.run(['python3', str(CHECK_SEQUENCE), '--live', live,
                               '--incoming', incoming],
                              cwd=self.root, text=True, capture_output=True, timeout=60)

    def test_no_branch_skips_before_any_read(self):
        self.assertFalse(self.branch_exists())
        done = git(self.clone, 'fetch', '--no-tags', '--depth=1',
                   'origin', 'runtime-list')
        self.assertNotEqual(done.returncode, 0)

    def test_manual_bootstrap_creates_only_the_embedded_list_once(self):
        workflow = (RUNTIME_LIST.parents[1] / '.github/workflows/runtime-list.yml').read_text()
        self.assertIn('\n  bootstrap:\n', workflow)
        self.assertIn("github.ref == 'refs/heads/main' && !inputs.bootstrap", workflow)
        job = workflow.split('\n  bootstrap:\n', 1)[1].split('\n  observe:\n', 1)[0]
        self.assertIn("github.event_name == 'workflow_dispatch' && inputs.bootstrap", job)
        self.assertIn("github.ref == 'refs/heads/main'", job)
        script = textwrap.dedent(job.split('run: |\n', 1)[1])
        env = dict(os.environ, GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull,
                   GIT_ALLOW_PROTOCOL='file', LIST_BRANCH='runtime-list')

        def bootstrap():
            return subprocess.run(['bash', '-eo', 'pipefail', '-c', script],
                                  cwd=self.clone, env=env, text=True,
                                  capture_output=True, timeout=60)

        asset = self.clone / 'assets/runtime-list.envelope.json'
        asset.parent.mkdir()
        first = (FIXTURES / 'keyless-list-5.json').read_bytes()
        asset.write_bytes(first)
        (self.clone / 'other').write_text('not part of the list')
        self.assertEqual(git(self.clone, 'add', '.').returncode, 0)
        self.assertEqual(git(self.clone, 'commit', '-qm', 'initial').returncode, 0)
        self.assertEqual(git(self.clone, 'push', '-q', 'origin', 'HEAD:main').returncode, 0)
        self.assertEqual(git(self.origin, 'tag', 'v0.1.0', 'main').returncode, 0)
        self.assertNotEqual(bootstrap().returncode, 0)
        self.assertFalse(self.branch_exists())
        self.assertEqual(git(self.origin, 'tag', '-d', 'v0.1.0').returncode, 0)
        asset.write_text('uncommitted change')
        done = bootstrap()
        self.assertEqual(done.returncode, 0, done.stderr)
        tip = git(self.origin, 'rev-parse', 'runtime-list').stdout.strip()
        self.assertEqual(git(self.origin, 'ls-tree', '-r', '--name-only', tip).stdout, WANT + '\n')
        self.assertEqual(self.read_live().stdout.encode(), first)
        self.assertNotEqual(bootstrap().returncode, 0)
        self.assertEqual(git(self.origin, 'rev-parse', 'runtime-list').stdout.strip(), tip)

    def test_first_list_reads_and_second_list_is_accepted(self):
        first = (FIXTURES / 'keyless-list-5.json').read_text()
        self.push_list_branch({WANT: first, 'observation-state.json': '{}'})
        self.assertTrue(self.branch_exists())
        seen = self.read_live()
        self.assertEqual(seen.returncode, 0, seen.stderr)
        self.assertEqual(seen.stdout, first)
        live = self.root / 'live.json'
        live.write_text(first)
        incoming = self.root / 'incoming.json'
        incoming.write_text(envelope_with_sequence('keyless-list-5.json', 6))
        done = self.check_sequence(str(live), str(incoming))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn('sequence', done.stdout)

    def test_second_list_reads_and_third_list_is_accepted(self):
        second = envelope_with_sequence('keyless-list-5.json', 6)
        self.push_list_branch({WANT: second, 'observation-state.json': '{}'})
        seen = self.read_live()
        self.assertEqual(seen.returncode, 0, seen.stderr)
        self.assertEqual(seen.stdout, second)
        live = self.root / 'live.json'
        live.write_text(second)
        incoming = self.root / 'incoming.json'
        incoming.write_text(envelope_with_sequence('keyless-list-5.json', 7))
        done = self.check_sequence(str(live), str(incoming))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn('sequence', done.stdout)

    def test_wrong_number_is_refused(self):
        live_text = (FIXTURES / 'keyless-list-5.json').read_text()
        live = self.root / 'live.json'
        live.write_text(live_text)
        for sequence in (5, 4):
            incoming = self.root / 'incoming.json'
            incoming.write_text(envelope_with_sequence('keyless-list-5.json', sequence))
            done = self.check_sequence(str(live), str(incoming))
            self.assertEqual(done.returncode, 1, sequence)
            self.assertIn('publish refused', done.stderr, sequence)

    def test_branch_without_a_list_is_refused(self):
        self.push_list_branch({'observation-state.json': '{}'})
        seen = self.read_live()
        self.assertNotEqual(seen.returncode, 0)
        live = self.root / 'live.json'
        live.write_text('{}')
        incoming = self.root / 'incoming.json'
        incoming.write_text(envelope_with_sequence('keyless-list-5.json', 6))
        done = self.check_sequence(str(live), str(incoming))
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertIn('publish refused', done.stderr)

    def test_publish_writes_only_v1(self):
        """The publish write: the incoming bytes land at `v1/` and nowhere
        else on the branch."""
        first = (FIXTURES / 'keyless-list-5.json').read_text()
        second = envelope_with_sequence('keyless-list-5.json', 6)
        self.push_list_branch({WANT: first, 'observation-state.json': '{}'})
        work = self.root / 'pub'
        done = git(self.root, 'clone', '-q', '--branch', 'runtime-list',
                   str(self.origin), work.name)
        self.assertEqual(done.returncode, 0, done.stderr)
        (work / 'incoming.json').write_text(second)
        done = self.check_sequence(str(work / WANT), str(work / 'incoming.json'))
        self.assertEqual(done.returncode, 0, done.stderr)
        target = work / WANT
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(second)
        self.assertEqual(git(work, 'add', WANT).returncode, 0)
        self.assertEqual(git(work, 'commit', '-qm', 'runtime list: test').returncode, 0)
        done = git(work, 'push', '-q', 'origin', 'HEAD:runtime-list')
        self.assertEqual(done.returncode, 0, done.stderr)
        done = git(work, 'ls-tree', '-r', '--name-only', 'HEAD')
        self.assertEqual(done.returncode, 0, done.stderr)
        names = done.stdout.split()
        self.assertIn(WANT, names)
        self.assertNotIn('runtime-list.json', names)
