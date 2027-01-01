#!/usr/bin/env python3
"""Check a packaged build: one line per check, a report file, PASS or FAIL.

Every run uses a temporary HOME and data folder. Only processes this script
started (found by a marker in their environment) are stopped. A check that
cannot run here is SKIPPED with the reason, and the result is then not PASS.
"""
import argparse
import hashlib
import json
import os
import pathlib
import pwd
import re
import shutil
import signal
import socket
import subprocess
import sys
import tarfile
import tempfile
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import fresh_results  # noqa: E402
import release_package  # noqa: E402

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]

# Limits. Raise one only together with the measurement that justifies it.
MAX_PEAK_RSS_MIB = 512
MAX_SETUP_SECONDS = 120
MAX_OFFLINE_SECONDS = 180
COMMAND_SECONDS = 300
MARKER = 'WEFTON_RELEASE_CHECK'


class Fail(Exception):
    pass


class Skip(Exception):
    pass


class Sandbox:
    """A temporary HOME with the archive installed by the shipped installer."""

    def __init__(self, archive, release_dir, program_sha, hand_records, network_dir):
        self.archive = archive
        self.release_dir = release_dir
        self.program_sha = program_sha
        self.hand_records = hand_records
        self.network_dir = network_dir
        self.base = pathlib.Path(tempfile.mkdtemp(prefix='wefton-release-check-'))
        self.home = self.base / 'home'
        self.data = self.base / 'data'
        self.tmp = self.base / 'tmp'
        for folder in (self.home, self.tmp):
            folder.mkdir()
        self.mark = f'{os.getpid()}-{self.base.name}'
        self.env = {'HOME': str(self.home), 'TMPDIR': str(self.tmp), 'LANG': 'C.UTF-8',
                    'PATH': '/usr/local/bin:/usr/bin:/bin', MARKER: self.mark}
        self.binary = self.home / '.local/bin/wefton'

    def run(self, *command, prefix=(), seconds=COMMAND_SECONDS):
        try:
            return subprocess.run([*prefix, *map(str, command)], env=self.env, cwd=self.home,
                                  capture_output=True, text=True, errors='replace',
                                  timeout=seconds, stdin=subprocess.DEVNULL,
                                  start_new_session=True)
        except subprocess.TimeoutExpired:
            raise Fail(f'no answer within {seconds} s: {command[1] if len(command) > 1 else command[0]}')

    def install(self):
        folder = self.release_dir
        result = self.run('sh', folder / 'install.sh', '--archive', self.archive,
                          '--sums', folder / 'SHA256SUMS')
        if result.returncode or not self.binary.is_file():
            raise Fail(f'install.sh failed: {tail(result)}')

    def setup_args(self):
        return [self.binary, 'setup', '--defaults', '--no-project', '--json',
                '--data-dir', self.data]

    def processes(self):
        """PIDs that carry this sandbox's marker."""
        wanted = f'{MARKER}={self.mark}'.encode()
        found = []
        for entry in pathlib.Path('/proc').iterdir():
            if entry.name.isdigit() and int(entry.name) != os.getpid():
                try:
                    if wanted in (entry / 'environ').read_bytes().split(b'\0'):
                        found.append(int(entry.name))
                except OSError:
                    pass
        return found

    def close(self):
        for pid in self.processes():
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        shutil.rmtree(self.base, ignore_errors=True)


def tail(result):
    return (result.stderr or result.stdout).strip()[-400:]


def check_install(box):
    """Install into an empty HOME, set up, upgrade from the same archive."""
    box.install()
    version = box.run(box.binary, '--version')
    if version.returncode or not version.stdout.strip():
        raise Fail(f'--version failed: {tail(version)}')
    expected = re.match(r'wefton-(\d[^-]*)-', box.archive.name)
    if not expected or expected[1] not in version.stdout:
        raise Fail(f'version text does not match the archive name: {version.stdout.strip()}')
    first = box.run(*box.setup_args())
    if first.returncode or not box.data.is_dir():
        raise Fail(f'setup failed: {tail(first)}')
    kept = box.data / 'release-check-user-file'
    kept.write_text('kept\n')
    before = sorted(p.name for p in box.data.iterdir())
    box.install()
    again = box.run(*box.setup_args())
    if again.returncode:
        raise Fail(f'setup after upgrade failed: {tail(again)}')
    lost = set(before) - {p.name for p in box.data.iterdir()}
    if lost or kept.read_text() != 'kept\n':
        raise Fail(f'upgrade lost data: {sorted(lost)}')
    return version.stdout.strip()


