import os
import signal
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier
import tempfile
import time
from unittest.mock import patch

from release_fixture import TOOLS, Repository, environment, export_release, git

# One lane command for the caller-death tests. It records the session leader,
# its supervisor ($PPID), one child and one detached grandchild outside the
# checkout; the child writes a late marker 2s after it starts.
PROBE_COMMAND = ('echo $$ > "$PROBE/leader"; echo $PPID > "$PROBE/sup"; '
                 'setsid bash -c \'echo $$ > "$PROBE/detached"; sleep 30\' & '
                 'bash -c \'echo $$ > "$PROBE/child"; sleep 2; touch "$PROBE/late"\' & wait')

# A real exporter in its own process, with the rehearsal reduced to the probe
# lane. argv: <tools> <root> <destination> <lane command>.
DRIVER_EXPORT = """\
import pathlib
import sys
sys.path.insert(0, sys.argv[1])
from unittest.mock import patch
import export_release
ci = export_release.public_ci
with (patch.object(ci, 'LANES', {'probe': (sys.argv[4],)}),
      patch.object(ci, 'FETCH', 'true'),
      patch.object(ci, 'BUDGET', 120)):
    export_release.export(pathlib.Path(sys.argv[2]), pathlib.Path(sys.argv[3]),
                          build=False)
"""


