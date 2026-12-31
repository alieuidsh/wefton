"""Launch the actual fixture in a process with a different repository selected."""
import pathlib
import subprocess
import sys
import tempfile
import unittest

from release_fixture import environment

HERE = pathlib.Path(__file__).resolve().parent


class IsolationTests(unittest.TestCase):
    def test_foreign_repo(self):
        for case in ('test_export.ExportTests.test_one_commit_tracked_files_only',
                     'test_leak_scan.ScanTests.test_clean_and_untracked'):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as tmp:
                root = pathlib.Path(tmp)
                env = environment()

                def git(*args):
                    return subprocess.check_output(['git', '-C', tmp, *args], env=env)

                def snapshot():
                    return (git('rev-parse', 'HEAD'), git('write-tree'),
                            (root / '.git/config').read_bytes(),
                            {p.name: p.read_bytes() for p in root.iterdir() if p.is_file()})

                git('init', '-q', '--template=')
                git('config', 'user.name', 'Decoy')
                git('config', 'user.email', 'decoy@example.invalid')
                (root / 'readme').write_bytes(b'original')
                git('add', 'readme')
                git('commit', '-qm', 'base')
                (root / 'pending').write_bytes(b'pending')
                git('add', 'pending')
                (root / 'clean.txt').write_bytes(b'untracked')
                template = root / 'template'
                template.mkdir()
                (template / 'sentinel').touch()
                before = snapshot()
                child = subprocess.run(
                    [sys.executable, '-m', 'unittest', case], cwd=HERE, capture_output=True,
                    env=dict(env, GIT_DIR=str(root / '.git'), GIT_WORK_TREE=tmp,
                             GIT_INDEX_FILE=str(root / '.git/index'),
                             GIT_OBJECT_DIRECTORY=str(root / '.git/objects'),
                             GIT_TEMPLATE_DIR=str(template)))
                self.assertEqual(before, snapshot(), 'fixture modified foreign repository')
                self.assertEqual(child.returncode, 0, child.stderr)