def check_resume(box):
    """A setup killed half-way finishes when run again."""
    box.install()
    process = subprocess.Popen(list(map(str, box.setup_args())), env=box.env, cwd=box.home,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                               stdin=subprocess.DEVNULL, start_new_session=True)
    deadline = time.monotonic() + 30
    while not box.data.is_dir() and process.poll() is None and time.monotonic() < deadline:
        time.sleep(0.01)
    time.sleep(0.2)
    interrupted = process.poll() is None
    if interrupted:
        os.killpg(process.pid, signal.SIGKILL)
    process.wait()
    result = box.run(*box.setup_args())
    if result.returncode:
        raise Fail(f'setup after an interrupted setup failed: {tail(result)}')
    return 'interrupted' if interrupted else 'setup finished before it could be interrupted'


def check_leftovers(box):
    """No process, mount, socket or temporary file remains."""
    box.install()
    result = box.run(*box.setup_args())
    if result.returncode:
        raise Fail(f'setup failed: {tail(result)}')
    deadline = time.monotonic() + 5
    while box.processes() and time.monotonic() < deadline:
        time.sleep(0.1)
    problems = []
    if box.processes():
        problems.append(f'processes still running: {box.processes()}')
    mounts = [line.split()[1] for line in open('/proc/mounts') if str(box.base) in line]
    if mounts:
        problems.append(f'mounts: {mounts}')
    temporary = [str(p.relative_to(box.tmp)) for p in box.tmp.rglob('*')]
    if temporary:
        problems.append(f'temporary files: {temporary[:5]}')
    sockets = [str(p) for p in box.base.rglob('*') if p.is_socket()]
    if sockets:
        problems.append(f'sockets: {sockets[:5]}')
    if problems:
        raise Fail('; '.join(problems))
    return 'nothing left'


def check_resources(box):
    """Peak memory and time of setup stay under the limits; idle is empty."""
    box.install()
    measure = ('import resource,subprocess,sys;'
               'c=subprocess.run(sys.argv[1:],capture_output=True).returncode;'
               'print(c,resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)')
    start = time.monotonic()
    result = box.run(sys.executable, '-c', measure, *box.setup_args())
    seconds = time.monotonic() - start
    code, kib = map(int, result.stdout.split())
    if code:
        raise Fail('setup failed')
    detail = f'peak {kib // 1024} MiB (limit {MAX_PEAK_RSS_MIB}), {seconds:.1f} s (limit {MAX_SETUP_SECONDS})'
    if kib // 1024 > MAX_PEAK_RSS_MIB or seconds > MAX_SETUP_SECONDS:
        raise Fail(detail)
    time.sleep(1)
    if box.processes():
        raise Fail(f'a process stays when idle: {box.processes()}')
    return detail


def check_offline(box):
    """First run without a network answers in time and says what needs it."""
    cut = ('unshare', '--user', '--map-current-user', '--net')
    if not shutil.which('unshare') or subprocess.run([*cut, 'true'], capture_output=True).returncode:
        raise Skip('cannot create a network-less namespace here')
    box.install()
    result = box.run(*box.setup_args(), prefix=cut, seconds=MAX_OFFLINE_SECONDS)
    text = result.stdout + result.stderr
    if result.returncode and not re.search(r'(?i)network|offline|網路|離線', text):
        raise Fail(f'failed without naming the network: {tail(result)}')
    return f'exit {result.returncode}'


def private_strings():
    """Names of this machine that must not be inside a release."""
    values = {socket.gethostname(), pwd.getpwuid(os.getuid()).pw_name,
              os.environ.get('HOME', ''), str(ROOT)}
    return {v.encode() for v in values if len(v) > 4 and v not in ('runner', '/root', 'localhost')}


def check_leaks(box):
    """The tracked source and the archive contents, including the binary."""
    source = subprocess.run([sys.executable, HERE / 'leak_scan.py', '--root', ROOT],
                            capture_output=True, text=True)
    if source.returncode:
        raise Fail(f'source scan: {source.stdout.strip()[-400:]}')
    unpacked = box.base / 'unpacked'
    with tarfile.open(box.archive) as tar:
        tar.extractall(unpacked, filter='data')
    sys.path.insert(0, str(HERE))
    import leak_scan
    words, _ = leak_scan.load_private(ROOT)
    patterns = {name: re.compile(value.encode()) for name, value in words.items()}
    # Made-up paths and hosts in the program's own help and rules are expected,
    # so compiled files are searched for this machine's names and private words.
    needles = private_strings()
    problems = []
    for path in sorted(p for p in unpacked.rglob('*') if p.is_file()):
        data = path.read_bytes()
        name = path.relative_to(unpacked)
        problems += [f'{name}: names the build machine' for n in needles if n in data]
        problems += [f'{name}: {label}' for label, p in patterns.items() if p.search(data)]
    if problems:
        raise Fail('; '.join(sorted(set(problems))[:8]))
    return f'{len(needles)} machine names, {len(patterns)} private patterns'


