import unittest

from release_fixture import Repository, git


class ExportTests(Repository):
    def setUp(self):
        super().setUp()
        path = self.track('readme', b'public\n')
        self.commit()
        path.write_bytes(b'public version two\n')
        self.commit()
        (self.root / 'untracked').write_text('ignored')

    def test_one_commit_tracked_files_only(self):
        result = self.export()
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertEqual(git(self.out, 'rev-list', '--count', '--all'), b'1')
        self.assertEqual((self.out / 'readme').read_text(), 'public version two\n')
        self.assertFalse((self.out / 'untracked').exists())
    def test_dirty_or_leaking_source_fails_without_destination(self):
        (self.root / 'readme').write_text('seat-word-' + '42\n')
        self.assertNotEqual(self.export().returncode, 0)
        self.assertFalse(self.out.exists())
        self.git('commit', '-qam', 'seed')
        self.assertNotEqual(self.export().returncode, 0)
        self.assertFalse(self.out.exists())
    def test_existing_destination_is_never_modified(self):
        self.out.mkdir()
        (self.out / 'sentinel').write_text('keep')
        self.assertNotEqual(self.export().returncode, 0)
        self.assertEqual((self.out / 'sentinel').read_text(), 'keep')

if __name__ == '__main__':
    unittest.main()
