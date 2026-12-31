import os
import shutil

from release_fixture import Repository, cli, export_release, git, invoke, leak_scan

MARKER = 'seat-word-' + '42'


class GitTests(Repository):
    def test_caller_index_and_worktree(self):
        self.track('readme', MARKER.encode())
        self.commit()
        index = str(self.base / 'empty-index')
        self.git('read-tree', '--empty', GIT_INDEX_FILE=index)
        empty = self.base / 'empty'
        git(self.base, 'init', '-q', '--template=', str(empty))
        self.assertEqual(invoke(leak_scan, '--root', empty).returncode, 0)
        sub = self.root / 'sub'
        sub.mkdir()
        for env in ({}, dict(GIT_INDEX_FILE=index),
                    dict(GIT_DIR=str(empty / '.git'), GIT_WORK_TREE=str(empty))):
            with self.subTest(overrides=list(env)):
                result = cli('leak_scan.py', sub, **env) if env else self.scan()
                self.assertEqual(result.returncode, 1)
                self.assertIn('readme:1: seat', result.stdout)
                self.assertIn('1 findings', result.stdout)
                self.assertNotIn(MARKER, result.stdout + result.stderr)
        result = self.export(GIT_INDEX_FILE=index)
        self.assertEqual((result.returncode, self.out.exists()), (2, False))
        self.assertIn('readme:1: seat', result.stdout)
        self.assertNotIn(MARKER, result.stdout + result.stderr)

    def test_template_history(self):
        self.track('readme', b'public')
        self.commit()
        self.git('notes', 'add', '-m', 'private')
        template = self.base / 'template'
        for name in ('refs/notes', 'objects'):
            shutil.copytree(self.root / '.git' / name, template / name)
        result = self.export(GIT_TEMPLATE_DIR=str(template))
        self.assertEqual(result.returncode, 0, result.stderr)
        branch = git(self.out, 'symbolic-ref', 'HEAD')
        self.assertTrue(branch.startswith(b'refs/heads/'))
        self.assertEqual(git(self.out, 'for-each-ref', '--format=%(refname)'), branch)
        self.assertEqual(git(self.out, 'rev-list', '--count', '--all'), b'1')
        self.assertEqual(len(git(self.out, 'rev-list', '--parents', 'HEAD').split()), 1)
        identity = b'alieuidsh <alieuidsh@users.noreply.github.com>'
        self.assertEqual(git(self.out, 'show', '-s', '--format=%an <%ae>%n%cn <%ce>'),
                         identity + b'\n' + identity)
        self.assertEqual(git(self.out, 'rev-parse', 'HEAD^{tree}'), self.git('write-tree'))
        self.assertEqual(git(self.out, 'status', '--porcelain'), b'')
        objects = git(self.out, 'cat-file', '--batch-all-objects', '--batch-check=%(objectname)')
        self.assertNotIn(self.git('rev-parse', 'HEAD'), objects.splitlines())

    def test_bad_root_diagnostic(self):
        bad = self.base / MARKER
        bad.mkdir()
        for tool, args, message in ((leak_scan, [], '掃描失敗 / Scan failed'),
                                    (export_release, [self.out], '匯出失敗 / Export failed')):
            with self.subTest(tool=tool):
                result = invoke(tool, '--root', bad, *args)
                self.assertEqual(result.returncode, 2)
                self.assertIn(message, result.stderr)
                self.assertFalse(self.out.exists())
                self.assertFalse(MARKER in result.stdout + result.stderr)
                self.assertNotIn(str(self.base), result.stderr)

    if os.name == 'posix':
        def test_archive_diagnostic(self):
            target = 'seat-word-' + '43'
            link = self.root / (MARKER + '-link')
            for prefix in ('../', '/'):
                with self.subTest(prefix=prefix):
                    link.unlink(missing_ok=True)
                    link.symlink_to(prefix + target)
                    self.git('add', '--', link.name)
                    self.commit()
                    result = self.export()
                    self.assertEqual((result.returncode, self.out.exists()), (2, False))
                    self.assertIn('匯出失敗 / Export failed', result.stderr)
                    self.assertFalse(any(word in result.stdout + result.stderr
                                         for word in (MARKER, target, str(self.base))))
                    self.assertIn('archive', result.stderr)

    def test_legacy_pipe(self):
        name = '報告'
        self.track(name, MARKER.encode())
        self.commit()
        env = dict(PYTHONIOENCODING='cp1252:strict')
        scan = self.scan(**env)
        export = self.export(**env)
        self.assertEqual((scan.returncode, export.returncode, self.out.exists()), (1, 2, False))
        for result in (scan, export):
            self.assertIn(name + ':1: seat', result.stdout)
            self.assertIn('掃描完成 / Scan complete: 1 findings', result.stdout)
            self.assertNotIn(MARKER, result.stdout + result.stderr)
            self.assertNotIn('Traceback', result.stdout + result.stderr)
        self.assertIn('leak scan rejected export / 外洩掃描拒絕匯出', export.stderr)
