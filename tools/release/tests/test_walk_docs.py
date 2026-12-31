"""The README walk runs every block of the page in one shell, and only the
page's own words decide which exit codes a step may end with."""
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
TOOL = ROOT / 'tools/release/walk_docs.py'
README = ROOT / 'README.md'
EXPECTED_IDS = ["setup"]


def walk(*args):
    return subprocess.run([sys.executable, TOOL, *args], capture_output=True,
                          text=True, timeout=120)


def load_walker():
    namespace = {}
    source = (ROOT / 'tools/release/walk_docs.py').read_text()
    exec(compile(source, str(TOOL), 'exec'), namespace)
    return namespace


def read_steps(page):
    return load_walker()['read_steps'](str(page))


@unittest.skipUnless(sys.platform == 'linux', 'the walk runs sh blocks')
class WalkDocs(unittest.TestCase):
    def test_list_follows_markers_with_first_fence_only(self):
        done = walk('list')
        self.assertEqual(done.returncode, 0, done.stderr)
        steps = json.loads(done.stdout)
        self.assertEqual([step['id'] for step in steps], EXPECTED_IDS)
        self.assertEqual(steps[0]['commands'], ['wefton setup'])

    def test_twins_carry_the_same_steps(self):
        en = [step['id'] for step in read_steps(README)]
        zh = [step['id'] for step in
              read_steps(ROOT / 'README.zh-TW.md')]
        self.assertEqual(en, EXPECTED_IDS)
        self.assertEqual(zh, EXPECTED_IDS)

    def test_expected_codes_come_from_the_page_words(self):
        done = walk('exits')
        self.assertEqual(done.returncode, 0, done.stderr)
        exits = json.loads(done.stdout)
        self.assertEqual(exits, {'setup': [0]})

    def test_help_topics_include_required_flags_and_nested_routes(self):
        topics = load_walker()['help_topics'](
            'Usage: wefton <command> [options]\n'
            'project checks set --file <path> [--project <id>]\n'
            'review ledger export --project <id>\n'
            'version [--json] / Version information\n'
        )
        self.assertEqual(topics, {'project', 'project checks', 'project checks set',
                                  'review', 'review ledger', 'review ledger export', 'version'})

    def page(self, text):
        folder = pathlib.Path(tempfile.mkdtemp(prefix='walk-docs-'))
        self.addCleanup(shutil.rmtree, folder, True)
        page = folder / 'page.md'
        page.write_text(text)
        return folder, page

    def run_page(self, folder, page):
        work = folder / 'work'
        work.mkdir()
        return walk('--page', str(page), 'run', '--work', str(work))

    def test_one_shell_carries_names_across_blocks(self):
        # Separate shells would lose SAVED; one shell keeps it. This is
        # the walk's whole point, proved by execution, not by reading
        # the script.
        folder, page = self.page(
            '# Probe\n\n<!-- WALK: first -->\n```sh\nSAVED=hello\n```\n\n'
            '<!-- WALK: second -->\n```sh\ntest "$SAVED" = hello\n```\n')
        done = self.run_page(folder, page)
        self.assertEqual(done.returncode, 0, done.stdout)
        report = json.loads(done.stdout)
        self.assertTrue(all(row['ok'] for row in report), report)

    def test_unpromised_nonzero_fails_and_skips_the_rest(self):
        folder, page = self.page(
            '# Probe\n\n<!-- WALK: first -->\n```sh\necho one\n```\n\n'
            '<!-- WALK: second -->\n```sh\nsh -c "exit 5"\n```\n\n'
            '<!-- WALK: third -->\n```sh\necho three\n```\n')
        done = self.run_page(folder, page)
        self.assertNotEqual(done.returncode, 0)
        report = json.loads(done.stdout)
        by_id = {row['id']: row for row in report}
        self.assertTrue(by_id['first']['ok'])
        self.assertFalse(by_id['second']['ok'])
        self.assertIn('exit=5', by_id['second']['detail'])
        self.assertFalse(by_id['third']['ok'])
        self.assertIn('skipped', by_id['third']['detail'])

    def test_promised_nonzero_passes(self):
        folder, page = self.page(
            '# Probe\n\n<!-- WALK: only -->\n```sh\nsh -c "exit 3"\n```\n\n'
            'The exit code is 3 when the moon is up.\n')
        done = self.run_page(folder, page)
        self.assertEqual(done.returncode, 0, done.stdout)
        report = json.loads(done.stdout)
        self.assertTrue(report[0]['ok'], report)


if __name__ == '__main__':
    unittest.main()