class Publication(Repository):
    def setUp(self):
        super().setUp()
        self.path = self.track('readme', b'checked')
        self.commit()

    def test_export_names_linux_requirement_before_public_ci(self):
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        with (patch.object(export_release.sys, 'platform', 'darwin'),
              patch.object(export_release.public_ci, 'check') as check):
            result = self.export()
        self.assertIn('public CI requires Linux', result.stderr)
        check.assert_not_called()
        self.assertEqual((result.returncode, self.out.exists()), (2, False))

    def test_check_lane_preserves_cargo_target_directory(self):
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        ci = export_release.public_ci
        lanes = {'check': ('test "$CARGO_TARGET_DIR" = "$EXPECTED"',),
                 'deny': ('test "$CARGO_TARGET_DIR" != "$EXPECTED"',)}
        for target in ('relative build', str(self.base / 'warm build')):
            with (self.subTest(target=target), patch.object(ci, 'LANES', lanes),
                  patch.object(ci, 'FETCH', 'true'),
                  patch.dict(os.environ, CARGO_TARGET_DIR=target, EXPECTED=target)):
                self.out = self.base / ('export-' + os.path.basename(target))
                export_release.export(self.root, self.out, build=False)
                self.assertTrue(self.out.is_dir())

    def test_export_rejects_failed_public_ci_before_rename(self):
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        # Exercise the actual checkout and command runner. A file created
        # by the checks must never appear in the published repository.
        lanes = {'check': ('test ! -e release-private && touch scratch',),
                 'deny': ('exit 37',)}
        with (patch.object(export_release.public_ci, 'LANES', lanes),
              patch.object(export_release.public_ci, 'FETCH', 'true'),
              patch.dict(os.environ, WEFTON_CARGO='true')):
            failed = self.export()
            self.assertIn('public CI failed [deny] exit 37', failed.stderr)
            self.assertNotIn('TIMEOUT', failed.stderr)
            self.assertEqual((failed.returncode, self.out.exists()), (2, False))
            self.assertFalse(list(self.base.glob('.wefton-export-*')))
            lanes['deny'] = ('true',)
            self.assertEqual(self.export().returncode, 0)
            self.assertFalse((self.out / 'scratch').exists())

    def test_non_linux_export_explains_public_ci_requirement_before_clone(self):
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        with (patch.object(sys, 'platform', 'darwin'),
              patch.object(export_release.public_ci, 'check') as check):
            result = self.export()
        self.assertEqual((result.returncode, self.out.exists()), (2, False))
        self.assertIn('public CI requires Linux / 公開版本檢查需要 Linux', result.stderr)
        check.assert_not_called()
        self.assertFalse(list(self.base.glob('.wefton-export-*')))

    def test_public_ci_preserves_relative_cargo_target_for_check_only(self):
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        lanes = {'check': ('test "$CARGO_TARGET_DIR" = "build dir"',),
                 'tools': ('test "$CARGO_TARGET_DIR" != "build dir"',)}
        with (patch.object(export_release.public_ci, 'LANES', lanes),
              patch.object(export_release.public_ci, 'FETCH', 'true'),
              patch.dict(os.environ, WEFTON_CARGO='true', CARGO_TARGET_DIR='build dir')):
            result = self.export()
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_public_ci_timeout_rejects_even_without_extra_build(self):
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        with patch.object(export_release.public_ci, 'time') as clock:
            clock.monotonic.side_effect = [0, export_release.public_ci.BUDGET + 1]
            with self.assertRaisesRegex(export_release.Rejection, 'TIMEOUT.*clone'):
                export_release.export(self.root, self.out, build=False)
        self.assertFalse(self.out.exists())

    def test_public_ci_reaps_grandchild_before_cleanup(self):
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        # The marker lives outside the disposable checkout. A surviving
        # grandchild can still write it after the export has returned.
        command = ('echo $$ > "$PROBE/leader"; '
                   'setsid bash -c \'echo $$ > "$PROBE/detached"; sleep 2\' & '
                   'bash -c \'echo $$ > "$PROBE/child"; sleep 2; touch "$PROBE/late"\' & wait')
        ci = export_release.public_ci
        with (patch.object(ci, 'LANES', {'deny': ('exit 124',), 'probe': (command,)}),
              patch.object(ci, 'FETCH', 'true'),
              patch.object(ci, 'BUDGET', 1),
              patch.dict(os.environ, PROBE=str(self.base), WEFTON_CARGO='true')):
            failed = self.export()
        self.assertEqual((failed.returncode, self.out.exists()), (2, False))
        for name in ('leader', 'child', 'detached'):
            pid = int((self.base / name).read_text())
            self.assertGreater(pid, 1)
            self.assertFalse(os.path.exists(f'/proc/{pid}'))
        self.assertIn('TIMEOUT [probe]', failed.stderr)
        time.sleep(2.1)
        self.assertFalse((self.base / 'late').exists())
        self.assertFalse(list(self.base.glob('public-ci-*')))

    def _wait_pid(self, name, timeout=15):
        path = self.base / name
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                pid = int(path.read_text().strip())
            except (FileNotFoundError, ValueError):
                time.sleep(0.05)
                continue
            self.assertGreater(pid, 1)
            return pid
        self.fail(f'{name} probe never appeared')

    def _assert_probe_quiet(self):
        # The supervisor exits only after its bounded ending, so its exit
        # proves the ending ran; then no recorded process may live and the
        # late marker must never appear, even past the child's 2s sleep.
        sup = int((self.base / 'sup').read_text().strip())
        deadline = time.monotonic() + 15
        while os.path.exists(f'/proc/{sup}') and time.monotonic() < deadline:
            time.sleep(0.05)
        for name in ('leader', 'child', 'detached', 'sup'):
            pid = int((self.base / name).read_text().strip())
            self.assertGreater(pid, 1)
            self.assertFalse(os.path.exists(f'/proc/{pid}'), name)
        late_by = (self.base / 'child').stat().st_mtime + 3
        time.sleep(max(0.0, late_by - time.time()))
        self.assertFalse((self.base / 'late').exists())

    def _write_driver(self):
        driver = self.base / 'driver_export.py'
        driver.write_text(DRIVER_EXPORT)
        return driver

    def _driver_argv(self, driver):
        return [sys.executable, str(driver), str(TOOLS), str(self.root), str(self.out),
                PROBE_COMMAND]

    def _driver_env(self):
        return environment(PROBE=str(self.base), PYTHONDONTWRITEBYTECODE='1')

    def _track(self, proc):
        def reap():
            if proc.poll() is None:
                self.assertGreater(proc.pid, 1)
                proc.kill()
                proc.wait(timeout=15)
        self.addCleanup(reap)

    def test_supervisor_sigterm_ends_pinned_children(self):
        import threading
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        ci = export_release.public_ci
        errors = []

        def run_export():
            try:
                with (patch.object(ci, 'LANES', {'probe': (PROBE_COMMAND,)}),
                      patch.object(ci, 'FETCH', 'true'),
                      patch.object(ci, 'BUDGET', 120),
                      patch.dict(os.environ, PROBE=str(self.base))):
                    export_release.export(self.root, self.out, build=False)
            except Exception as exc:
                errors.append(exc)

        thread = threading.Thread(target=run_export)
        thread.start()
        self.addCleanup(thread.join, 30)
        sup = self._wait_pid('sup')
        os.kill(sup, signal.SIGTERM)
        thread.join(30)
        self.assertFalse(thread.is_alive())
        self.assertEqual(len(errors), 1)
        self.assertIsInstance(errors[0], export_release.Rejection)
        self.assertIn('public CI failed [probe]', str(errors[0]))
        self._assert_probe_quiet()
        # The staging folder is removed only after the bounded ending.
        self.assertFalse(list(self.base.glob('public-ci-*')))
        self.assertFalse(list(self.base.glob('.wefton-export-*')))

    def test_exporter_sigkill_ends_rehearsal(self):
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        exporter = subprocess.Popen(self._driver_argv(self._write_driver()),
                                    env=self._driver_env(),
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self._track(exporter)
        self._wait_pid('sup')
        self.assertIsNone(exporter.poll())
        self.assertGreater(exporter.pid, 1)
        exporter.send_signal(signal.SIGKILL)
        self.assertEqual(exporter.wait(timeout=15), -signal.SIGKILL)
        try:
            exporter.communicate(timeout=15)
        except subprocess.TimeoutExpired:
            self.fail('rehearsal children outlived the exporter and hold its output')
        self._assert_probe_quiet()

    def test_terminal_close_ends_rehearsal(self):
        try:
            import fcntl
            import termios
        except ImportError:
            self.skipTest('no controlling terminal support')
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        master, slave = os.openpty()
        state = {'master': master}

        def close_master():
            fd = state.pop('master', None)
            if fd is not None:
                try:
                    os.close(fd)
                except OSError:
                    pass

        self.addCleanup(close_master)

        def new_session_with_terminal():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        exporter = subprocess.Popen(
            self._driver_argv(self._write_driver()), env=self._driver_env(),
            stdin=slave, stdout=slave, stderr=slave,
            preexec_fn=new_session_with_terminal)
        self._track(exporter)
        os.close(slave)
        self._wait_pid('sup')
        # The exporter really is the foreground group of the fresh terminal.
        self.assertEqual(os.tcgetpgrp(master), exporter.pid)
        close_master()
        self.assertEqual(exporter.wait(timeout=15), -signal.SIGHUP)
        self._assert_probe_quiet()

    def test_public_ci_targets_are_beside_export_or_warm(self):
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        ci = export_release.public_ci
        lanes = {'check': ('test "$CARGO_TARGET_DIR" = "${WARM:-$RUNNER_TEMP/check}"',),
                 'deny': ('echo "$CARGO_TARGET_DIR" > "$PROBE/deny"',)}
        for warm in ('', str(self.base / 'warm')):
            with (patch.object(ci, 'LANES', lanes), patch.object(ci, 'FETCH', 'true'),
                  patch.dict(os.environ, PROBE=str(self.base), CARGO_TARGET_DIR=warm, WARM=warm)):
                ci.check(self.root, False)
            deny = (self.base / 'deny').read_text().strip()
            self.assertTrue(deny.startswith(str(self.base / 'public-ci-')))
            self.assertFalse(list(self.base.glob('public-ci-*')))

    def test_export_names_the_runs_it_left_out(self):
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        ci = export_release.public_ci
        with (patch.object(ci, 'LANES', {'deny': ('true',)}),
              patch.object(ci, 'FETCH', 'true'),
              patch.dict(os.environ, WEFTON_CARGO='true')):
            result = self.export()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.count(ci.NOT_RUN_LINE), 1)
        self.assertNotIn('NOT RUN', result.stderr)

    def test_public_ci_runs_steps_in_the_callers_session(self):
        # No namespace, no private manager: the rehearsal checks what it can
        # check truthfully in its own session, and names the rest as left out.
        self.track('Cargo.toml', b'[workspace]\n')
        self.commit()
        ci = export_release.public_ci
        command = 'test "$(readlink /proc/self/ns/pid)" = "$OUTSIDE"'
        with (patch.object(ci, 'LANES', {'deny': (command,)}),
              patch.object(ci, 'FETCH', 'true'),
              patch.dict(os.environ, OUTSIDE=os.readlink('/proc/self/ns/pid'),
                         WEFTON_CARGO='true')):
            ci.check(self.root, False)

    def test_public_ci_refuses_a_failing_step(self):
        ci = export_release.public_ci
        with (patch.object(ci, 'LANES', {'deny': ('false',)}),
              patch.object(ci, 'FETCH', 'true')):
            with self.assertRaises(subprocess.CalledProcessError):
                ci.check(self.root, False)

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
