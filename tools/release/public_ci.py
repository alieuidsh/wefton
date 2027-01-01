"""Run the public CI commands on a disposable checkout before export."""
from concurrent.futures import ThreadPoolExecutor
import ctypes
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import time

# test_workflows compares these commands to every run block in ci.yml.
# The runner installs its prerequisites. A release host must have them.
FETCH = 'cargo fetch --locked'
# Full Rust tests need GitHub's disposable runner. They can exhaust a
# developer machine, and a user namespace can expose root-owned files
# with no known owner, which the product refuses. The rehearsal keeps
# formatting, lint and every internal check, and runs each owning
# command's list form instead, which proves the command builds and the
# set list parses.
# ci.yml itself keeps the full command.
REDUCED = {
    'cargo xtask ci-tests run "$SET"': 'cargo xtask ci-tests --list',
    'cargo xtask ci-tests --list-json --github-output >> "$GITHUB_OUTPUT"':
        'cargo xtask ci-tests --list-json',
}
# The xtask check steps `--skip-tests` leaves out, also named in
# NOT_RUN_LINE and pinned by test_workflows against xtask/src/check.rs.
SKIPPED_TEST_STEPS = ('test', 'test-wefton-test-runtime', 'test-wefton-pdf')
# The test sets REDUCED leaves out, also named in NOT_RUN_LINE and pinned
# by test_workflows against xtask/src/ci_tests.rs: every set there must be
# named here, so a set added to the command fails there until the
# rehearsal names it as not run.
SKIPPED_TEST_SETS = (
    'core-1of4', 'core-2of4', 'core-3of4', 'core-4of4',
    'realiso-1of12', 'realiso-2of12', 'realiso-3of12', 'realiso-4of12',
    'realiso-5of12', 'realiso-6of12', 'realiso-7of12', 'realiso-8of12',
    'realiso-9of12', 'realiso-10of12', 'realiso-11of12', 'realiso-12of12',
    'pdf-only', 'doctests',
)
# One plain line naming what was NOT run and where it runs instead. Printed
# once per export. Never a line that reads as "all of CI passed".
NOT_RUN_LINE = (
    'public CI NOT RUN: the Rust tests, the `cargo xtask check --frozen` steps '
    f"({', '.join(SKIPPED_TEST_STEPS)}) and the `cargo xtask ci-tests run` sets "
    f"({', '.join(SKIPPED_TEST_SETS)}); they run in the merge gate on this "
    'source and in ci.yml on GitHub, which release.yml requires to be green '
    'for the exact tagged commit'
)
LANES = {
    'freshness': ('python3 tools/runtime-list/freshness.py',),
    'tools': ('python3 tools/release/leak_scan.py --root .',
              'python3 -m unittest discover -s tools/release/tests'),
    'check': ('cargo fetch --locked',
              'cd engine && cargo metadata --locked --format-version 1 > /dev/null',
              'cargo xtask check --frozen --skip-tests'),
    'matrix': ('cargo fetch --locked',
               'cargo xtask ci-tests --list',
               'cargo xtask ci-tests --list-json'),
    'deny': ('cargo deny check bans licenses sources',
             'cd engine && cargo deny check bans licenses sources',
             'cargo deny check advisories',
             'cd engine && cargo deny --config ../deny.toml check advisories',
             'cargo fetch --locked',
             'cargo xtask check-notice',
             'cargo xtask check-notice --texts "$RUNNER_TEMP/licences.txt"'),
}


# Without the test runs, clippy and the release build dominate. Keep
# headroom for cold builds and load up to the CI job limit.
BUDGET = 120 * 60
TIMEOUT = 124


def _reset_child_signals():
    # The guard ignores hangup and interrupt so a closed terminal does not
    # end it before it reaps. A lane command must start clean instead, as
    # if launched from a fresh shell: every catchable signal back to its
    # default action and an empty mask, so close and interrupt reach it.
    for number in range(1, getattr(signal, 'NSIG', 65)):
        try:
            signal.signal(number, signal.SIG_DFL)
        except (OSError, RuntimeError, ValueError):
            continue
    try:
        signal.pthread_sigmask(signal.SIG_SETMASK, [])
    except (AttributeError, OSError, RuntimeError, ValueError):
        pass


def reap_finished(exclude):
    # The guard adopts orphaned trees. Reap those that already ended,
    # leaving the session leader for its own wait, so an ended adoptee
    # never stays as a zombie until the whole lane is over.
    while True:
        try:
            finished = os.waitid(os.P_ALL, 0, os.WEXITED | os.WNOHANG | os.WNOWAIT)
        except ChildProcessError:
            return
        except InterruptedError:
            continue
        if finished is None:
            return
        if finished.si_pid == exclude:
            return
        try:
            os.waitpid(finished.si_pid, os.WNOHANG)
        except ChildProcessError:
            continue
        except InterruptedError:
            continue


def reap_descendants():
    # A test may create its own session. Once the leader exits, the kernel
    # reparents any remaining trees to this step's private subreaper.
    children = Path('/proc/thread-self/children')
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            if os.waitid(os.P_ALL, 0, os.WEXITED | os.WNOHANG):
                continue
        except ChildProcessError:
            return
        with children.open('rb') as stream:
            # Process only complete IDs. An unreaped child pins its PID.
            batch = stream.read(4096).split(b' ')[:-1]
        for item in batch:
            pid = int(item)
            if pid > 1:
                os.kill(pid, signal.SIGKILL)
        time.sleep(0.01)
    raise RuntimeError('public CI child cleanup timed out')


