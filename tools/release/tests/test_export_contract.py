import os
from unittest.mock import patch

from release_fixture import Repository, export_release, leak_scan


class ExportContract(Repository):
    def test_stored_blob(self):
        marker = b'seat-word-' + b'42'
        path = self.track('readme', marker)
        self.commit()
        git = export_release.git
        changed = []

        def replace_after_stage(root, *args, **kwargs):
            result = git(root, *args, **kwargs)
            if args[0] == 'write-tree' and not changed:
                (root / path.name).write_bytes(b'public')
                changed.append(True)
            return result

        with patch.object(export_release, 'git', replace_after_stage):
            result = self.export()
        self.assertTrue(changed)
        self.assertEqual((result.returncode, self.out.exists()), (2, False))
        self.assertIn('readme:1: seat', result.stdout)
        self.assertNotIn(marker.decode(), result.stdout + result.stderr)

    def test_stored_blob_dirty_after_scan(self):
        self.track('readme', b'public')
        self.commit()
        scan = leak_scan.scan
        changed = []

        def replace_after_scan(root, *args, **kwargs):
            result = scan(root, *args, **kwargs)
            (root / 'readme').write_bytes(b'seat-word-' + b'42')
            changed.append(True)
            return result

        with patch.object(leak_scan, 'scan', replace_after_scan):
            result = self.export()
        self.assertTrue(changed)
        self.assertEqual((result.returncode, self.out.exists()), (2, False))

    def test_converted_blob(self):
        self.track('.gitattributes', b'sample working-tree-encoding=UTF-16\n')
        self.track('sample', ('seat-word-' + '42').encode('utf-16'))
        self.commit()
        result = self.export()
        self.assertEqual((result.returncode, self.out.exists()), (2, False))
        self.assertNotIn('seat-word-' + '42', result.stdout + result.stderr)

    def test_document_paths_match_old_rules_and_long_lines(self):
        import re
        old = re.compile(r'[\w.-]+(?:/[\w.-]+)+/?')
        for text in ('a/b ../c x/a//b /a/b z.../x/', '測試/a foo/bar.txt'):
            self.assertEqual(old.findall(text), export_release.PATH_TOKEN.findall(text))
        text = 'x' * 1_000_000 + ' docs/removed.md'
        files = [(b'file.txt', b'100644', text.encode())]
        self.assertEqual(len(export_release.check_documents(files, ['docs/removed.md'])), 1)

    if os.name == 'posix':
        def test_stored_link_and_path(self):
            self.track('ok', b'public')
            link = self.root / 'alias'
            link.symlink_to('ok')
            self.git('add', 'alias')
            self.commit()
            self.assertEqual(self.export().returncode, 0)
            self.assertEqual(os.readlink(self.out / 'alias'), 'ok')
            self.out = self.base / 'denied'
            link.unlink()
            marker = 'seat-word-' + '42'
            link.symlink_to(marker)
            self.track(marker, b'public')
            self.commit()
            result = self.export()
            self.assertEqual((result.returncode, self.out.exists()), (2, False))
            self.assertIn('alias:1: seat', result.stdout)
            self.assertIn('<redacted tracked path>:path: seat', result.stdout)
            self.assertNotIn(marker, result.stdout + result.stderr)
