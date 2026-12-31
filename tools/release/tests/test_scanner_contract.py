import io
import os
from pathlib import Path
from unittest.mock import patch

from release_fixture import Repository, invoke, leak_scan


class TrackedFiles(Repository):
    if os.name == 'posix':
        def test_directory_link(self):
            path = self.track('docs/a', b'public')
            other = self.base / 'sibling'
            other.mkdir()
            (other / 'a').write_bytes(b'seat-word-' + b'42')
            path.parent.rename(self.base / 'saved')
            path.parent.symlink_to(other)
            result = invoke(leak_scan, '--root', self.root)
            self.assertEqual((result.returncode, 'seat' in result.stdout), (2, False))
            self.assertIn('file errors', result.stderr)

        def test_leaf_swap(self):
            path = self.track('docs/a', b'public')
            other = self.base / 'outside'
            other.write_bytes(b'seat-word-' + b'42')
            swaps = []

            def swap(opener):
                def open_file(name, *args, **kwargs):
                    if not isinstance(name, int) and Path(name).name == 'a' and not swaps:
                        path.unlink()
                        path.symlink_to(other)
                        swaps.append(True)
                    return opener(name, *args, **kwargs)
                return open_file

            with patch.object(io, 'open', swap(io.open)), patch.object(os, 'open', swap(os.open)):
                result = invoke(leak_scan, '--root', self.root)
            self.assertTrue(swaps)
            self.assertEqual((result.returncode, 'seat' in result.stdout), (2, False))

        def test_tracked_link_text(self):
            (self.root / 'alias').symlink_to('seat-word-' + '42')
            self.git('add', 'alias')
            result = invoke(leak_scan, '--root', self.root)
            self.assertEqual(result.returncode, 1)
            self.assertIn('alias:1: seat', result.stdout)

    if os.name == 'nt':
        def test_junction(self):
            import subprocess
            path = self.track('docs/a', b'public')
            other = self.base / 'sibling'
            other.mkdir()
            (other / 'a').write_bytes(b'seat-word-' + b'42')
            path.parent.rename(self.base / 'saved')
            subprocess.run(['cmd', '/c', 'mklink', '/J', path.parent, other], check=True)
            result = self.scan()
            self.assertEqual((result.returncode, 'seat' in result.stdout), (2, False))


class ScannerContract(Repository):
    def check_shape(self, data, category, forbidden, line=1, name='sample'):
        path = self.root / name
        if not path.exists():
            self.track(name, data)
        else:
            path.write_bytes(data)
        result = self.scan()
        self.commit()
        self.out = self.base / ('export-' + self.git('rev-parse', 'HEAD').decode())
        export = self.export()
        self.assertEqual((result.returncode, export.returncode, self.out.exists()),
                         (1, 2, False))
        for response in (result, export):
            self.assertIn(f'{name}:{line}: {category}', response.stdout)
            self.assertNotIn(forbidden.decode(), response.stdout + response.stderr)

    def test_multiline_assignment(self):
        value = b'aB9x' * 8
        self.track('sample', b'{"token": null,\n"note": "' + value + b'"}')
        self.assertEqual(self.scan().returncode, 0)
        for sep in (b'\n', b'\r\n'):
            with self.subTest(sep=sep):
                data = sep.join([b'', b'{', b'  "token":', b' "' + value + b'"', b'}'])
                self.check_shape(data, 'credential', value, 3)

    def test_encrypted_header(self):
        self.track('sample', b'-----BEGIN ' + b'PUBLIC KEY-----')
        self.assertEqual(self.scan().returncode, 0)
        header = b'-----BEGIN ENCRYPTED ' + b'PRIVATE KEY-----'
        self.check_shape(header, 'private-key', header)

    def test_profile_paths(self):
        windows = b'C:' + br'\Users'
        for label, value in (
                ('windows-user-path', windows + br'\Sample Person\docs'),
                ('windows-user-path', (windows + br'\Fixture\docs').replace(b'\\', b'\\\\')),
                ('linux-user-path', b'/home/' + b'fixture'),
                ('linux-user-path', b'/home/' + b'x')):
            with self.subTest(label=label, length=len(value)):
                self.check_shape(b'\x00\n' + value + b'\n', label, value, 2)

    def test_boolean_field(self):
        field = b'state.' + b'local'
        path = self.track('code.rs', b'if ' + field + b' && ready {}\n')
        result = self.scan()
        self.commit()
        export = self.export()
        self.assertEqual((result.returncode, export.returncode), (0, 0))
        self.assertIn('0 findings', result.stdout)
        url = b'let url = "https://' + field + b'/path";'
        self.check_shape(path.read_bytes() + url, 'private-host', field, 2, 'code.rs')
        path.write_bytes(b'if ' + field + b' || ready { ' + url + b' }')
        self.assertIn('code.rs:1: private-host', self.scan().stdout)
