"""Each release check fails on the fault it exists to find (fake archives)."""
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest

from release_fixture import package_archive

ROOT = pathlib.Path(__file__).resolve().parents[3]
TOOL = ROOT / 'tools/release/release_check.py'
GOOD = '''#!/bin/sh
case "$1" in
  --version) echo 'wefton 9.9.9';;
  setup) for last; do :; done; mkdir -p "$last"; {body};;
esac
'''


@unittest.skipUnless(sys.platform == 'linux', 'release archives are Linux only')
class ReleaseCheck(unittest.TestCase):
    def archive(self, body=':', omit=(), script=None, **options):
        folder = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        name = 'wefton-9.9.9-x86_64-unknown-linux-gnu'
        path = folder / f'{name}.tar.gz'
        wefton = (script or GOOD).replace('{body}', body)
        package_archive(path, wefton.encode(), omit=omit, **options)
        shutil.copy(ROOT / 'install.sh', folder)
        (folder / 'runtime-list.json').write_text('{}')
        sums = ''.join(f'{hashlib.sha256((folder / f).read_bytes()).hexdigest()}  {f}\n'
                       for f in (path.name, 'install.sh', 'runtime-list.json'))
        (folder / 'SHA256SUMS').write_text(sums)
        return path

    def check(self, name, archive, timeout=60):
        report = archive.parent / 'report'
        result = subprocess.run([sys.executable, TOOL, archive, '--only', name, '--report', report],
                                capture_output=True, text=True, timeout=timeout)
        return result.returncode, report.read_text()

    def expect(self, name, fault=':', **kwargs):
        code, report = self.check(name, self.archive(**kwargs))
        self.assertEqual(code, 0, report)
        if fault != ':':
            code, report = self.check(name, self.archive(fault))
            self.assertEqual(code, 1, report)
            self.assertIn(f'FAIL    {name}', report)

    def test_contents(self):
        self.expect('contents')
        code, report = self.check('contents', self.archive(omit=('NOTICE',)))
        self.assertEqual(code, 1, report)
        self.assertIn('missing archive members: wefton-9.9.9-x86_64-unknown-linux-gnu/NOTICE', report)

    def test_contents_requires_each_checksum_once(self):
        archive = self.archive()
        sums = archive.parent / 'SHA256SUMS'
        lines = sums.read_text().splitlines(keepends=True)
        for entries in ([], lines[1:], lines[::2], lines[:2], lines + [lines[0]]):
            with self.subTest(entries=entries):
                sums.write_text(''.join(entries))
                code, report = self.check('contents', archive)
                self.assertEqual(code, 1, report)
                self.assertIn('SHA256SUMS', report)

    def test_contents_rejects_every_unexpected_second_program(self):
        top = 'wefton-9.9.9-x86_64-unknown-linux-gnu'
        for number in range(16):
            with self.subTest(number=number):
                extra = tarfile.TarInfo(f'{top}/d{number}/wefton')
                extra.mode = 0o755
                archive = self.archive(before=[(extra, b'other program')])
                code, report = self.check('contents', archive)
                self.assertEqual(code, 1, report)
                self.assertIn(f'unexpected archive member: {extra.name}', report)

    def test_contents_rejects_invalid_members(self):
        top = 'wefton-9.9.9-x86_64-unknown-linux-gnu'
        for path, kind, message in (
            ('bin/wefton', tarfile.REGTYPE, 'duplicate archive member'),
            ('/LICENSE', tarfile.REGTYPE, 'unexpected archive member'),
            ('../LICENSE', tarfile.REGTYPE, 'unexpected archive member'),
            ('LICENSE', tarfile.SYMTYPE, 'wrong type or mode'),
            ('LICENSE', tarfile.LNKTYPE, 'wrong type or mode'),
            ('LICENSE', tarfile.REGTYPE, 'wrong type or mode'),
        ):
            with self.subTest(path=path, kind=kind):
                def fault(relative, info):
                    if relative == 'LICENSE':
                        info.type = kind
                        info.mode = 0o755
                        info.name = path if path.startswith('/') else f'{top}/{path}'
                        if kind != tarfile.REGTYPE:
                            info.linkname = f'{top}/NOTICE'

                archive = self.archive(change=fault)
                # The duplicate uses the legitimate program's mode and path.
                # It is encountered before the original bin/wefton entry.
                code, report = self.check('contents', archive)
                self.assertEqual(code, 1, report)
                self.assertIn(message, report)

    def test_installer_selects_only_the_regular_program_at_the_release_path(self):
        top = 'wefton-9.9.9-x86_64-unknown-linux-gnu'
        other = tarfile.TarInfo(f'{top}/aaa/wefton')
        other.mode = 0o755
        archives = [(self.archive(before=[(other, b'wrong program')]), True),
                    (self.archive(omit=('bin/wefton',), before=[(other, b'wrong program')]), False)]
        for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
            def link_program(relative, info):
                if relative == 'bin/wefton':
                    info.type = kind
                    info.linkname = other.name

            archives.append((self.archive(before=[(other, b'wrong program')],
                                          change=link_program), False))
        for archive, allowed in archives:
            prefix = archive.parent / 'prefix'
            result = subprocess.run(
                ['sh', ROOT / 'install.sh', '--archive', archive, '--sums',
                 archive.parent / 'SHA256SUMS', '--prefix', prefix],
                capture_output=True, text=True, timeout=30)
            binary = prefix / 'bin/wefton'
            if allowed:
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(binary.read_text(), GOOD.replace('{body}', ':'))
            else:
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f'exactly one regular file at {top}/bin/wefton', result.stderr)
                self.assertFalse(binary.exists())

    def test_install(self):
        # Fault: the second setup throws the user's file away.
        self.expect('install', 'rm -f "$last"/release-check-user-file')

    def test_leftovers(self):
        self.expect('leftovers', 'echo x > "$TMPDIR/left"')
        self.expect('leftovers', 'sleep 30 >/dev/null 2>&1 &')

    def test_resume(self):
        # Fault: a half-made folder makes every later setup fail.
        self.expect('resume', 'if [ -e "$last/half" ]; then exit 1; fi; touch "$last/half"; sleep 1')

    def test_a_skipped_check_is_not_a_pass(self):
        archive = self.archive()
        code, report = self.check('task', archive)
        if 'WEFTON_RELEASE_TASK_SCRIPT' not in os.environ:
            self.assertEqual(code, 1, report)
            self.assertIn('SKIPPED task', report)

    def test_fresh_skips_without_bwrap(self):
        archive = self.archive()
        report = archive.parent / 'report-fresh'
        empty = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, empty)
        env = dict(os.environ, PATH=str(empty))
        result = subprocess.run(
            [sys.executable, TOOL, archive, '--only', 'fresh',
             '--network-dir', archive.parent, '--report', report],
            capture_output=True, text=True, timeout=120, env=env)
        text = report.read_text()
        self.assertEqual(result.returncode, 1, text)
        self.assertIn('SKIPPED fresh', text)

    def test_fresh_gate_refuses_a_table_for_another_program(self):
        sys.path.insert(0, str(ROOT / 'tools/release'))
        import fresh_results
        archive = self.archive()
        digest = fresh_results.archive_program_sha(archive)
        folder = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        network_dir = folder / 'network mount'
        network_dir.mkdir()
        (folder / 'bwrap').write_text('#!/bin/sh\nexit 0\n')
        (folder / 'bwrap').chmod(0o755)
        table = {'program_sha256': digest, 'legs': [
            {'leg': leg, 'result': fresh_results.SEEN, 'program_sha256': digest}
            for leg in fresh_results.RELEASE_LIST]}
        stub = ('#!/usr/bin/python3\nimport os, pathlib, sys\n'
                'target = pathlib.Path(sys.argv[sys.argv.index("--table") + 1])\n'
                'network = pathlib.Path(sys.argv[sys.argv.index("--network-dir") + 1])\n'
                'assert network == pathlib.Path(os.environ["FRESH_TEST_NETWORK"])\n'
                'target.write_text(os.environ["FRESH_TEST_TABLE"])\n')
        (folder / 'sh').write_text(stub)
        (folder / 'sh').chmod(0o755)
        def check(package, *, with_network=True):
            report = package.parent / 'report-fresh-mismatch'
            args = ['--network-dir', network_dir] if with_network else []
            result = subprocess.run(
                [sys.executable, TOOL, package, '--only', 'fresh', '--report', report, *args],
                capture_output=True, text=True, timeout=60,
                env=dict(os.environ, PATH=str(folder) + os.pathsep + os.environ['PATH'],
                         FRESH_TEST_TABLE=json.dumps(table), FRESH_TEST_NETWORK=str(network_dir)))
            return result.returncode, report.read_text()

        code, text = check(archive)
        self.assertEqual(code, 0, text)
        self.assertIn('release-check: PASS', text)
        code, text = check(archive, with_network=False)
        self.assertEqual(code, 1, text)
        self.assertIn('preflight.network_filesystem: NOT RUN (give --network-dir', text)
        complete = table['legs']
        for row in complete:
            with self.subTest(missing=row['leg']):
                table['legs'] = [other for other in complete if other != row]
                code, text = check(archive)
                self.assertEqual(code, 1, text)
                self.assertIn(f"{row['leg']}: missing", text)
        table['legs'] = complete
        table['program_sha256'] = '0' * 64
        code, text = check(archive)
        self.assertEqual(code, 1, text)
        self.assertIn('program_sha256 does not match the archive', text)
        table['program_sha256'] = digest
        changed = self.archive(script='#!/bin/sh\necho different\n')
        code, text = check(changed)
        self.assertEqual(code, 1, text)
        self.assertIn('program_sha256 does not match the archive', text)

    def test_perf(self):
        fake = '''#!/bin/sh
case "$1" in
  --version) echo 'wefton 9.9.9';;
  setup) for last; do :; done; mkdir -p "$last/sandbox"; echo '{}' > "$last/sandbox/approved-roots.json";;
  project) echo '{"id": "project_perf_test"}';;
  task) echo '{"taskId": "task_perf_test"}';;
  mcp) cat >/dev/null; printf 'f1\\nf2\\n';;
  status) {body};;
esac
'''
        # Only status exceeds its budget. An unstable scenario gets up to
        # ten samples, so sleeping in all three unmatched commands alone
        # could consume the entire 300 seconds.
        code, report = self.check('perf', self.archive(script=fake), timeout=300)
        self.assertEqual(code, 0, report)
        self.assertIn('PASS    perf', report)
        code, report = self.check('perf', self.archive(body='sleep 10', script=fake), timeout=300)
        self.assertEqual(code, 1, report)
        self.assertIn('FAIL    perf', report)
        self.assertIn('1 over budget', report)


if __name__ == '__main__':
    unittest.main()
