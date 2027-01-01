"""One address for the runtime list: v1/runtime-list.json.

The program, the workflow, the docs and the owner's steps must all name the
same branch-relative path. The first release bootstrap writes only that
path, so a reader of the bare `runtime-list.json` at the root would fail
every run; there is no second address and no fallback to an old one.
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
RUNTIME_LIST = Path(__file__).resolve().parents[1]
WANT = 'v1/runtime-list.json'


def program_url():
    text = (ROOT / 'crates/contracts/src/runtime_list.rs').read_text()
    return re.search(r'DEFAULT_LIST_URL: &str =\n\s*"([^"]+)"', text).group(1)


class ListPathTest(unittest.TestCase):
    def test_program_workflow_docs_and_owner_steps_name_one_path(self):
        url = program_url()
        self.assertTrue(url.endswith(f'/runtime-list/{WANT}'), url)
        program_path = url.split('/runtime-list/', 1)[1]

        workflow = (ROOT / '.github/workflows/runtime-list.yml').read_text()
        reads = [path for path in re.findall(r'FETCH_HEAD:([^\s"\'>]+)', workflow)
                 if 'runtime-list.json' in path]
        self.assertTrue(reads, 'the workflow reads the live list')
        for path in reads:
            self.assertEqual(path, WANT, path)
            self.assertEqual(path, program_path, path)
        adds = re.findall(r'git add ([^\n]+)', workflow)
        self.assertTrue(adds, 'the workflow publishes the list')
        for paths in adds:
            if 'runtime-list.json' in paths:
                self.assertEqual(paths.split(), [WANT], paths)
        self.assertNotIn('FETCH_HEAD:runtime-list.json', workflow)
        self.assertNotIn('cp incoming/runtime-list.json runtime-list.json', workflow)

        checklist = (ROOT / 'docs/release-checklist.md').read_text()
        shown = re.findall(r'git show origin/runtime-list:([^\s`]+)', checklist)
        self.assertTrue(shown, 'the checklist shows the live list')
        for path in shown:
            self.assertEqual(path, WANT, path)

        for name in ('docs/release-verification.md',
                     'docs/release-verification.zh-TW.md',
                     'docs/runtime-list-signing.md',
                     'docs/runtime-list-signing.zh-TW.md'):
            text = (ROOT / name).read_text()
            self.assertIn(f'`{WANT}`', text, name)

        owner_file = ROOT.parent / 'OWNER-RELEASE.md'
        if owner_file.is_file():
            owner = owner_file.read_text()
            raw = re.findall(r'https://raw\.githubusercontent\.com/\S+', owner)
            self.assertTrue(raw, 'the owner looks at the raw list')
            for link in raw:
                self.assertTrue(link.endswith(f'/runtime-list/{WANT}'), link)

    def test_roles_point_to_the_workflow_for_list_signing(self):
        for language, manual in (('', 'signing a release list'), ('.zh-TW', '簽署發行清單')):
            with self.subTest(language=language):
                text = (ROOT / f'docs/roles{language}.md').read_text()
                self.assertNotIn(manual, text)
                self.assertIn(f'(runtime-list-signing{language}.md)', text)

    def test_no_fallback_to_an_old_address(self):
        hits = [str(path) for path in (ROOT / 'crates').rglob('*.rs')
                if 'OLD_LIST_URL' in path.read_text()]
        self.assertEqual(hits, [])
        workflow = (ROOT / '.github/workflows/runtime-list.yml').read_text()
        self.assertNotIn('before the address named the format', workflow)
        for name in ('docs/runtime-list-signing.md',
                     'docs/runtime-list-signing.zh-TW.md'):
            text = (ROOT / name).read_text()
            self.assertNotIn('runtime-list.json` for builds', text, name)
            self.assertNotIn('舊版使用的 `runtime-list.json`', text, name)
