"""The release entry must not silently archive an incomplete commit."""
import os
import shlex
import shutil
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[3] / 'scripts' / 'build-release.sh'


class BuildArchiveAttributes(unittest.TestCase):
    def test_external_attributes_cannot_drop_source_from_a_package(self):
        with tempfile.TemporaryDirectory(prefix='release-attributes-') as temp:
            root = Path(temp) / 'repo'
            root.mkdir()
            def git(*args):
                subprocess.run(['git', '-C', str(root), *args], check=True,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               env={**os.environ, 'GIT_CONFIG_NOSYSTEM': '1',
                                    'GIT_CONFIG_GLOBAL': os.devnull})
            git('init', '-q', '--template=')
            (root / 'scripts').mkdir()
            (root / 'assets').mkdir()
            (root / 'assets/runtime-list.envelope.json').write_text('{}\n')
            (root / 'needed-source').write_text('needed\n')
            (root / 'scripts/build-inner.sh').write_text(
                'test -f "$1/needed-source" && echo SOURCE-PRESENT || echo SOURCE-MISSING\n')
            (root / 'scripts/package-release.sh').write_text('echo PACKAGE-COMPLETE\n')
            git('add', '.')
            git('-c', 'user.name=Test', '-c', 'user.email=test@example.invalid',
                'commit', '-qm', 'fixture')
            info = root / '.git/info/attributes'
            info.parent.mkdir(exist_ok=True)
            global_attrs = Path(temp) / 'global-attributes'
            global_attrs.write_text('needed-source export-ignore\n')
            config = Path(temp) / 'global-config'
            config.write_text(f'[core]\n    attributesFile = {global_attrs}\n')
            for source in ('info', 'global'):
                with self.subTest(source=source):
                    if source == 'info':
                        info.write_text('needed-source export-ignore\n')
                    else:
                        info.unlink()
                    env = {**os.environ, 'GIT_CONFIG_NOSYSTEM': '1',
                           'GIT_CONFIG_GLOBAL': str(config) if source == 'global' else os.devnull}
                    result = subprocess.run(
                        ['sh', str(SCRIPT), 'HEAD', str(Path(temp) / 'out'), '--without-browser'],
                        cwd=root, env=env, text=True, capture_output=True, timeout=60)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertIn('SOURCE-PRESENT', result.stdout)
                    self.assertIn('PACKAGE-COMPLETE', result.stdout)

    def test_archive_scratch_and_git_directory_are_private(self):
        with tempfile.TemporaryDirectory(prefix='release-private-') as temp:
            root = Path(temp) / 'repo'
            root.mkdir()
            env = {**os.environ, 'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': os.devnull}
            def git(*args):
                subprocess.run(['git', '-C', str(root), *args], env=env, check=True,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            git('init', '-q', '--template=')
            (root / 'scripts').mkdir()
            (root / 'assets').mkdir()
            (root / 'assets/runtime-list.envelope.json').write_text('{}\n')
            (root / 'scripts/build-inner.sh').write_text('echo INNER-OK\n')
            (root / 'scripts/package-release.sh').write_text('echo PACKAGE-OK\n')
            git('add', '.')
            git('-c', 'user.name=Test', '-c', 'user.email=test@example.invalid',
                'commit', '-qm', 'fixture')
            tools = Path(temp) / 'tools'
            tools.mkdir()
            wrapper = tools / 'git'
            wrapper.write_text("""#!/bin/sh
case " $* " in
  *" archive "*)
    gitdir=
    for arg in "$@"; do case "$arg" in --git-dir=*) gitdir=${arg#--git-dir=};; esac; done
    output=$(readlink "/proc/$$/fd/1")
    [ -n "$gitdir" ] && [ "$(stat -c %a "$(dirname "$gitdir")")" = 700 ] &&
      [ "$(stat -c %a "$(dirname "$output")")" = 700 ] || {
        echo 'archive work is not private' >&2; exit 42;
    } ;;
esac
exec REAL_GIT "$@"
""".replace('REAL_GIT', shlex.quote(shutil.which('git'))))
            wrapper.chmod(0o755)
            shared_tmp = Path(temp) / 'shared-tmp'
            shared_tmp.mkdir(mode=0o1777)
            shared_tmp.chmod(0o1777)
            env['TMPDIR'] = str(shared_tmp)
            env['PATH'] = str(tools) + os.pathsep + env['PATH']
            result = subprocess.run(['sh', str(SCRIPT), 'HEAD', str(Path(temp) / 'out'),
                                     '--without-browser'], cwd=root, env=env,
                                    text=True, capture_output=True, timeout=60)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn('PACKAGE-OK', result.stdout)



if __name__ == '__main__':
    unittest.main()
