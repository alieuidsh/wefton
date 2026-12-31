import os

from release_fixture import Repository, cli


class SpecialFileTests(Repository):
    if hasattr(os, 'mkfifo'):
        def test_fifo(self):
            path = self.track('readme', b'public')
            path.unlink()
            os.mkfifo(path)
            result = cli('leak_scan.py', self.root)
            self.assertEqual(result.returncode, 2)
            self.assertIn('file errors', result.stderr)
            self.assertNotIn('Scan complete', result.stdout)
            path.unlink()
            path.write_bytes(b'public')
            self.assertEqual(self.scan().returncode, 0)