def check_contents(box):
    """Checksums and the files a binary copy must carry."""
    with (box.release_dir / 'SHA256SUMS').open('rb') as sums:
        manifest = sums.read(16 * 1024 + 1)
    if len(manifest) > 16 * 1024:
        raise Fail('SHA256SUMS exceeds 16 KiB')
    files = {box.archive.name: box.archive,
             'runtime-list.json': box.release_dir / 'runtime-list.json',
             'install.sh': box.release_dir / 'install.sh'}
    for line in manifest.decode('ascii').splitlines():
        digest, name = line.split(maxsplit=1)
        path = files.pop(name.removeprefix('*'), None)
        if path is None:
            raise Fail(f'unexpected or duplicate SHA256SUMS entry: {name}')
        with path.open('rb') as artifact:
            release_package.check_archive_file(artifact)
            actual = hashlib.file_digest(artifact, 'sha256').hexdigest()
        if actual != digest:
            raise Fail(f'checksum mismatch: {name}')
    if files:
        raise Fail(f'missing SHA256SUMS entries: {", ".join(files)}')
    return f'{len(release_package.MEMBERS)} archive members'


def check_uninstall(box):
    """`wefton uninstall` removes the program and keeps the data."""
    box.install()
    box.data.mkdir(mode=0o700, exist_ok=True)
    sentinel = box.data / 'project-note'
    sentinel.write_text('keep me')
    plan = box.run(box.binary, 'uninstall', '--json', '--data-dir', box.data)
    if 'uninstall_not_in_first_release' in plan.stdout + plan.stderr:
        raise Skip('this build has no uninstall command')
    try:
        plan_id = json.loads(plan.stdout).get('planId')
    except (ValueError, AttributeError) as error:
        raise Fail(f'unreadable uninstall preview: {tail(plan)}') from error
    if plan.returncode or not plan_id:
        raise Fail(f'uninstall preview failed: {tail(plan)}')
    done = box.run(box.binary, 'uninstall', '--yes', '--plan', plan_id, '--data-dir', box.data)
    if (done.returncode or box.binary.exists() or box.binary.is_symlink()
            or not sentinel.is_file() or sentinel.read_text() != 'keep me'
            or not (box.home / '.local/share/wefton/installed').is_file()):
        raise Fail(f'uninstall failed: {tail(done)}')
    return 'program removed'


def check_task(box):
    """One full task needs signed-in vendor programs, which only a person has."""
    script = os.environ.get('WEFTON_RELEASE_TASK_SCRIPT')
    if not script:
        raise Skip('a release build runs only reviewed, signed-in vendor programs; '
                   'set WEFTON_RELEASE_TASK_SCRIPT to a script that drives one task')
    box.install()
    result = box.run(script, box.binary, box.data)
    if result.returncode:
        raise Fail(tail(result))
    return 'task done'


def check_fresh(box):
    """The fresh-install rehearsal: from nothing to working on an empty
    Linux, in bubblewrap. It passes only when every leg of its release list
    is SEEN; a leg a person ran counts through a record that names this
    archive's program (--hand-record)."""
    if box.network_dir is None:
        raise Fail('preflight.network_filesystem: NOT RUN (give --network-dir on a network filesystem)')
    if not shutil.which('bwrap'):
        raise Skip('fresh needs bwrap on PATH (sudo apt update && sudo apt install bubblewrap)')
    script = ROOT / 'scripts/tests/fresh-rehearsal.sh'
    with tempfile.TemporaryDirectory() as folder:
        table = pathlib.Path(folder) / 'table.json'
        command = ['sh', str(script), '--table', str(table),
                   '--package', str(box.archive), '--network-dir', str(box.network_dir)]
        for record in box.hand_records:
            command += ['--hand-record', str(pathlib.Path(record).resolve())]
        result = subprocess.run(command, capture_output=True, text=True,
                                errors='replace', cwd=ROOT, timeout=10800)
        try:
            with table.open('rb') as result_table:
                data = result_table.read(1024 * 1024 + 1)
            if len(data) > 1024 * 1024:
                raise ValueError('result table exceeds 1 MiB')
            document = json.loads(data)
        except (OSError, ValueError):
            raise Fail('the rehearsal wrote no result table: ' + tail(result))
    unseen = fresh_results.check_table(document, program_sha=box.program_sha)
    if unseen:
        raise Fail(f'not seen ({len(unseen)}): ' + '; '.join(unseen))
    if result.returncode:
        raise Fail(f'rehearsal exited {result.returncode}: {tail(result)}')
    return f'every leg of the release list seen ({len(document["legs"])})'