def exporter_gone(watch):
    """The exporter owns the write end and never writes: readable is EOF."""
    ready, _, _ = select.select([watch], [], [], 0)
    return bool(ready) and os.read(watch, 1) == b''


def terminate(child):
    """Boundedly end the pinned session leader; the caller reaps adoptees."""
    # The leader is unreaped, so it still pins the group it made itself.
    if child.poll() is None and child.pid > 1:
        os.killpg(child.pid, signal.SIGKILL)
    child.wait(timeout=30)


def supervise(deadline, watch, argv):
    # Run in a separate interpreter so adoption and waitid never cross
    # lanes or affect the process embedding the exporter.
    if sys.platform != 'linux':
        raise OSError('public CI requires Linux process supervision')
    # A closed terminal must not kill the guard before it reaps: hangup and
    # interrupt are ignored, and the exporter's end arrives as EOF on the
    # parent-owned pipe. SIGTERM funnels into the same bounded ending.
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    cancelled = []
    signal.signal(signal.SIGTERM, lambda signum, frame: cancelled.append(signum))
    pr_set_child_subreaper = 36
    if ctypes.CDLL(None, use_errno=True).prctl(pr_set_child_subreaper, 1, 0, 0, 0):
        raise OSError(ctypes.get_errno(), 'cannot supervise public CI')
    if time.monotonic() >= deadline:
        return TIMEOUT
    child = subprocess.Popen(argv, start_new_session=True, preexec_fn=_reset_child_signals)
    try:
        while True:
            reap_finished(child.pid)
            if cancelled or exporter_gone(watch):
                terminate(child)
                return 1
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                terminate(child)
                return TIMEOUT
            try:
                # Reserve TIMEOUT for our deadline, even if the command exits 124.
                return int(child.wait(timeout=min(0.5, remaining)) != 0)
            except subprocess.TimeoutExpired:
                pass
    finally:
        reap_descendants()


def check(work, build):
    deadline = time.monotonic() + BUDGET
    # Keep the checkout and independent Cargo targets on the export
    # filesystem, outside the published tree and off the host's /tmp.
    with tempfile.TemporaryDirectory(prefix='public-ci-', dir=work.parent) as tmp:
        root = Path(tmp) / 'public'
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith('GIT_')}
        env.pop('PYTHONPATH', None)
        env.update(RUNNER_TEMP=tmp, GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull,
                   PYTHONDONTWRITEBYTECODE='1')

        def run(step, argv, cwd, settings):
            start = time.monotonic()
            if start >= deadline:
                raise subprocess.TimeoutExpired(step, BUDGET)
            print(f'public CI {step}', flush=True)
            # The supervisor watches this pipe: EOF means the exporter is
            # gone, whatever ended it. Only this process holds the write end;
            # close-on-exec keeps it out of every other child.
            read_fd, write_fd = os.pipe()
            try:
                # Allow the supervisor both 30s cleanup waits before the outer guard.
                try:
                    result = subprocess.run(
                        [sys.executable, '-I', __file__, str(deadline), str(read_fd), *argv],
                        cwd=cwd, env=settings, umask=0o022, pass_fds=(read_fd,),
                        timeout=deadline - start + 65)
                except subprocess.TimeoutExpired as exc:
                    raise subprocess.TimeoutExpired(step, BUDGET) from exc
            finally:
                os.close(read_fd)
                os.close(write_fd)
            if result.returncode == TIMEOUT:
                raise subprocess.TimeoutExpired(step, BUDGET)
            if result.returncode:
                raise subprocess.CalledProcessError(result.returncode, step)
            print(f'public CI PASS {time.monotonic() - start:.1f}s {step}', flush=True)

        run('[clone] git clone', ['git', 'clone', '--quiet', '--no-local', str(work), str(root)],
            tmp, env)

        # The release tests compile examples offline. Fetch first so a
        # cold cache cannot silently skip the real envelope checks.
        run(f'[fetch] {FETCH}', FETCH.split(), root, env)

        def lane(name):
            # Only the main Rust job may reuse the caller's warmed build directory.
            target = Path(tmp) / name
            if name == 'check' and env.get('CARGO_TARGET_DIR'):
                target = env['CARGO_TARGET_DIR']
            settings = dict(env, CARGO_TARGET_DIR=str(target))
            for command in LANES[name]:
                run(f'[{name}] {command}', ['bash', '-eo', 'pipefail', '-c', command],
                    root, settings)
            if name == 'check' and build:
                run('[check] cargo build --locked -p wefton',
                    [env.get('WEFTON_CARGO', 'cargo'), 'build', '--locked', '-p', 'wefton'],
                    root, settings)

        with ThreadPoolExecutor(max_workers=len(LANES)) as pool:
            jobs = [pool.submit(lane, name) for name in LANES]
        # A failure in an earlier lane must not hide a later timeout.
        for job in jobs:
            if isinstance(job.exception(), subprocess.TimeoutExpired):
                job.result()
        for job in jobs:
            job.result()
        print(NOT_RUN_LINE, flush=True)


if __name__ == '__main__':
    sys.exit(supervise(float(sys.argv[1]), int(sys.argv[2]), sys.argv[3:]))
