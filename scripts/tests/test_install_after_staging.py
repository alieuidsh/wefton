"""An interrupted installer keeps the standing program and can be retried."""
import hashlib
import io
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest

INSTALL = Path(__file__).resolve().parents[2] / 'install.sh'


def package(root, name):
    data = f'#!/bin/sh\nprintf "{name}\\n"\n'.encode()
    archive = root / f'{name}.tar.gz'
    with tarfile.open(archive, 'w:gz') as tar:
        entry = tarfile.TarInfo(f'{name}/bin/wefton')
        entry.mode, entry.size = 0o755, len(data)
        tar.addfile(entry, io.BytesIO(data))
    sums = root / f'{name}.sums'
    sums.write_text(f'{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n')
    return archive, sums


class StopAfterStaging(unittest.TestCase):
    def test_first_install_and_upgrade_recover_after_staging(self):
        with tempfile.TemporaryDirectory(prefix='install-staging-') as temp:
            root = Path(temp)
            old, new = package(root, 'A'), package(root, 'B')
            tools = root / 'tools'
            tools.mkdir()
            sync = tools / 'sync'
            sync.write_text('#!/bin/sh\n/usr/bin/sync "$@" || exit $?\n'
                            'case "$*" in *"/.wefton.new."*) : > "$STOP_MARK"; exit 92;; esac\n')
            sync.chmod(0o755)
            def run(which, prefix, stop=False):
                env = {**os.environ, 'HOME': str(root), 'STOP_MARK': str(root / 'stopped')}
                if stop:
                    env['PATH'] = str(tools) + os.pathsep + env['PATH']
                return subprocess.run(['sh', str(INSTALL), '--archive', str(which[0]),
                                       '--sums', str(which[1]), '--prefix', str(prefix)],
                                      env=env, capture_output=True, text=True, timeout=60)
            for upgrade in (False, True):
                with self.subTest(upgrade=upgrade):
                    prefix = root / ('upgrade' if upgrade else 'first')
                    marker = root / 'stopped'
                    marker.unlink(missing_ok=True)
                    if upgrade:
                        self.assertEqual(run(old, prefix).returncode, 0)
                    stopped = run(new, prefix, stop=True)
                    self.assertNotEqual(stopped.returncode, 0, stopped.stdout + stopped.stderr)
                    self.assertTrue(marker.exists(), 'stop must occur after staging')
                    self.assertEqual(list((prefix / 'bin').glob('.wefton.new.*')), [])
                    target = prefix / 'bin/wefton'
                    if upgrade:
                        self.assertEqual(subprocess.check_output([target], text=True).strip(), 'A')
                    else:
                        self.assertFalse(target.exists())
                    retry = run(new, prefix)
                    self.assertEqual(retry.returncode, 0, retry.stderr)
                    self.assertEqual(subprocess.check_output([target], text=True).strip(), 'B')
                    record = (prefix / 'share/wefton/installed').read_text()
                    self.assertIn(hashlib.sha256(target.read_bytes()).hexdigest(), record)
                    self.assertEqual(len(record.splitlines()), 1)


if __name__ == '__main__':
    unittest.main()