def check_perf(box):
    """Quick perf-budget subset against the installed binary (release only)."""
    if sys.platform != 'linux':
        raise Skip('perf subset needs Linux')
    if not pathlib.Path('/usr/bin/time').is_file():
        raise Skip('perf subset needs GNU time')
    script, budget = HERE / 'perf_check.py', ROOT / 'xtask' / 'perf-budget.json'
    if not script.is_file() or not budget.is_file():
        raise Skip('perf budget files missing from the tree')
    box.install()
    result = subprocess.run(
        [sys.executable, str(script), '--binary', str(box.binary),
         '--budget', str(budget)],
        env=box.env, cwd=box.home, capture_output=True, text=True,
        errors='replace', timeout=COMMAND_SECONDS, stdin=subprocess.DEVNULL,
        start_new_session=True)
    if result.returncode:
        raise Fail((result.stdout + result.stderr).strip()[-400:])
    return (result.stdout or 'ok').strip().splitlines()[-1][:120]


CHECKS = {'contents': check_contents, 'install': check_install, 'resume': check_resume,
          'leftovers': check_leftovers, 'resources': check_resources,
          'offline': check_offline, 'leaks': check_leaks, 'uninstall': check_uninstall,
          'task': check_task, 'perf': check_perf, 'fresh': check_fresh}


def run_checks(args, archive, program_sha, archive_error):
    network_dir = args.network_dir.resolve() if args.network_dir is not None else None
    lines, states = [], []
    for name in args.only or CHECKS:
        if archive_error is not None:
            state, detail = 'FAIL', archive_error
        else:
            box = Sandbox(archive, args.archive.parent, program_sha, args.hand_record, network_dir)
            try:
                state, detail = 'PASS', CHECKS[name](box)
            except Skip as why:
                state, detail = 'SKIPPED', str(why)
            except Fail as why:
                state, detail = 'FAIL', str(why)
            except Exception as error:
                state, detail = 'FAIL', f'{type(error).__name__}: {error}'
            finally:
                box.close()
        states.append(state)
        lines.append(f'{state:7} {name}: {" ".join(str(detail).split())}')
        print(lines[-1], flush=True)
    verdict = 'PASS' if set(states) == {'PASS'} else 'FAIL'
    lines.append(f'release-check: {verdict}')
    print(lines[-1])
    args.report.write_text('\n'.join(lines) + '\n', encoding='utf-8')
    return 0 if verdict == 'PASS' else 1


def main():
    parser = argparse.ArgumentParser(description='Check a release archive / 檢查發行壓縮檔')
    parser.add_argument('archive', type=pathlib.Path,
                        help='wefton-*.tar.gz, with install.sh, runtime-list.json and SHA256SUMS beside it')
    parser.add_argument('--only', action='append', choices=list(CHECKS))
    parser.add_argument('--hand-record', action='append', default=[],
                        help='a record of a rehearsal leg a person ran (fresh)')
    parser.add_argument('--network-dir', type=pathlib.Path,
                        help='a folder on a network filesystem for the fresh preflight check')
    parser.add_argument('--report', type=pathlib.Path, default=pathlib.Path('release-check.txt'))
    args = parser.parse_args()
    args.archive = args.archive.resolve()
    if not args.archive.is_file():
        print('archive not found / 找不到壓縮檔', file=sys.stderr)
        return 2
    with tempfile.TemporaryDirectory(prefix='wefton-release-package-') as folder:
        archive = pathlib.Path(folder) / args.archive.name
        program_sha, archive_error = None, None
        try:
            release_package.copy_archive(args.archive, archive)
            program_sha = release_package.archive_program_sha(archive)
        except release_package.ARCHIVE_ERRORS as error:
            archive_error = f'invalid release archive: {error}'
        return run_checks(args, archive, program_sha, archive_error)


if __name__ == '__main__':
    sys.exit(main())
