import re
import os
import stat
"""The real tree stays exportable: scan, allow list, left-out files, repeatability."""
import json
import subprocess
import unittest

from release_fixture import TOOLS, Repository, export_release, git, leak_scan

ROOT = TOOLS.parents[1]


class RealTree(unittest.TestCase):
    def test_scan_of_this_repository_is_clean(self):
        result = subprocess.run(['python3', TOOLS / 'leak_scan.py', '--root', ROOT],
                                capture_output=True, encoding='utf-8')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_allow_entries_are_narrow_and_still_used(self):
        entries = json.loads((TOOLS / 'allow.json').read_text(encoding='utf-8'))
        # The exporter drops paths and preserves blob bytes. An excluded
        # or untracked file cannot justify a public exception.
        _, skipped = leak_scan.load_private(ROOT)
        source = export_release.entries_of(ROOT, 'HEAD')
        modes = {os.fsdecode(name): mode for name, mode, _ in
                 export_release.public_entries(source, skipped)}
        patterns = json.loads((TOOLS / 'denylist.json').read_text(encoding='utf-8'))
        for entry in entries:
            name = entry['file']
            with self.subTest(file=name, pattern=entry['pattern']):
                self.assertTrue(entry['reason'])
                if name in ('wefton', 'scan-strings.txt'):
                    self.assertIn('base name', entry['reason'])
                    continue
                self.assertTrue(name in modes, 'allow entry outside the exported tree')
                data = leak_scan.read_tracked(ROOT, name, modes[name])
                self.assertTrue(entry['values'])
                label = entry['pattern']
                for value in entry['values']:
                    self.assertTrue(value.encode() in data or value in name,
                                    'unused allow value in this file and path')
                    # Private-only patterns are unavailable in the public tree.
                    # For public patterns a substring alone is insufficient.
                    if label in patterns:
                        pattern = re.compile(patterns[label].encode())
                        path_hit = pattern.search(os.fsencode(name))
                        other = {(name, label): set(entry['values']) - {value}}
                        self.assertTrue((path_hit and path_hit.group() == value.encode()) or
                                        any(leak_scan.content_matches(
                                            {label: pattern}, data, name, other)),
                                        'allow value does not match its scan pattern')


class UserTextRows(unittest.TestCase):
    def test_internal_row_ids_stay_out_of_user_text(self):
        pattern = re.compile(r'\bE[0-9]+-[A-Z]+[0-9]+-[0-9]+\b')
        count = 0
        cap = 8 * 1024 * 1024
        for folder in ('assets/locales', 'assets/skills', 'docs', 'crates'):
            for path in (ROOT / folder).rglob('*'):
                count += 1
                self.assertLessEqual(count, 100_000)
                if path.suffix not in ('.rs', '.json', '.md'):
                    continue
                if 'tests' in path.parts or path.name.endswith('_tests.rs'):
                    continue
                with self.subTest(path=path), path.open('rb') as source:
                    self.assertTrue(stat.S_ISREG(os.fstat(source.fileno()).st_mode))
                    data = source.read(cap + 1)
                    self.assertLessEqual(len(data), cap)
                    self.assertIsNone(pattern.search(data.decode('utf-8')))


class Export(Repository):
    def prepare(self, readme):
        (self.root / 'release-private/release.json').write_text(
            json.dumps({'patterns': {}, 'exclude': [{'path': 'internal', 'reason': 'fixture'}]}))
        self.track('release-private/release.json',
                   (self.root / 'release-private/release.json').read_bytes())
        self.track('internal/notes.md', b'notes\n')
        self.track('docs/a.md', b'guide\n')
        self.track('README.md', readme)
        self.git('commit', '-qm', 'fixture')

    def test_left_out_files_are_absent_and_output_repeats(self):
        self.prepare(b'[guide](docs/a.md)\n')
        self.assertEqual(self.export().returncode, 0)
        first = git(self.out, 'rev-parse', 'HEAD')
        self.assertFalse((self.out / 'internal').exists())
        self.assertFalse((self.out / 'release-private').exists())
        other = self.base / 'again'
        export_release.export(self.root, other)
        self.assertEqual(git(other, 'rev-parse', 'HEAD'), first)

    def test_broken_link_and_reference_refuse(self):
        for readme in (b'[x](docs/missing.md)\n', b'see internal/notes.md\n'):
            with self.subTest(readme=readme):
                if (self.root / 'README.md').exists():
                    self.track('README.md', readme)
                    self.git('commit', '-qm', 'again')
                else:
                    self.prepare(readme)
                result = self.export()
                self.assertEqual((result.returncode, self.out.exists()), (2, False))

    def test_allow_list_covers_only_the_named_value(self):
        address = b'10.' + b'9.8.7'
        self.track('sample', address + b'\n')
        allow = {('sample', 'private-ip'): {address.decode()}}
        pattern = {'private-ip': leak_scan.re.compile(rb'10\.[0-9.]+')}
        self.assertEqual(list(leak_scan.content_matches(pattern, address, 'sample', allow)), [])
        self.assertTrue(list(leak_scan.content_matches(pattern, address, 'other', allow)))


if __name__ == '__main__':
    unittest.main()
