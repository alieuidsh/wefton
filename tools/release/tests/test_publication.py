import os
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier
import tempfile
from unittest.mock import patch

from release_fixture import Repository, export_release, git


class Publication(Repository):
    def setUp(self):
        super().setUp()
        self.path = self.track('readme', b'checked')
        self.commit()

    def test_source_drift(self):
        first = self.git('rev-parse', 'HEAD').decode()
        self.path.write_bytes(b'unchecked')
        self.commit()
        second = self.git('rev-parse', 'HEAD').decode()
        self.git('reset', '--hard', first)
        run = export_release.git
        moved = []

        def move_after_checks(root, *args, **kwargs):
            result = run(root, *args, **kwargs)
            if root == self.root and '--cached' in args and not moved:
                self.git('update-ref', 'HEAD', second, first)
                moved.append(True)
            return result

        with patch.object(export_release, 'git', move_after_checks):
            result = self.export()
        self.assertTrue(moved)
        if result.returncode == 2:
            self.assertFalse(self.out.exists())
        else:
            self.assertEqual(result.returncode, 0)
            self.assertEqual(git(self.out, 'rev-parse', 'HEAD^{tree}'),
                             self.git('rev-parse', first + '^{tree}'))
            self.assertEqual((self.out / 'readme').read_bytes(), b'checked')

    def test_staged_change(self):
        self.track('readme', b'staged')
        self.path.write_bytes(b'checked')
        self.assertEqual(self.export().returncode, 2)
        self.assertFalse(self.out.exists())

    def test_destination_race(self):
        rename = export_release.publish
        created = []

        def compete(work, destination):
            destination.mkdir()
            created.append(destination.stat())
            return rename(work, destination)

        with patch.object(export_release, 'publish', compete):
            result = self.export()
        self.assertEqual(len(created), 1)
        self.assertEqual(result.returncode, 2)
        self.assertTrue(os.path.samestat(created[0], self.out.stat()))
        self.assertEqual(list(self.out.iterdir()), [])

    def test_publication_cleanup(self):
        cleanup = tempfile.TemporaryDirectory.cleanup
        after = []

        def fail_after_publish(tmp):
            cleanup(tmp)
            if self.out.exists():
                after.append(True)
                raise OSError('simulated cleanup fault')

        with patch.object(tempfile.TemporaryDirectory, 'cleanup', fail_after_publish):
            result = self.export()
        self.assertEqual((result.returncode, self.out.exists()), (0, True))
        self.assertIn('Export complete', result.stdout)
        self.assertFalse(after)
        self.assertEqual(git(self.out, 'rev-list', '--count', '--all'), b'1')
        head = git(self.out, 'rev-parse', 'HEAD')
        before = self.out.stat()
        self.assertEqual(self.export().returncode, 2)
        self.assertTrue(os.path.samestat(before, self.out.stat()))
        self.assertEqual(git(self.out, 'rev-parse', 'HEAD'), head)

    def test_error_before_publication(self):
        stale = self.base / '.wefton-export-stale'
        stale.mkdir()
        with patch.object(export_release, 'publish', side_effect=OSError('failed')):
            result = self.export()
        self.assertEqual(result.returncode, 2)
        self.assertFalse(self.out.exists())
        self.assertEqual(list(self.base.glob('.wefton-export-*')), [stale])

    def test_competing_exports(self):
        barrier = Barrier(2, timeout=15)
        rename = export_release.publish

        def wait_at_publish(work, destination):
            barrier.wait()
            rename(work, destination)

        def attempt():
            try:
                export_release.export(self.root, self.out)
                return True
            except FileExistsError:
                return False

        with (patch.object(export_release, 'publish', wait_at_publish),
              ThreadPoolExecutor(max_workers=2) as pool):
            results = [pool.submit(attempt) for _ in range(2)]
            self.assertEqual(sum(job.result() for job in results), 1)
        self.assertEqual(git(self.out, 'rev-list', '--count', '--all'), b'1')
        self.assertEqual((self.out / 'readme').read_bytes(), b'checked')
        self.assertFalse(list(self.base.glob('.wefton-export-*')))

    if os.name == 'posix':
        def test_dangling_destination(self):
            self.out.symlink_to('missing')
            self.assertEqual(self.export().returncode, 2)
            self.assertEqual(os.readlink(self.out), 'missing')
