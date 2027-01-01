#!/usr/bin/env python3
"""The fresh-install rehearsal: from nothing to working.

Walks what a new user does on a clean computer, in bubblewrap boxes with
an empty HOME: install from the package, setup, a first task with a
stand-in agent, its report, then broken-off runs (kill -9, full disk, no
network), an upgrade from the week-old program and back, the checks a
broken computer gets, and the time to the first task.

Every leg of the release list ends SEEN, FAILED, BY HAND or NOT RUN, and
the whole passes only when every leg is SEEN (see fresh_results.py). No
file of the product is edited; only what a person runs changes it.

The release package is built as scripts/package-release.sh does, with a
test list and a test key, never the real ones. Needs no root and no
network (cargo builds run --offline from a warm cache; the stub server
is 127.0.0.1). Needs bwrap, nsenter, git, cargo and python3 on PATH.

Usage: sh scripts/tests/fresh-rehearsal.sh [--only LEG...] [--report FILE]
           [--table FILE] [--hand-record FILE...] [--package ARCHIVE]
           [--network-dir DIR]
"""
import argparse
import contextlib
import datetime
import hashlib
import http.server
import json
import os
import pathlib
import re
import secrets
import select
import shlex
import shutil
import signal
import socket
import sqlite3
import struct
import subprocess
import sys
import tarfile
import tempfile
import traceback
import threading
import time
import functools

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
from fresh_results import (BY_HAND, BY_HAND_LEGS, FAILED, GROUPS,  # noqa: E402
                           NOT_RUN, Fail, Ledger, NotRun, archive_program_sha,
                           check_table)
from release_package import ARCHIVE_ERRORS, copy_archive  # noqa: E402

# Newest main commit strictly before this date (local midnight) is "the
# main of a week ago" for the compat leg.
OLD_CUTOFF = '2026-12-16'
# Test workflow pins baked into the rehearsal tree copy (mirrors the
# docs/release-checklist.md release step that sets the real pins, with test values).
TEST_PINS = '475081 815763'
TEST_KEY_ID = 'wefton-fresh-rehearsal-test'
# Budget for the first finished task, excluding the vendor turn itself.
FIRST_TASK_BUDGET_SECONDS = 120
COMMAND_SECONDS = 300

class Skip(Exception):
    pass


def log(message):
    print(message, flush=True)


def run(command, env=None, cwd=None, seconds=COMMAND_SECONDS, input_text=None):
    """Run a command on the build machine; Fail on timeout or bad exit."""
    try:
        result = subprocess.run(
            list(map(str, command)), env=env, cwd=cwd or ROOT,
            capture_output=True, text=True, errors='replace',
            timeout=seconds, input=input_text,
            stdin=subprocess.DEVNULL if input_text is None else None,
            start_new_session=True)
    except subprocess.TimeoutExpired:
        raise Fail(f'no answer within {seconds} s: {command}')
    return result


def cargo(*args, cwd=None, seconds=3600):
    command = [os.environ.get('CARGO', 'cargo'), *args]
    result = run(command, cwd=cwd, seconds=seconds)
    if result.returncode:
        raise Fail(f'{" ".join(command)} failed: {result.stderr.strip()[-2000:]}')
    return result


def git_date_cutoff():
    """Midnight before OLD_CUTOFF in the local timezone, as epoch seconds."""
    day = datetime.datetime.strptime(OLD_CUTOFF, '%Y-%m-%d')
    return int(day.replace(tzinfo=datetime.datetime.now().astimezone().tzinfo).timestamp())


def old_commit():
    """Newest commit strictly before OLD_CUTOFF (committer date)."""
    cutoff = git_date_cutoff()
    result = run(['git', 'log', '--format=%H %ct %ad', '--date=short', 'HEAD'],
                 cwd=ROOT)
    if result.returncode:
        raise Fail(f'cannot read git history: {result.stderr.strip()[-300:]}')
    for line in result.stdout.splitlines():
        sha, stamp, date = line.split(' ', 2)
        if int(stamp) < cutoff:
            return sha, date
    raise Fail(f'no commit before {OLD_CUTOFF} in this checkout')


class Prereqs:
    """What the rehearsal needs on the build machine (checked, not installed)."""

    NEEDED = ('bwrap', 'nsenter', 'git', 'python3')
    FIX = {
        'bwrap': 'sudo apt update && sudo apt install bubblewrap',
        'nsenter': 'sudo apt update && sudo apt install util-linux',
        'git': 'sudo apt update && sudo apt install git',
        'python3': 'sudo apt update && sudo apt install python3',
        'cargo': 'install the Rust toolchain pinned in rust-toolchain.toml',
        'sync': 'sudo apt update && sudo apt install coreutils',
        'flock': 'sudo apt update && sudo apt install util-linux',
        'timeout': 'sudo apt update && sudo apt install coreutils',
        'df': 'sudo apt update && sudo apt install coreutils',
    }

    def __init__(self):
        self.missing = [name for name in self.NEEDED if not shutil.which(name)]
        cargo_bin = os.environ.get('CARGO', 'cargo')
        if shutil.which(cargo_bin) is None and cargo_bin == 'cargo':
            self.missing.append('cargo')
        self.uid = os.getuid()
        self.user_bus = pathlib.Path(f'/run/user/{self.uid}/bus')

    def check(self):
        if self.missing:
            hints = '; '.join(f'{name} ({self.FIX[name]})' for name in self.missing)
            raise Fail(f'missing on PATH: {hints}')
        if os.geteuid() == 0:
            raise Fail('do not run the rehearsal as root')
        if not self.user_bus.exists():
            raise Skip('no systemd user bus here, so no scoped launch can run')


class Workdir:
    """Scratch for one rehearsal run; builds are reused while the tree matches."""

    def __init__(self, path):
        self.root = pathlib.Path(path)
        self.builds = self.root / 'builds'
        self.boxes = self.root / 'boxes'
        self.stub = self.root / 'stub'
        for folder in (self.builds, self.boxes, self.stub):
            folder.mkdir(parents=True, exist_ok=True)

    def tree_stamp(self):
        result = run(['git', 'rev-parse', 'HEAD'], cwd=ROOT)
        return result.stdout.strip() if result.returncode == 0 else 'unknown'


def test_pin_pair(pins):
    pair = pins.split()
    if len(pair) != 2 or any(not re.fullmatch(r'[1-9][0-9]{0,19}', value)
                             or int(value) >= 2**64 for value in pair):
        raise Fail('test pins must be two nonzero u64 IDs')
    return pair


def patch_test_pins(text, pins=TEST_PINS):
    """Bake test workflow pins into a copy of trust.rs.

    The rehearsal build needs the test ids; accept whatever digits the
    tree carries (the pinned release ids, or the historical zeros).
    """
    repository, owner = test_pin_pair(pins)
    patched, repository_count = re.subn(r'const REPOSITORY_ID: u64 = [\d_]+;',
                                        f'const REPOSITORY_ID: u64 = {repository};', text)
    patched, owner_count = re.subn(r'const OWNER_ID: u64 = [\d_]+;',
                                  f'const OWNER_ID: u64 = {owner};', patched)
    if repository_count != 1 or owner_count != 1 or 'u64 = 0;' in patched:
        raise Fail('cannot set test pins in the copied tree')
    return patched


class Build:
    """Test release package, stub CLI and week-old binary. All cargo runs
    are --offline from the local cache: the rehearsal makes no network
    connection except to its own 127.0.0.1 stub server."""

    def __init__(self, workdir):
        self.work = workdir
        self.dir = workdir.builds
        self.tree = self.dir / 'tree'
        self.dist = self.dir / 'dist'
        self.envelope = self.dir / 'test-envelope.json'
        self.test_key = ''
        self.archive = None
        self.staged = None
        self.version = ''
        self.fake_acp = None
        self.muse_stand_in = None
        self.old_wefton = None
        self.old_sha = ''
        self.glibc_needed = ''

    def fresh(self):
        stamp = self.dir / 'stamp.json'
        if not stamp.is_file():
            return False
        try:
            state = json.loads(stamp.read_text())
        except (OSError, ValueError):
            return False
        if state.get('tree') != self.work.tree_stamp():
            return False
        for key in ('archive', 'staged', 'fake_acp', 'muse_stand_in',
                    'old_wefton', 'envelope'):
            if not pathlib.Path(state.get(key, '')).is_file():
                return False
        # The test envelope lives 60 days; rebuild while it is young.
        if time.time() - pathlib.Path(state['envelope']).stat().st_mtime > 30 * 86_400:
            return False
        self.archive = pathlib.Path(state['archive'])
        self.staged = pathlib.Path(state['staged'])
        self.fake_acp = pathlib.Path(state['fake_acp'])
        self.muse_stand_in = pathlib.Path(state['muse_stand_in'])
        self.old_wefton = pathlib.Path(state['old_wefton'])
        self.envelope = pathlib.Path(state['envelope'])
        self.test_key = state.get('test_key', '')
        self.version = state.get('version', '')
        self.old_sha = state.get('old_sha', '')
        self.glibc_needed = state.get('glibc_needed', '')
        return True

    def save(self):
        (self.dir / 'stamp.json').write_text(json.dumps({
            'tree': self.work.tree_stamp(), 'archive': str(self.archive),
            'staged': str(self.staged),
            'fake_acp': str(self.fake_acp),
            'muse_stand_in': str(self.muse_stand_in),
            'old_wefton': str(self.old_wefton),
            'envelope': str(self.envelope), 'test_key': self.test_key,
            'version': self.version, 'old_sha': self.old_sha,
            'glibc_needed': self.glibc_needed,
        }))

    def copy_tree(self):
        if self.tree.is_dir():
            shutil.rmtree(self.tree)
        ignore = shutil.ignore_patterns('target', '.git', 'fresh-tmp')
        shutil.copytree(ROOT, self.tree, ignore=ignore, symlinks=True)
        # Test pins, mirroring the docs/release-checklist.md release step with values
        # that can never be the real repository or owner id.
        pins = self.tree / 'crates/contracts/src/runtime_list/keyless/trust.rs'
        pins.write_text(patch_test_pins(pins.read_text()))
        # The copy has no .git, so the release build stamps the binary from
        # this archive identity instead of reporting an unknown source
        # (which the packaging would refuse). It names this checkout's own
        # commit, refs and date; the test pins above are the only delta.
        head = run(['git', 'log', '-1', '--format=%H|%ad', '--date=short'],
                   cwd=ROOT)
        if head.returncode:
            raise Fail('cannot read the checkout commit for build-info.txt')
        sha, _, date = head.stdout.strip().partition('|')
        # The middle names a tag or nothing: branch names of this checkout
        # never reach the copied tree.
        tags = run(['git', 'tag', '--points-at', 'HEAD'], cwd=ROOT)
        names = ([line.strip() for line in tags.stdout.splitlines() if line.strip()]
                 if tags.returncode == 0 else [])
        middle = f'tag: {names[0]}' if names else ''
        (self.tree / 'build-info.txt').write_text(f'{sha}|{middle}|{date}\n')

    def example(self, name):
        target = pathlib.Path(os.environ.get('CARGO_TARGET_DIR', ROOT / 'target'))
        path = target / 'debug' / 'examples' / name
        # Always build: a stale binary from before the envelope grew a
        # flag would silently keep the old behavior. Cargo no-ops fresh.
        cargo('build', '--offline', '--locked', '-p', 'wefton-contracts',
              '--example', name, cwd=ROOT)
        if not path.is_file():
            raise Fail(f'example {name} did not build')
        return path

    def stage_muse_stand_in(self):
        self.muse_stand_in = self.dir / 'muse-stand-in'
        self.muse_stand_in.write_bytes(muse_stand_in_bytes())
        self.muse_stand_in.chmod(0o755)

    def make_envelope(self):
        maker = self.example('make_test_release_envelope')
        if self.envelope.exists():
            self.envelope.unlink()
        result = run([maker, self.envelope, '--stand-in',
                      self.muse_stand_in, MUSE_STAND_IN_VERSION])
        if result.returncode or not self.envelope.is_file():
            raise Fail(f'test envelope failed: {result.stderr.strip()[-500:]}')
        for line in result.stdout.splitlines():
            if line.startswith('WEFTON_RELEASE_TEST_KEY='):
                self.test_key = line.split('=', 1)[1]
        if TEST_KEY_ID not in self.test_key:
            raise Fail('test envelope did not yield the test key')
        # The copy is disposable: its tracked envelope yields to the test
        # envelope, so the rehearsal binary embeds and the test packaging
        # verifies the same test list.
        shutil.copy(self.envelope, self.tree / 'assets/runtime-list.envelope.json')

    def release_binary(self):
        match = re.search(r'^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"',
                          (self.tree / 'Cargo.toml').read_text(),
                          re.M | re.S)
        if not match:
            raise Fail('no version in Cargo.toml')
        self.version = match[1]
        env = dict(os.environ)
        root = str(self.tree)
        cargo_home = os.environ.get('CARGO_HOME', str(pathlib.Path.home() / '.cargo'))
        home = str(pathlib.Path.home())
        # Same path scrubbing as scripts/build-release.sh: most specific
        # last, because rustc applies the last matching remap.
        env['RUSTFLAGS'] = (f'--remap-path-prefix={home}=/build '
                            f'--remap-path-prefix={cargo_home}=/cargo '
                            f'--remap-path-prefix={root}=/wefton')
        env['CFLAGS'] = (f'-ffile-prefix-map={home}=/build '
                         f'-ffile-prefix-map={cargo_home}=/cargo '
                         f'-ffile-prefix-map={root}=/wefton')
        env['CXXFLAGS'] = env['CFLAGS']
        env['CARGO_TARGET_DIR'] = str(self.dir / 'release-target')
        target = 'x86_64-unknown-linux-gnu'
        if run([os.environ.get('CARGO', 'cargo'), '--version']).returncode:
            raise Fail('cargo is not runnable')
        build = subprocess.run(
            [os.environ.get('CARGO', 'cargo'), 'build', '--offline', '--locked',
             '--release', '--target', target, '-p', 'wefton', '--features', 'pdf'],
            env=env, cwd=self.tree, capture_output=True, text=True,
            errors='replace', timeout=5400, stdin=subprocess.DEVNULL,
            start_new_session=True)
        if build.returncode:
            raise Fail(f'release build failed: {build.stderr.strip()[-2000:]}')
        binary = self.dir / 'release-target' / target / 'release' / 'wefton'
        if not binary.is_file():
            raise Fail('release build produced no binary')
        check = run([binary, '--version'])
        if self.version not in check.stdout:
            raise Fail(f'version text mismatch: {check.stdout.strip()[-200:]}')
        self.glibc_needed = glibc_version(binary)
        return binary

    def package(self, binary):
        if self.dist.is_dir():
            shutil.rmtree(self.dist)
        # No engine (main-workspace binary) and a test runtime list: the
        # packaging refuses any other name for this combination.
        name = f'wefton-{self.version}-x86_64-unknown-linux-gnu-no-browser-test'
        release = self.dir / name
        if release.is_dir():
            shutil.rmtree(release)
        (release / 'bin').mkdir(parents=True)
        staged = release / 'bin' / 'wefton'
        shutil.copy(binary, staged)
        staged.chmod(0o755)
        if shutil.which('strip'):
            run(['strip', staged])
        env = dict(os.environ, WEFTON_RELEASE_TEST_KEY=self.test_key,
                   WEFTON_RELEASE_TEST_PINS=TEST_PINS)
        result = run(['sh', self.tree / 'scripts/package-release.sh',
                      release, self.dist], env=env, cwd=self.tree, seconds=900)
        if result.returncode:
            raise Fail(f'test packaging failed: {result.stderr.strip()[-2000:]}')
        self.archive = self.dist / f'{name}.tar.gz'
        if not self.archive.is_file():
            raise Fail('packaging produced no archive')
        self.staged = staged

    def stub_cli(self):
        target = pathlib.Path(os.environ.get('CARGO_TARGET_DIR', ROOT / 'target'))
        path = target / 'debug' / 'wefton-fake-acp'
        cargo('build', '--offline', '--locked', '-p', 'wefton',
              '--bin', 'wefton-fake-acp', '--features', 'test-runtime',
              cwd=ROOT)
        if not path.is_file():
            raise Fail('stub CLI did not build')
        self.fake_acp = self.dir / 'wefton-fake-acp'
        shutil.copy(path, self.fake_acp)
        self.fake_acp.chmod(0o755)

    def old_binary(self):
        sha, date = old_commit()
        self.old_sha = sha
        oldsrc = self.dir / 'oldsrc'
        if oldsrc.is_dir():
            shutil.rmtree(oldsrc)
        oldsrc.mkdir(parents=True)
        with open(oldsrc / 'tree.tar', 'wb') as handle:
            direct = subprocess.run(['git', 'archive', sha], cwd=ROOT,
                                    stdout=handle, stderr=subprocess.DEVNULL,
                                    timeout=COMMAND_SECONDS)
            if direct.returncode:
                raise Fail('cannot export the week-old tree')
        with tarfile.open(oldsrc / 'tree.tar') as tar:
            tar.extractall(oldsrc, filter='data')
        (oldsrc / 'tree.tar').unlink()
        env = dict(os.environ, CARGO_TARGET_DIR=str(self.dir / 'old-target'))
        build = subprocess.run(
            [os.environ.get('CARGO', 'cargo'), 'build', '--offline', '--locked',
             '-p', 'wefton'], env=env, cwd=oldsrc, capture_output=True,
            text=True, errors='replace', timeout=5400,
            stdin=subprocess.DEVNULL, start_new_session=True)
        if build.returncode and 'no matching package' in build.stderr:
            # The week-old lockfile names crates the cache no longer
            # holds; resolve the old sources against the local cache.
            build = subprocess.run(
                [os.environ.get('CARGO', 'cargo'), 'build', '--offline',
                 '-p', 'wefton'], env=env, cwd=oldsrc, capture_output=True,
                text=True, errors='replace', timeout=5400,
                stdin=subprocess.DEVNULL, start_new_session=True)
        if build.returncode:
            raise Fail(f'week-old build failed: {build.stderr.strip()[-2000:]}')
        binary = self.dir / 'old-target' / 'debug' / 'wefton'
        if not binary.is_file():
            raise Fail('week-old build produced no binary')
        self.old_wefton = self.dir / 'wefton-old'
        shutil.copy(binary, self.old_wefton)
        self.old_wefton.chmod(0o755)
        return date


def glibc_version(binary):
    if not shutil.which('objdump'):
        return 'unknown (no objdump)'
    result = run(['objdump', '-T', binary])
    versions = re.findall(r'GLIBC_([0-9.]+)', result.stdout)
    if not versions:
        return 'unknown'
    return sorted(set(versions), key=lambda v: [int(p) for p in v.split('.')])[-1]


class StubServer:
    """The local stand-in for every download: release files, stub CLIs.
    Serves 127.0.0.1 on an ephemeral port; every sandbox fetches only here."""

    def __init__(self, root):
        self.root = pathlib.Path(root)
        handler = functools.partial(http.server.SimpleHTTPRequestHandler,
                                    directory=str(self.root))
        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler)
        server.daemon_threads = True

        def quiet(*args, **kwargs):
            pass

        handler.log_message = quiet
        self.server = server
        self.thread = threading.Thread(target=server.serve_forever,
                                       kwargs={'poll_interval': 0.05},
                                       daemon=True)
        self.thread.start()

    @property
    def url(self):
        return f'http://127.0.0.1:{self.server.server_port}'

    def close(self):
        self.server.shutdown()
        self.thread.join(timeout=10)


# Binaries a fresh Ubuntu carries that the walk needs inside the box.
# Anything else (cargo, vendor CLIs, container tools) stays outside.
SYSTEM_BINS = ('sh', 'bash', 'tar', 'gzip', 'python3', 'git', 'bwrap',
               'systemd-run', 'awk', 'find', 'flock', 'grep', 'sed', 'basename',
               'readlink', 'realpath', 'date', 'df', 'cat', 'chmod', 'cp', 'cut',
               'dirname', 'echo', 'env', 'head', 'id', 'install', 'ln', 'ls',
               'mkdir', 'mktemp', 'mv', 'pwd', 'rm', 'rmdir', 'sha256sum',
               'sleep', 'sort', 'sync', 'tail', 'tee', 'test', 'timeout', 'touch', 'tr', 'true',
               'uname', 'uniq', 'wc', 'whoami', 'prlimit')

# The fd hashed here is the fd passed to exec, so a path replacement cannot
# turn the evidence into a statement about a different program.
PINNED_EXEC = '''import hashlib, os, stat, sys
path, expected, *args = sys.argv[1:]
fd = os.open(path, os.O_RDONLY)
st = os.fstat(fd)
if not stat.S_ISREG(st.st_mode) or st.st_size > 512 * 1024 * 1024:
    raise SystemExit("invalid program")
h = hashlib.sha256()
total = 0
while True:
    block = os.read(fd, 1024 * 1024)
    if not block:
        break
    total += len(block)
    if total > 512 * 1024 * 1024:
        raise SystemExit("program too large")
    h.update(block)
digest = h.hexdigest()
if digest != expected:
    raise SystemExit("program hash differs from release archive")
os.set_inheritable(fd, True)
os.write(2, ("WEFTON-REHEARSAL-PROGRAM " + digest + "\\n").encode())
os.execve("/proc/self/fd/" + str(fd), [path, *args], os.environ)
'''
# Binary names that must never enter a box (the review question: does
# the build machine shine through?). Basenames only: a host may keep its
# system tools anywhere (here even under /usr/lib/cargo), and what matters
# is which programs the box sees, not which directory they came from.
DENY_BASENAMES = ('cargo', 'rustc', 'rustup', 'wefton', 'codex', 'muse',
                  'copilot', 'grok', 'pi', 'agy', 'gh', 'docker', 'podman',
                  'node', 'npm', 'deno', 'bun')
DENY_SUBSTRINGS = ('/.cargo/', '/registry/')
# The product's own data dir inside the box. Its basename is `wefton`
# by design (not a build-machine leak), so the deny check lets exactly
# this bind target through; every other `wefton` path still fails.
SHARED_DATA_TARGET = '/home/user/.local/share/wefton'


def ldd_closure(paths):
    """Libraries host binaries need (the binaries themselves stay out:
    the ones under test enter only through the stub server)."""
    found = set()
    for path in paths:
        real = pathlib.Path(path).resolve()
        if not real.is_file():
            raise Fail(f'sandbox needs {path}, not on this machine')
        result = run(['ldd', str(real)])
        for line in result.stdout.splitlines():
            match = re.search(r'=>\s*(\S+)', line)
            candidate = match[1] if match else line.strip().split(' ', 1)[0]
            # Named paths, unresolved: the loader and libraries are asked
            # for exactly these, symlinks included.
            if candidate.startswith('/') and '(' not in candidate:
                found.add(candidate)
            elif candidate.startswith('/') and candidate.endswith(')'):
                found.add(candidate.rsplit(' ', 1)[0])
    return found


def user_bus():
    """The host user-bus socket, or Fail when no user session owns one."""
    bus = f'/run/user/{os.getuid()}/bus'
    if not os.path.exists(bus):
        raise Fail('the build machine has no user bus at '
                   f'{bus}; start a user session first')
    return bus


def user_manager_private():
    """The host user manager's private socket, or Fail without one.

    `systemd-run --user --scope` reaches the manager over this socket;
    the bus alone fails with "Failed to connect to user scope bus via
    local transport", which fails setup.
    """
    private = f'/run/user/{os.getuid()}/systemd/private'
    if not os.path.exists(private):
        raise Fail('the build machine has no user manager socket at '
                   f'{private}; start a user session first')
    return private


def check_denied(paths):
    bad = sorted({p for p in paths
                  if p != SHARED_DATA_TARGET
                  and (pathlib.Path(p).name in DENY_BASENAMES
                       or any(part in p for part in DENY_SUBSTRINGS))})
    if bad:
        raise Fail(f'build machine shines through: {bad[:5]}')


class Box:
    """One empty Linux: empty HOME, minimal system binds, scrubbed env.

    HOME is a fresh empty host directory bound into the box, so state
    survives across the box's commands (a tmpfs would vanish with each
    bwrap call). Boxes that share one host directory share that state.
    The pid namespace stays shared so the host user manager accepts
    systemd scope requests (fresh Ubuntu has systemd; a box cannot run
    its own init without root). The box runs as root inside its user
    namespace, like a container; outside it is still the invoking
    user, and the installer stays HOME-local either way. Everything
    else is unshared; the network namespace is unshared for the
    offline legs.
    """

    def __init__(self, workdir, name, build, stub_url, canary_connect,
                 with_bwrap=True, with_git=True, offline=False,
                 shared_data=None, git_shim=None, home_dir=None,
                 wsl_distro=False, data_limit=None):
        self.data_limit = data_limit
        self.program_sha = getattr(build, 'program_sha', '')
        self.old_program_sha = getattr(build, 'old_program_sha', '')
        self.ledger = getattr(build, 'ledger', None)
        self.holder = None
        self.work = workdir
        self.dir = workdir.boxes / name
        if self.dir.is_dir():
            shutil.rmtree(self.dir)
        self.dir.mkdir(parents=True)
        self.home = '/home/user'
        self.host_home = pathlib.Path(home_dir) if home_dir else self.dir / 'home'
        self.host_home.mkdir(parents=True, exist_ok=True)
        self.shared_data = shared_data
        self.env = {
            # stubs/sysroot first: setup detects bwrap through PATH,
            # and must find the box-owned copy (see stage_sysroot).
            'HOME': self.home,
            'PATH': '/home/user/stubs/sysroot/bin:/usr/bin:/bin',
            'TMPDIR': '/tmp',
            'LANG': 'C.UTF-8', 'LC_ALL': 'C.UTF-8',
            'XDG_RUNTIME_DIR': '/run/user/0',
            'WEFTON_LANG': 'en',
            'WEFTON_CANARY_CONNECT': canary_connect, 'STUB_URL': stub_url,
            # The list refresh reads here, never the real network: the
            # test snapshot is refused by the release key and the floor
            # stays, which is the exercised path.
            'WEFTON_RUNTIME_LIST_URL': f'{stub_url}/runtime-list.json',
        }
        self.argv = self._argv(build, with_bwrap, with_git, offline,
                               shared_data, git_shim, wsl_distro)
        if data_limit:
            self._hold()

    def _hold(self):
        """Keep one box alive so its small data disk outlives a command;
        commands then join its user and mount namespaces."""
        self.holder = subprocess.Popen(
            [*self.argv, '/bin/sh', '-c', 'echo held; exec sleep 100000'],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            stdin=subprocess.DEVNULL, start_new_session=True)
        if self.holder.stdout.readline().strip() != b'held':
            self.close()
            raise Fail('cannot keep a box with its own data disk')
        inner = descendants(self.holder.pid)
        if not inner or inner[0] <= 1:
            self.close()
            raise Fail('cannot find the held box')
        self.inside = inner[0]

    def same_disk(self):
        """Whether the data folder shares the home folder's filesystem."""
        return (os.stat(self.host(SHARED_DATA_TARGET)).st_dev
                == os.stat(self.host_home).st_dev)

    def close(self):
        """End the box this object keeps alive, if any."""
        if self.holder is not None:
            self.holder.kill()
            self.holder.wait()
            self.holder.stdout.close()
            self.holder = None

    def _launch(self, command, extra_env=None):
        """(argv, env) that runs `command` in this box."""
        command = list(map(str, command))
        if self.holder is None:
            argv = [*self.argv]
            for key, value in (extra_env or {}).items():
                argv += ['--setenv', key, value]
            return argv + command, None
        return (['nsenter', '--preserve-credentials', '-U', '-m', '-t',
                 str(self.inside), '--', '/bin/sh', '-c',
                 'cd /home/user && exec "$@"', 'sh', *command],
                {**self.env, **(extra_env or {})})

    def host(self, path):
        """Where a path of the box is, seen from outside; links that the
        product made are followed inside the box."""
        path = pathlib.PurePosixPath(path)
        for _ in range(8):
            found = self._host_path(path)
            if not found.is_symlink():
                return found
            target = pathlib.PurePosixPath(os.readlink(found))
            path = pathlib.PurePosixPath(os.path.normpath(
                target if target.is_absolute() else path.parent / target))
        raise Fail(f'link loop at {path}')

    def _host_path(self, path):
        text = str(path)
        data = SHARED_DATA_TARGET
        if text == data or text.startswith(data + '/'):
            if self.holder is not None:
                return pathlib.Path(f'/proc/{self.inside}/root{text}')
            if self.shared_data is not None:
                return pathlib.Path(self.shared_data) / path.relative_to(data)
        if text == self.home or text.startswith(self.home + '/'):
            return self.host_home / path.relative_to(self.home)
        raise Fail(f'{text} is outside the box home')

    def fill_disk(self):
        """Fill the small data disk to the last block."""
        if self.holder is None:
            raise NotRun('this box has no disk of its own to fill')
        self.run(['python3', '-c', (
            'import os\n'
            f'f = os.open("{SHARED_DATA_TARGET}/.rehearsal-filler", '
            'os.O_WRONLY | os.O_CREAT)\n'
            'try:\n'
            '    while True:\n'
            '        os.write(f, bytes(4096))\n'
            'except OSError:\n'
            '    pass\n')])
        if os.statvfs(self.host(SHARED_DATA_TARGET)).f_bavail:
            raise NotRun('the data disk did not fill up')

    def free_disk(self):
        self.sh(f'rm -f {SHARED_DATA_TARGET}/.rehearsal-filler')
        if not os.statvfs(self.host(SHARED_DATA_TARGET)).f_bavail:
            raise NotRun('the data disk is still full after removing the filler')

    def _argv(self, build, with_bwrap, with_git, offline, shared_data,
              git_shim, wsl_distro):
        bins = [b for b in SYSTEM_BINS
                if (b != 'bwrap' or with_bwrap) and (b != 'git' or with_git)]
        host_bins = []
        for name in bins:
            found = shutil.which(name)
            if found is None:
                raise Fail(f'the build machine lacks {name}; '
                           f'install it ({Prereqs.FIX.get(name, name)})')
            host_bins.append(found)
        # The binaries under test bring their own library closure.
        under_test = [p for p in (build.staged, build.fake_acp,
                                  build.old_wefton) if p is not None]
        files = ldd_closure([*host_bins, *under_test])
        # Root inside the user namespace (still the invoking user
        # outside): setup trusts only root-owned system roots, and an
        # unprivileged namespace maps a single uid, so a non-root box
        # could never satisfy that check.
        args = ['bwrap', '--unshare-user', '--unshare-ipc', '--unshare-uts',
                '--die-with-parent', '--uid', '0', '--gid', '0',
                # bwrap drops all capabilities; the nested sandboxes
                # (canary, community probes) need these back, contained
                # in the user namespace: namespaces, and loopback for a
                # new network namespace. One cap per flag.
                '--cap-add', 'CAP_SYS_ADMIN',
                '--cap-add', 'CAP_NET_ADMIN',
                # A nested sandbox of box root makes its own namespace and
                # maps uid 0 into it, which the kernel allows only with this.
                '--cap-add', 'CAP_SETFCAP']
        if offline:
            args.append('--unshare-net')
        # Top-level symlinks of a merged-/usr Ubuntu, before any bind
        # underneath them; their targets are made as directories first
        # (binds do not create parents through a symlink).
        for link in ('/bin', '/sbin', '/lib', '/lib64'):
            target = os.readlink(link) if os.path.islink(link) else None
            if target is not None:
                args += ['--dir', '/' + target, '--symlink', target, link]
            elif pathlib.Path(link).is_dir():
                args += ['--ro-bind', link, link]
        for path in sorted(files):
            args += ['--ro-bind', path, path]
        # Each system tool is bound at the path it is found: the box sees
        # the same program names a fresh Ubuntu carries (the host's own
        # implementation stands in for GNU where they differ).
        for path in host_bins:
            args += ['--ro-bind', str(pathlib.Path(path).resolve()), path]
        # Whole directories the walk needs.
        stdlib = run(['python3', '-c',
                      'import sysconfig; print(sysconfig.get_path("stdlib"))'])
        if stdlib.returncode:
            raise Fail('cannot locate the python stdlib')
        args += ['--ro-bind', stdlib.stdout.strip(), stdlib.stdout.strip()]
        if with_git and git_shim is None:
            git_exec = run(['git', '--exec-path'])
            if git_exec.returncode:
                raise Fail('cannot locate git-exec-path')
            args += ['--ro-bind', git_exec.stdout.strip().strip(),
                     git_exec.stdout.strip().strip()]
            templates = '/usr/share/git-core/templates'
            if pathlib.Path(templates).is_dir():
                args += ['--ro-bind', templates, templates]
        self._etc()
        args += ['--ro-bind', str(self.dir / 'etc'), '/etc',
                 '--proc', '/proc', '--dev', '/dev',
                 # The systemd scope probe verifies its cgroup limits from
                 # /sys/fs/cgroup; only that subtree is exposed, read-only.
                 '--dir', '/sys',
                 '--ro-bind', '/sys/fs/cgroup', '/sys/fs/cgroup',
                 # The shared /proc's binfmt_misc would pose as a WSL
                 # distro signal; a container is no distro, so mask it.
                 '--tmpfs', '/proc/sys/fs/binfmt_misc',
                 '--tmpfs', '/tmp', '--dir', '/home',
                 '--bind', str(self.host_home), self.home,
                 # The borrowed user bus at the euid-derived path: the
                 # scope probe derives /run/user/<euid> from geteuid.
                 # Only these two sockets enter, never the whole
                 # per-user runtime dir with its other sockets: the bus,
                 # plus the manager's private socket, without which
                 # scope requests fail (the walk showed setup falling
                 # over with only the bus bound).
                 '--dir', '/run/user/0',
                 '--ro-bind', user_bus(), '/run/user/0/bus',
                 '--dir', '/run/user/0/systemd',
                 '--ro-bind', user_manager_private(),
                 '/run/user/0/systemd/private',
                 '--clearenv']
        for key, value in self.env.items():
            args += ['--setenv', key, value]
        if offline:
            stage = self.dir / 'stage'
            stage.mkdir()
            args += ['--ro-bind', str(stage), '/stage']
        if self.data_limit:
            args += ['--dir', '/home/user/.local',
                     '--dir', '/home/user/.local/share',
                     '--size', str(self.data_limit),
                     '--tmpfs', SHARED_DATA_TARGET]
        if shared_data is not None:
            shared = pathlib.Path(shared_data)
            shared.mkdir(parents=True, exist_ok=True)
            args += ['--dir', '/home/user/.local',
                     '--dir', '/home/user/.local/share',
                     '--bind', str(shared), SHARED_DATA_TARGET]
        if git_shim is not None:
            shim = self.dir / 'git-shim'
            shim.write_text(git_shim)
            shim.chmod(0o755)
            args += ['--ro-bind', str(shim), '/usr/bin/git']
        if wsl_distro:
            # The WSL distro signal without systemd: doctor must say
            # what is missing and how to repair it.
            args += ['--dir', '/run', '--dir', '/run/WSL']
        args += ['--chdir', self.home]
        check_denied([a for a in args if a.startswith('/')])
        return args

    def _etc(self):
        etc = self.dir / 'etc'
        etc.mkdir()
        uid, gid = os.getuid(), os.getgid()
        (etc / 'passwd').write_text(
            f'root:x:0:0::/root:/bin/sh\nuser:x:{uid}:{gid}::/home/user:/bin/sh\n')
        (etc / 'group').write_text(f'root:x:0:\nuser:x:{gid}:\n')
        (etc / 'hosts').write_text('127.0.0.1 localhost\n::1 localhost\n')
        (etc / 'resolv.conf').write_text('')
        (etc / 'nsswitch.conf').write_text('hosts: files dns\n')
        (etc / 'os-release').write_text('NAME="Ubuntu"\nVERSION_ID="24.04"\n'
                                        'ID=ubuntu\n')
        (etc / 'gitconfig').write_text('')
        # The public certificate authorities: a fresh Ubuntu ships them, and a turn that
        # has a network is refused without them.
        (etc / 'ssl' / 'certs').mkdir(parents=True)
        try:
            shutil.copyfile('/etc/ssl/certs/ca-certificates.crt',
                            etc / 'ssl' / 'certs' / 'ca-certificates.crt')
        except OSError:
            raise Fail('the build machine has no certificate authorities; '
                       'install ca-certificates')
        # The box is this machine: admissions bind the machine id, and
        # a fresh Ubuntu always has one.
        try:
            machine_id = pathlib.Path('/etc/machine-id').read_text().strip()
        except OSError:
            raise Fail('the build machine has no /etc/machine-id; '
                       'a fresh Ubuntu always ships one')
        if len(machine_id) != 32:
            raise Fail('the build machine has no usable /etc/machine-id')
        (etc / 'machine-id').write_text(machine_id + '\n')

    def _pin_command(self, command):
        name = str(command[0]) if command else ''
        release = name == '/home/user/.local/bin/wefton'
        expected = (self.program_sha if release else self.old_program_sha
                    if name == '/home/user/downloads/wefton-old' else '')
        if (release or name == '/home/user/downloads/wefton-old') and not expected:
            raise Fail('program hash is unavailable')
        if expected:
            command = ['python3', '-c', PINNED_EXEC, command[0],
                       expected, *command[1:]]
        return command, expected, release

    def run(self, command, seconds=COMMAND_SECONDS, extra_env=None):
        """Run argv inside the box; Fail only on timeout."""
        command, expected, release = self._pin_command(command)
        argv, env = self._launch(command, extra_env)
        try:
            result = subprocess.run(argv, capture_output=True, text=True,
                                    errors='replace', timeout=seconds,
                                    stdin=subprocess.DEVNULL, env=env,
                                    start_new_session=True)
            marker = f'WEFTON-REHEARSAL-PROGRAM {expected}\n'
            if expected and result.stderr.startswith(marker):
                result.stderr = result.stderr[len(marker):]
                if self.ledger is not None:
                    self.ledger.program_ran(expected, release=release)
            return result
        except subprocess.TimeoutExpired:
            raise Fail(f'no answer within {seconds} s in the box: {command}')

    def sh(self, script, **kwargs):
        return self.run(['/bin/sh', '-c', script], **kwargs)

    def popen(self, command):
        """Start argv in the box without waiting, for a fault. Its output
        is dropped, so nothing blocks on a pipe."""
        command, _, _ = self._pin_command(command)
        argv, env = self._launch(command)
        return subprocess.Popen(argv, env=env, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL,
                                stdin=subprocess.DEVNULL,
                                start_new_session=True)

    def run_pty(self, command, answers, seconds=120):
        """Run argv under a pty, answering prompts; returns (rc, output)."""
        import pty
        import select

        pending = list(answers)
        output = b''

        def read_all(fd, deadline):
            nonlocal output
            while time.monotonic() < deadline:
                ready, _, _ = select.select([fd], [], [], 1.0)
                if not ready:
                    continue
                try:
                    chunk = os.read(fd, 4096)
                except OSError:
                    break
                if not chunk:
                    break
                output += chunk
                while pending and pending[0][0] in output.decode('utf-8', 'replace'):
                    _, reply = pending.pop(0)
                    os.write(fd, reply.encode() + b'\n')

        command, expected, release = self._pin_command(command)
        argv, env = self._launch(command)
        pid, fd = pty.fork()
        if pid == 0:
            os.execvpe(argv[0], argv, env or os.environ)
        try:
            read_all(fd, time.monotonic() + seconds)
            end = time.monotonic() + 10
            while True:
                done, status = os.waitpid(pid, os.WNOHANG)
                if done:
                    break
                if time.monotonic() > end:
                    os.kill(pid, signal.SIGKILL)
                    _, status = os.waitpid(pid, 0)
                    break
                time.sleep(0.05)
        finally:
            try:
                os.close(fd)
            except OSError:
                pass
        rc = os.waitstatus_to_exitcode(status)
        answer = output.decode('utf-8', 'replace')
        marker = f'WEFTON-REHEARSAL-PROGRAM {expected}\r\n'
        if expected and answer.startswith(marker):
            answer = answer[len(marker):]
            if self.ledger is not None:
                self.ledger.program_ran(expected, release=release)
        return rc, answer

    def fetch(self, name):
        """Fetch a stub-server file into ~/downloads; returns its base name."""
        script = ('mkdir -p downloads && cd downloads && '
                  f'python3 -c "import urllib.request; '
                  f'urllib.request.urlretrieve('
                  f"'$STUB_URL/{name}', '{name}')\" && test -s {name}")
        result = self.sh(script)
        if result.returncode:
            raise Fail(f'cannot fetch {name} from the stub server: '
                       f'{result.stderr.strip()[-300:]}')
        return name


STUB_RUNTIME = 'unverified.rehearsal'
STUB_ACTOR = 'human:rehearsal'
# The test tree's stand-in agent, in the scenario that writes and commits
# the word it is given (see wefton_fake_acp.rs).
STUB_SCENARIO = 'writes_change'
# Reserve a synthetic version for the rehearsal, away from shipped releases.
MUSE_STAND_IN_VERSION = '99.0.0-R0.1'
MUSE_STAND_IN_LINE = f"Muse Code {MUSE_STAND_IN_VERSION.split('-')[0]} ({MUSE_STAND_IN_VERSION})"


def muse_stand_in_bytes():
    """The vendor stand-in program, taken from the test tree, not written.

    crates/wefton/tests/it/linux_prod_path/rehearsal_vendor.py answers a
    whole turn in the meta.muse one-shot protocol; the same substitution
    the linux_prod_path rehearsal applies (recorded muse frames plus the
    version line) stages it here. Returns executable bytes.
    """
    vendor = (ROOT / 'crates/wefton/tests/it/linux_prod_path'
              / 'rehearsal_vendor.py').read_text()
    capture = (ROOT / 'crates/transports/tests/it/fixtures/rt24'
               / 'muse_tool_turn_capture.jsonl').read_text()
    frames = [line for line in capture.splitlines() if line.startswith('{')]
    if not frames:
        raise Fail('the recorded muse turn has no frames')
    if vendor.count('MUSE_FRAMES') != 1 or vendor.count('VERSION_LINE') != 1:
        raise Fail('the test tree stand-in no longer has its two markers')
    program = vendor.replace(
        'MUSE_FRAMES',
        '[json.loads(l) for l in r"""\n' + '\n'.join(frames)
        + '\n""".split("\\n") if l]')
    return program.replace(
        'VERSION_LINE', '"%s"' % MUSE_STAND_IN_LINE).encode()


def stub_manifest():
    """The stand-in vendor CLI's manifest (owned by the rehearsal)."""
    return {
        'schema': 1, 'id': STUB_RUNTIME, 'tier': 'community',
        'display_name': 'Rehearsal stub', 'vendor': 'Rehearsal',
        'legacy_ids': ['rehearsal'], 'agent_names': ['fake-acp'],
        'launch': {
            'command': 'wefton-fake-acp', 'args': [STUB_SCENARIO], 'env': {},
            'secret_env': [], 'pinned_files': ['demo.bundle'],
            'version': {'args': ['--version'], 'pattern': r'(\d+\.\d+\.\d+)',
                        'supported': '>=0.1.0'},
            'acp_protocol_versions': [1], 'protocol_id': None,
        },
        'login': {
            'linux': {'mode': 'in_place', 'dir': '~/.rehearsal', 'env': {}},
            'windows': {'mode': 'in_place', 'dir': '~/.rehearsal', 'env': {}},
            'check': {'kind': 'file_exists', 'command': 'signed-in',
                      'args': []},
            'hint': 'Run the stub login.',
        },
        'session': {'second_prompt': 'queue', 'steer': 'none',
                    'resume': 'server'},
        'models': {'kind': 'set_config_option', 'key': 'model'},
        'effort': {'apply': {'kind': 'set_config_option',
                             'key': 'reasoning_effort'},
                   'levels': ['low', 'medium', 'high']},
        'usage': {'turn': [], 'quota': []},
        'isolation': {'mode': 'inherited'},
        'instructions': 'rehearsal stub',
        'capabilities': {'mcp': 'none', 'resume': True},
        'limits': {'allow_network': False, 'allow_host_exec': False},
        'terms': None, 'verified': None,
    }


def stage_sysroot(box, strict):
    """Copy bwrap where the box owns it.

    The box maps a single uid, so host-root files show as nobody
    (65534) inside; the turn's outer probe only trusts a root-owned
    bwrap, which a real machine always has. A copy under stubs/ is
    owned by box root instead, and setup detects it through PATH
    (first entry, dead when absent). Lenient for the no-bwrap
    preflight, which has nothing to copy.
    """
    script = ('mkdir -p stubs/sysroot/bin && cp /usr/bin/bwrap '
              'stubs/sysroot/bin/bwrap')
    if not strict:
        script += ' 2>/dev/null || true'
    if box.sh(script).returncode:
        raise Fail('cannot stage a box-owned bwrap copy')


def last_json(text):
    """The last top-level JSON object in command output."""
    decoder = json.JSONDecoder()
    found = None
    index = text.find('{')
    while index != -1:
        try:
            value, end = decoder.raw_decode(text, index)
        except ValueError:
            index = text.find('{', index + 1)
            continue
        found = value
        index = text.find('{', end)
    if not isinstance(found, dict):
        raise Fail(f'no JSON in: {text.strip()[-300:]}')
    return found


def file_sha(path):
    try:
        digest = hashlib.sha256()
        total = 0
        with pathlib.Path(path).open('rb') as source:
            for block in iter(lambda: source.read(1024 * 1024), b''):
                total += len(block)
                if total > 512 * 1024 * 1024:
                    return ''
                digest.update(block)
        return digest.hexdigest()
    except OSError:
        return ''


@contextlib.contextmanager
def database_copy(database):
    """A connection to a private copy of the database and its journal, so
    reading it never touches a file of the product."""
    database = pathlib.Path(database)
    with tempfile.TemporaryDirectory() as folder:
        for suffix in ('', '-wal'):
            source = database.with_name(database.name + suffix)
            if source.is_file():
                shutil.copyfile(source, pathlib.Path(folder) / ('copy.db' + suffix))
        connection = sqlite3.connect(str(pathlib.Path(folder) / 'copy.db'))
        try:
            yield connection
        finally:
            connection.close()


class Store:
    """What the product left on disk, read from outside the box."""

    def __init__(self, box):
        self.box = box

    def path(self, relative):
        return self.box.host(f'{SHARED_DATA_TARGET}/{relative}')

    def json(self, relative):
        try:
            return json.loads(self.path(relative).read_text('utf-8'))
        except (OSError, ValueError) as error:
            raise Fail(f'{relative} is not there on disk: {error}')

    def records(self, collection, project=None):
        relative = f'projects/{project}/wefton.db' if project else 'wefton.db'
        database = self.path(relative)
        if not database.is_file():
            return {}
        try:
            with database_copy(database) as connection:
                rows = connection.execute(
                    'select id, body from records where collection = ?',
                    (collection,)).fetchall()
        except sqlite3.Error as error:
            raise Fail(f'{relative} cannot be read: {error}')
        return {ident: json.loads(body) for ident, body in rows}


class Walk:
    """The steps of the walk in one box.

    Each step runs what a person runs and then proves its own effect on
    disk; a step that proves nothing raises.
    """

    ORDER = ('install', 'setup', 'add_runtime', 'sign_in', 'project', 'task',
             'agents', 'assign', 'turn', 'report', 'status', 'uninstall')
    NEEDS = {
        'install': (), 'setup': ('install',), 'add_runtime': ('setup',),
        'sign_in': ('add_runtime',), 'project': ('sign_in',),
        'task': ('project',), 'agents': ('project',),
        'assign': ('task', 'agents'), 'turn': ('assign',),
        'report': ('turn',), 'status': ('project',), 'uninstall': ('install',),
    }

    def __init__(self, box, build):
        self.box = box
        self.build = build
        self.wefton = '/home/user/.local/bin/wefton'
        self.data = SHARED_DATA_TARGET
        self.repo = '/home/user/work/repo'
        self.word = 'rehearsal-word-' + secrets.token_hex(8)
        self.timings = []
        self.fault = None
        self.project_id = ''
        self.task_id = ''
        self.leader = ''
        self.worker = ''
        self.main_oid = ''

    @property
    def store(self):
        return Store(self.box)

    def argv(self, args):
        return [self.wefton, *args, '--data-dir', self.data]

    def cmd(self, args, kind='wefton', seconds=COMMAND_SECONDS):
        if self.fault is not None and self.fault.wants(args):
            return self.fault.run(self, args)
        started = time.monotonic()
        result = self.box.run(self.argv(args), seconds=seconds)
        self.timings.append(('wefton ' + ' '.join(args),
                             time.monotonic() - started, kind))
        return result

    def check(self, args, kind='wefton'):
        result = self.cmd(args, kind=kind)
        if result.returncode:
            raise Fail(f'{" ".join(args[:3])} failed: '
                       f'{(result.stderr or result.stdout).strip()[-800:]}')
        return result

    def sh(self, script):
        result = self.box.sh(script)
        if result.returncode:
            raise Fail(f'{script.splitlines()[0][:80]}: '
                       f'{(result.stderr or result.stdout).strip()[-400:]}')
        return result.stdout

    # -- install (README, word for word) --------------------------------

    def install(self):
        archive = self.box.fetch(self.build.archive.name)
        self.box.fetch('SHA256SUMS')
        self.box.fetch('install.sh')
        if 'OK' not in self.sh('cd downloads && '
                               'sha256sum --ignore-missing -c SHA256SUMS'):
            raise Fail('checksum check printed no OK')
        self.sh(f'cd downloads && sh install.sh --archive {archive} '
                '--sums SHA256SUMS')
        self.prove_installed()
        result = self.box.run([self.wefton, '--version'])
        if result.returncode or self.build.version not in result.stdout:
            raise Fail(f'installed --version wrong: {result.stdout.strip()[-200:]}')

    def prove_installed(self):
        if file_sha(self.box.host(self.wefton)) != self.build.program_sha:
            raise Fail(f'{self.wefton} on disk is not the package\'s program')

    # -- setup by an agent (JSON) ---------------------------------------

    def stage_answers(self, extra=None):
        # Answers enter the box through a file the box itself writes.
        answers = {'useDefaults': True}
        answers.update(extra or {})
        self.sh('mkdir -p ~/.config && cat > ~/.config/answers.json '
                "<<'EOF'\n" + json.dumps(answers) + '\nEOF')

    def setup_run(self, args):
        # A pre-existing loose data dir is repaired with the doctor's own
        # fix, once, then setup runs again.
        result = self.cmd(['setup', *args], kind='setup')
        try:
            report = last_json(result.stdout)
        except Fail:
            return result
        faults = report.get('platform_faults', [])
        named_fix = 'Run `chmod 700 <data dir>` and rerun `wefton setup`.'
        if any(isinstance(item, dict) and item.get('code') == 'data_dir_mode'
               and isinstance(item.get('fix'), dict)
               and item['fix'].get('en') == named_fix for item in faults):
            self.sh(f'chmod 700 {self.data}')
            result = self.cmd(['setup', *args], kind='setup')
        return result

    def stage_setup(self):
        # The sysroot copy goes down first so setup authorizes it.
        stage_sysroot(self.box, strict=False)
        self.stage_answers()

    def setup(self, staged=False):
        # Partial setup: the data dir and sandbox complete; sign-in
        # waits for a runtime, which the community steps add next.
        if not staged:
            self.stage_setup()
        result = self.setup_run(['--defaults', '--no-project', '--machine',
                                 '--answers-file',
                                 '/home/user/.config/answers.json',
                                 '--confirm', '--json'])
        report = last_json(result.stdout)
        states = {entry.get('step'): entry.get('ok')
                  for entry in report.get('steps', [])}
        if result.returncode == 0 or report.get('ok') is not False:
            raise Fail('runtime-less setup unexpectedly passed: '
                       f'{result.stdout.strip()[-300:]}')
        if states.get('data_dir') is not True or \
                states.get('sandbox') is not True:
            raise Fail(f'partial setup lost a step: '
                       f'{result.stdout.strip()[-500:]}')
        self.prove_setup()
        return report

    def prove_setup(self):
        if not self.store.json('sandbox.json').get('backend'):
            raise Fail('sandbox.json names no backend')
        self.store.json('sandbox/authority.json')
        if not self.store.records('effect-authorization'):
            raise Fail('setup left no authorization record')

    # -- stand-in runtime ------------------------------------------------

    def add_runtime(self):
        self.box.fetch('wefton-fake-acp')
        self.box.fetch('demo.bundle')
        self.sh('mkdir -p stubs import && mv downloads/wefton-fake-acp '
                'downloads/demo.bundle stubs/ && chmod +x stubs/wefton-fake-acp '
                '&& printf \'stand-in sign-in\' > import/signed-in')
        digest = (self.sh('sha256sum stubs/wefton-fake-acp').split() or [''])[0]
        self.sh('cat > stubs/manifest.json <<\'EOF\'\n'
                + json.dumps(stub_manifest()) + '\nEOF')
        self.check(['runtime', 'community', 'add', '--manifest',
                    '/home/user/stubs/manifest.json', '--runtime-binary',
                    '/home/user/stubs/wefton-fake-acp', '--pin-sha256',
                    digest, '--accept-unverified', '--actor', STUB_ACTOR],
                   kind='setup')
        self.check(['runtime', 'community', 'login', '--runtime',
                    STUB_RUNTIME, '--actor', STUB_ACTOR,
                    '--import', '/home/user/import'], kind='setup')
        self.prove_runtime()

    def prove_runtime(self):
        registry = self.store.json('runtimes/registry.json')
        states = {row.get('id'): row.get('state')
                  for row in registry.get('runtimes', [])}
        if states.get(STUB_RUNTIME) != 'READY':
            raise Fail(f'the stand-in is not READY in the registry: {states}')
        if not self.store.path(
                f'logins/community/{STUB_RUNTIME}/signed-in').is_file():
            raise Fail('the sign-in file was not imported')

    def sign_in(self):
        # Full setup once the community runtime is signed in: setup
        # offers it from the registry and verifies the login file.
        self.stage_answers({'loginRuntimes': [STUB_RUNTIME],
                            'environmentReady': True})
        volume = f'{self.data}/logins/community/{STUB_RUNTIME}'
        not_before = str(int(time.time()) - 600)
        result = self.setup_run(['--defaults', '--no-project', '--machine',
                                 '--runtime', STUB_RUNTIME,
                                 '--login-volume', volume,
                                 '--login-file', 'signed-in',
                                 '--login-not-before', not_before,
                                 '--answers-file',
                                 '/home/user/.config/answers.json',
                                 '--confirm', '--json'])
        if result.returncode:
            raise Fail('setup finish failed: '
                       f'{(result.stderr or result.stdout).strip()[-800:]}')
        report = last_json(result.stdout)
        if report.get('ok') is not True:
            raise Fail(f'setup not ok: {result.stdout.strip()[-500:]}')
        self.prove_signed_in()
        return report

    def prove_signed_in(self):
        self.store.json('context.json')
        if 'policy' not in self.store.records('model-policy'):
            raise Fail('the finished setup left no model policy')

    # -- first project, first task ---------------------------------------

    def project(self):
        self.main_oid = self.sh(
            'mkdir -p work && cd work && git init -q repo && cd repo && '
            'git -c user.name=rehearsal -c user.email=r@invalid '
            '-c commit.gpgsign=false -c init.defaultBranch=main '
            'commit -q --allow-empty -m init && '
            'git branch -M main && git rev-parse HEAD').strip().split('\n')[-1]
        result = self.check(['project', 'open', '--name', 'first',
                             '--repo', self.repo, '--actor', STUB_ACTOR],
                            kind='setup')
        self.project_id = str(last_json(result.stdout).get('id', ''))
        self.prove_project()

    def prove_project(self):
        row = self.store.records('projects').get(self.project_id)
        if not row or row.get('name') != 'first' or row.get('repo') != self.repo:
            raise Fail(f'no project record for {self.project_id!r}')

    def task_record(self):
        row = self.store.records('tasks', self.project_id).get(self.task_id)
        if not row:
            raise Fail(f'no task record for {self.task_id!r}')
        return row

    def task(self):
        brief = self.check(['task', 'create', '--example'], kind='setup').stdout
        if 'goal:' not in brief:
            raise Fail('task create --example printed no template')
        # The word goes into the brief at creation: `agent ask` hands the
        # stored brief over as `wefton guide` tells a person to, and an
        # override that differs from it is refused (task_brief_conflict).
        brief += (f'\nDo this: add a line that says hello {self.word} '
                  'to README.md\n')
        self.sh('mkdir -p work && cat > work/brief.md <<\'EOF\'\n'
                + brief + '\nEOF')
        result = self.check(['task', 'create', '--brief-file',
                             '/home/user/work/brief.md', '--project',
                             self.project_id, '--actor', STUB_ACTOR,
                             '--json'], kind='setup')
        self.task_id = str(last_json(result.stdout).get('taskId', ''))
        self.task_record()

    def agents(self):
        # The first spawn sends from the leader seat, so a leader comes
        # first and takes the lead itself; then the worker. A community
        # stand-in cannot be the gating reviewer, so none is spawned.
        # No --task-text: `wefton guide` tells a person to omit it so no
        # duplicate task is made; the ask below hands over the brief.
        for name, role, attr in (('leader1', 'leader', 'leader'),
                                 ('worker1', 'worker', 'worker')):
            result = self.check(
                ['agent', 'spawn', '--name', name, '--task-title', 'say hello',
                 '--project', self.project_id, '--actor', STUB_ACTOR,
                 '--role', role, '--runtime', STUB_RUNTIME], kind='setup')
            spawned = last_json(result.stdout)
            setattr(self, attr,
                    str(spawned.get('id') or spawned.get('agentId', '')))
        self.prove_agents()

    def prove_agents(self):
        rows = self.store.records('agents', self.project_id)
        for ident, name in ((self.leader, 'leader1'), (self.worker, 'worker1')):
            if (rows.get(ident) or {}).get('name') != name:
                raise Fail(f'no agent record for {name}')

    def assign(self):
        # Ownership transfer: the leader asks the worker about the
        # created task, which assigns it. The stored brief carries the
        # word the turn must write; only the product carries it to the
        # stand-in. No --task-text: an override that differs from the
        # stored brief is refused (task_brief_conflict).
        self.check(['agent', 'ask', '--project', self.project_id,
                    '--actor', STUB_ACTOR, '--agent', self.worker,
                    '--from', self.leader, '--task', self.task_id],
                   kind='setup')
        self.prove_assigned()

    def prove_assigned(self):
        row = self.task_record()
        if row.get('assignee') != self.worker:
            raise Fail('the task is not assigned to the worker')
        # The ask hands the stored brief over by reference (no --task-text,
        # as `wefton guide` tells a person to): the word must be in the
        # brief the turn will read, not in a message copy.
        brief = row.get('brief') or row.get('description') or ''
        if self.word not in brief:
            raise Fail('the stored brief carries no word for the turn')

    # -- the turn ----------------------------------------------------------

    def worktree(self):
        return f'{self.data}/worktrees/{self.project_id}/worker1'

    def stand_in_said(self):
        replies = self.store.records('settled-replies', self.project_id)
        return '; '.join(str(row.get('reply', ''))[:300]
                         for row in replies.values()) or 'nothing'

    def turn(self):
        # One turn per queued message: the spawn queued no task text, the
        # ask carries the stored brief with the word.
        for _ in range(3):
            self.run_turn_until_free()
            if self.word_in_worktree():
                break
        self.prove_turn()

    def run_turn_until_free(self):
        # Every spawn and session ensures a daemon runner for the project
        # and it lingers, so a session run can lose the agent lock to a
        # turn that is already running elsewhere: that only means the
        # walk waits for the word (its work done) instead of failing. A
        # retry after a kill can find the queue empty because the killed
        # run had already finished the work: the word in the worktree is
        # the proof either way. Bounded: a stuck lock still fails the leg.
        deadline = time.monotonic() + 180
        while True:
            if self.word_in_worktree():
                return
            try:
                self.check(['session', 'run', '--agent', self.worker,
                            '--project', self.project_id,
                            '--actor', STUB_ACTOR,
                            '--write', '--once'], kind='vendor')
                return
            except Fail as failed:
                if 'agent_busy' in str(failed) \
                        and time.monotonic() < deadline:
                    time.sleep(5)
                    continue
                if 'session_message_unavailable' in str(failed) \
                        and self.word_in_worktree():
                    return
                raise

    def word_in_worktree(self):
        try:
            text = self.box.host(f'{self.worktree()}/README.md').read_text('utf-8')
        except OSError:
            return False
        return self.word in text

    def prove_turn(self):
        if not self.word_in_worktree():
            raise Fail('no turn wrote the word into the worktree; the '
                       f'stand-in said: {self.stand_in_said()}')
        self.committed_change()

    # -- report ---------------------------------------------------------------

    def committed_change(self):
        """The worktree's head commit, when it holds the word."""
        result = self.box.sh(f'git -C {self.worktree()} rev-parse HEAD && '
                             f'git -C {self.worktree()} show HEAD:README.md')
        if result.returncode or self.word not in result.stdout:
            raise Fail('the turn left no commit with the word; the stand-in '
                       f'said: {self.stand_in_said()}')
        return result.stdout.split()[0]

    def report(self):
        # Only the assignee may report. The report carries the ownerEpoch
        # of the assignment (a missing key means 0).
        change = self.committed_change()
        epoch = self.task_record().get('ownerEpoch', 0) or 0
        self.check(['task', 'report', self.task_id,
                    '--actor', f'agent:{self.worker}',
                    '--summary',
                    f'COMPLETE added hello to README.md; tip={change}',
                    '--artifact', change, '--owner-epoch', str(epoch)])
        self.prove_report()

    def prove_report(self):
        change = self.committed_change()
        row = self.task_record()
        if row.get('state') != 'REPORTED' or \
                change not in json.dumps(row.get('reportedArtifacts')):
            raise Fail(f'the task record does not hold the report of {change[:12]}'
                       f' (state {row.get("state")})')

    # -- green, then gone ---------------------------------------------------

    def status(self):
        result = self.check(['status', '--json'])
        status = last_json(result.stdout)
        if status.get('ready') is not True:
            raise Fail(f'status not ready: {result.stdout.strip()[-500:]}')
        known = set(self.store.records('projects'))
        shown = set(status.get('mods') or {})
        if not known or self.project_id not in known or shown != known:
            raise Fail(f'status shows projects {sorted(shown)}, disk holds '
                       f'{sorted(known)}')
        result = self.cmd(['doctor'])
        if result.returncode:
            raise Fail(f'doctor exit {result.returncode}: '
                       f'{(result.stderr or result.stdout).strip()[-500:]}')
        doctor = last_json(result.stdout)
        if doctor.get('platform_faults'):
            raise Fail(f'doctor faults: {doctor["platform_faults"]}')
        if doctor.get('human_steps'):
            raise Fail(f'doctor steps: {doctor["human_steps"]}')
        if doctor.get('ready') is not True:
            raise Fail(f'doctor not ready: {result.stdout.strip()[-500:]}')

    def stop_runner(self):
        # Every spawn and session ensures a daemon runner for the
        # project, and it lingers; `runner stop` is the product's way to
        # end it, and is idempotent when none runs.
        if not self.project_id:
            return
        self.check(['runner', 'stop', '--project', self.project_id,
                    '--actor', STUB_ACTOR])

    def stop_runner_quiet(self):
        # Cleanup for finally: a stop that fails here must not mask
        # the failure being handled (uninstall stops strictly).
        try:
            self.stop_runner()
        except Exception:  # noqa: BLE001 - cleanup only
            pass

    def uninstall(self):
        program = self.box.host(self.wefton)
        data = self.box.host(self.data)
        if not program.is_file() or not data.is_dir():
            raise Fail('there is nothing installed to uninstall')
        self.stop_runner()
        before = self.uninstall_inventory(data)
        result = self.check(['uninstall', '--json'])
        if self.uninstall_inventory(data) != before:
            raise Fail('uninstall preview changed the data folder')
        plan = last_json(result.stdout)
        if plan.get('applied'):
            raise Fail('dry-run uninstall applied changes')
        plan_id = plan.get('planId', '')
        if not plan_id:
            raise Fail(f'uninstall printed no plan: {result.stdout.strip()[-300:]}')
        named = {entry['path'] for entry in plan.get('leftOver', [])}
        named |= set(plan.get('kept', []))
        result = self.check(['uninstall', '--yes', '--plan', plan_id, '--json'])
        applied = last_json(result.stdout)
        if applied.get('applied') is not True or applied.get('failed'):
            raise Fail(f'uninstall incomplete: {result.stdout.strip()[-500:]}')
        if self.uninstall_inventory(data) != before:
            raise Fail('uninstall changed the data folder')
        self.prove_uninstalled(plan, named)

    @staticmethod
    def uninstall_inventory(data):
        """Inspect the private fixture before and after, including empty folders."""
        if not (data / 'installed').is_file():
            raise Fail('missing install record')
        st = data.lstat()
        found = {str(data): (st.st_ino, st.st_mode, st.st_size, st.st_mtime_ns, st.st_ctime_ns)}
        pending = [data]
        while pending:
            folder = pending.pop()
            with os.scandir(folder) as entries:
                for entry in entries:
                    if len(found) >= 200_000:
                        raise NotRun('data inventory exceeded the verification limit')
                    st = entry.stat(follow_symlinks=False)
                    found[entry.path] = (st.st_ino, st.st_mode, st.st_size, st.st_mtime_ns, st.st_ctime_ns)
                    if entry.is_dir(follow_symlinks=False):
                        pending.append(entry.path)
        return found

    def prove_uninstalled(self, plan, named):
        if self.box.host(self.wefton).exists():
            raise Fail('uninstall left the program')
        # Every path the plan said it would remove must be gone, and
        # anything else wefton made must be named as left over or kept.
        # The walk's own user files (downloads, stubs, work, import,
        # .config) stay: files the user put there are not wefton's to remove.
        for item in plan.get('remove', []):
            path = item.get('path', '')
            quoted = shlex.quote(path)
            if path and self.box.sh(f'test ! -e {quoted} && test ! -L {quoted}').returncode:
                raise Fail(f'uninstall did not remove {path}')
        listing = self.sh('cd /home/user && find . -mindepth 1 '
                          '-path "./.local/share/wefton" -prune -o '
                          '-path "./.local/state/wefton" -prune -o '
                          '-not -path "./downloads*" -not -path "./stubs*" '
                          '-not -path "./work*" -not -path "./import*" '
                          '-not -path "./.config*" '
                          '-not -path "./.local" -not -path "./.local/bin" '
                          '-not -path "./.local/share" -not -path "./.local/state" '
                          '-print0 -quit')
        if len(listing.encode('utf-8')) > 1_000_000:
            raise NotRun('home listing exceeded the verification limit / '
                         '家目錄清單超過驗證上限。')
        if not listing:
            return
        if not listing.startswith('./') or not listing.endswith('\0'):
            raise NotRun('home listing could not be read / 無法讀取家目錄清單。')
        full = str(pathlib.PurePosixPath('/home/user') / listing[2:-1])
        if any(full == mark or full.startswith(mark.rstrip('/') + '/') for mark in named):
            raise NotRun('unverified named leftovers remain; inspect their ownership '
                         f'before claiming uninstall is complete: {full} / '
                         '仍有未獨立驗證的保留項目；宣稱解除安裝完成前，請檢查其所有權。')
        raise Fail(f'uninstall left unnamed files: {full}')

    # -- driving -----------------------------------------------------------

    def upto(self, last, first='install'):
        """Run the steps a leg needs before (or after) its own."""
        for name in self.ORDER[self.ORDER.index(first):
                               self.ORDER.index(last) + 1]:
            getattr(self, name)()

    def before(self, step):
        """The steps before `step`; a failure there means nothing was seen."""
        for name in self.ORDER[:self.ORDER.index(step)]:
            try:
                getattr(self, name)()
            except Fail as wrong:
                raise NotRun(f'stopped before the fault, at {name}: {wrong}')


# -- faults ----------------------------------------------------------------

def tree_state(folder):
    """Names, sizes and write times under a folder."""
    found = []
    for root, _, files in os.walk(folder):
        for name in files:
            try:
                info = os.lstat(os.path.join(root, name))
            except OSError:
                continue
            found.append((root, name, info.st_size, info.st_mtime_ns))
    return sorted(found)


def descendants(pid):
    queue, found = [pid], []
    while queue:
        parent = queue.pop()
        try:
            text = pathlib.Path(
                f'/proc/{parent}/task/{parent}/children').read_text()
        except OSError:
            continue
        for child in map(int, text.split()):
            found.append(child)
            queue.append(child)
    return found


def process_state(pid):
    try:
        text = pathlib.Path(f'/proc/{pid}/stat').read_text()
    except OSError:
        return ''
    return text.rsplit(')', 1)[1].split()[0]


def program_pid(root, argv0):
    """The process below `root` that runs exactly this program, or None."""
    for pid in descendants(root):
        try:
            words = pathlib.Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0')
        except OSError:
            continue
        if words and words[0] == argv0.encode():
            return pid
    return None


def kill_midway(proc, argv0, folder, before, seconds=COMMAND_SECONDS):
    """kill -9 the program while it is provably in the middle of a write.

    `proc` is a process this run started. The program below it is stopped
    the first time `folder` differs from `before`; only when it is then
    seen stopped and has not finished is it killed
    and seen dead. Returns False when it finished first. Only that one
    process, found below our own and held by a pidfd, is ever signalled.
    """
    deadline = time.monotonic() + seconds
    handle = pid = None
    try:
        while proc.poll() is None and time.monotonic() < deadline:
            if handle is None:
                pid = program_pid(proc.pid, argv0)
                if pid is None or pid <= 1 or pid == os.getpid():
                    continue
                try:
                    handle = os.pidfd_open(pid)
                except OSError:
                    continue
                if program_pid(proc.pid, argv0) != pid:
                    os.close(handle)
                    handle = None
                    continue
            if tree_state(folder) == before:
                continue
            signal.pidfd_send_signal(handle, signal.SIGSTOP)
            while (time.monotonic() < deadline and
                   process_state(pid) not in ('T', 't', 'Z', 'X', '')):
                time.sleep(0.001)
            if process_state(pid) not in ('T', 't'):
                signal.pidfd_send_signal(handle, signal.SIGCONT)
                return False
            signal.pidfd_send_signal(handle, signal.SIGKILL)
            if not select.select([handle], [], [], max(0, min(30, deadline - time.monotonic())))[0]:
                return False
            return True
        return False
    except ProcessLookupError:
        return False
    finally:
        if handle is not None:
            os.close(handle)


class KillFault:
    """Kill the first run of one command midway, then run it again."""

    def __init__(self, *command):
        self.command = list(command)
        self.proven = False
        self.fired = False

    def wants(self, args):
        return not self.fired and args[:len(self.command)] == self.command

    def run(self, walk, args):
        self.fired = True
        folder = walk.box.host(walk.data)
        before = tree_state(folder)
        proc = walk.box.popen(walk.argv(args))
        try:
            self.proven = kill_midway(proc, walk.wefton, folder, before)
        finally:
            if proc.poll() is None:
                try:
                    proc.wait(timeout=COMMAND_SECONDS)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
        if not self.proven:
            raise NotRun(f'{" ".join(self.command)} finished before it could '
                         'be stopped in the middle')
        if list(self.command) == ['session', 'run']:
            # The killed turn's agent lock goes stale on the product's
            # own clock (heartbeat 5 s, stale after 120 s): the retry
            # waits for the release, then the turn goes on by itself.
            deadline = time.monotonic() + 180
            while True:
                result = walk.cmd(args)
                answer = result.stderr or result.stdout
                if result.returncode == 0 or 'agent_busy' not in answer:
                    return result
                if time.monotonic() >= deadline:
                    raise Fail('the agent lock never cleared after the '
                               f'kill: {answer.strip()[-300:]}')
                time.sleep(5)
        return walk.cmd(args)


DISK_FULL = re.compile(r'No space left|ENOSPC|os error 28|disk is full|'
                       r'磁碟(已滿|空間不足)', re.IGNORECASE)


class DiskFault:
    """Fill the data folder's filesystem under one command, then free it."""

    def __init__(self, *command):
        self.command = list(command)
        self.proven = False
        self.fired = False

    def wants(self, args):
        return not self.fired and args[:len(self.command)] == self.command

    def run(self, walk, args):
        self.fired = True
        walk.box.fill_disk()
        try:
            try:
                result = walk.box.run(walk.argv(args))
            except Fail as error:
                raise NotRun(f'on a full disk the command did not finish: {error}') from error
        finally:
            walk.box.free_disk()
        answer = result.stdout + result.stderr
        if result.returncode == 0 or not DISK_FULL.search(answer):
            raise NotRun('on a full disk the answer names no full disk (exit '
                         f'{result.returncode}): {answer.strip()[-300:]}')
        self.proven = True
        return walk.cmd(args)


# -- the legs -----------------------------------------------------------------

FAULT_LEGS = {
    'kill_setup': ('setup', KillFault, ('setup',)),
    'kill_add_runtime': ('add_runtime', KillFault,
                         ('runtime', 'community', 'add')),
    'kill_sign_in': ('sign_in', KillFault, ('setup',)),
    'kill_turn': ('turn', KillFault, ('session', 'run')),
    'kill_report': ('report', KillFault, ('task', 'report')),
    'full_disk_setup': ('setup', DiskFault, ('setup',)),
    'full_disk_turn': ('turn', DiskFault, ('session', 'run')),
}

# Room enough for the walk's data and the worker copy's free-space
# reserve; filled on purpose for the fault.
SMALL_DISK = 2 * 1024 * 1024 * 1024


class Legs:
    """Every leg of the release list, on boxes made by `box`."""

    def __init__(self, ledger, build, box, work, network_dir=None):
        self.ledger = ledger
        self.build = build
        self.box = box
        self.work = work
        self.network_dir = network_dir
        self.kernel = os.uname().release
        self.walked = {}

    # -- walk ----------------------------------------------------------------

    def walk_leg(self, walk, name, leg):
        """One step as a leg; a step whose needs were not seen is not run."""
        unmet = [need for need in Walk.NEEDS[name]
                 if need in self.walked and not self.walked[need]]

        def action():
            if unmet:
                raise NotRun(f'needs {", ".join(unmet)}')
            getattr(walk, name)()

        self.walked[name] = self.ledger.run(leg, action)
        return self.walked[name]

    def walk(self):
        box = self.box('walk')
        leak_probe(box)
        walk = Walk(box, self.build)
        self.walked = {}
        try:
            for name in Walk.ORDER:
                self.walk_leg(walk, name, f'walk.{name}')
        finally:
            walk.stop_runner_quiet()
        return walk

    # -- resume ----------------------------------------------------------------

    def fault_leg(self, leg):
        """Break one step, prove the break, and go on in the same box."""
        step, kind, command = FAULT_LEGS[leg]
        small = SMALL_DISK if kind is DiskFault else None
        box = self.box(f'resume-{leg}', data_limit=small)
        walk = Walk(box, self.build)
        try:
            walk.before(step)
            walk.fault = fault = kind(*command)
            getattr(walk, step)()
            if not fault.proven:
                raise NotRun(f'{step} never ran the command to break')
            if step != 'report':
                walk.upto('report', first=Walk.ORDER[Walk.ORDER.index(step) + 1])
            walk.status()
        finally:
            walk.stop_runner_quiet()
            box.close()
        return f'broken at {step}, went on to the report'

    def shared_folders(self, name):
        folders = (self.work.boxes / f'{name}-home',
                   self.work.boxes / f'{name}-data')
        for folder in folders:
            if folder.is_dir():
                shutil.rmtree(folder)
            folder.mkdir(parents=True)
        return folders

    def no_network(self, step):
        home, shared = self.shared_folders(f'resume-nonet-{step}')

        def box(suffix, **kwargs):
            return self.box(f'resume-nonet-{step}-{suffix}', home_dir=home,
                            shared_data=shared, **kwargs)

        walk = Walk(box('on1'), self.build)
        try:
            walk.before(step)
            offline = box('off', offline=True)
            for name in (self.build.archive.name, 'SHA256SUMS', 'install.sh'):
                shutil.copy(self.work.stub / name,
                            offline.dir / 'stage' / name)
            walk.box = offline
            walk.sh('cd /stage && sha256sum --ignore-missing -c SHA256SUMS && '
                    f'sh install.sh --archive {self.build.archive.name} '
                    '--sums SHA256SUMS')
            getattr(walk, step)()
            walk.box = box('on2')
            walk.upto('report', first=Walk.ORDER[Walk.ORDER.index(step) + 1])
            walk.status()
        finally:
            walk.stop_runner_quiet()
        return f'{step} done offline, then on to the report'

    def two_setups(self):
        home, shared = self.shared_folders('resume-concurrent')
        walks = [Walk(self.box(f'resume-concurrent-{side}', home_dir=home,
                               shared_data=shared), self.build)
                 for side in 'ab']
        try:
            walks[0].before('setup')
            # Staged once: only the two setups themselves may collide.
            walks[0].stage_setup()
            errors = []
            barrier = threading.Barrier(2)

            def setup_again(walk):
                try:
                    barrier.wait(timeout=60)
                    walk.setup(staged=True)
                except Exception as error:  # noqa: BLE001 - collected below
                    errors.append(str(error))

            threads = [threading.Thread(target=setup_again, args=(walk,))
                       for walk in walks]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join(timeout=600)
            if any(thread.is_alive() for thread in threads):
                raise Fail('two setups at once did not finish')
            if errors:
                raise Fail(f'two setups at once: {errors[0][:300]}')
            walks[0].upto('report', first='add_runtime')
            walks[0].status()
        finally:
            for walk in walks:
                walk.stop_runner_quiet()
        return 'both finished, then on to the report'

    def setup_again(self):
        walk = Walk(self.box('resume-idempotent'), self.build)
        walk.before('setup')
        walk.setup()
        sandbox = walk.store.path('sandbox.json')
        first = file_sha(sandbox)
        report = walk.setup()
        states = {entry.get('step'): entry.get('detail')
                  for entry in report.get('steps', [])}
        if states.get('data_dir') != 'already done':
            raise Fail(f'setup rerun redid the data dir: {states}')
        if not first or file_sha(sandbox) != first:
            raise Fail('setup rerun changed sandbox.json')
        return 'a second setup kept what the first wrote'

    def resume(self):
        for leg in FAULT_LEGS:
            self.ledger.run(f'resume.{leg}', lambda: self.fault_leg(leg))
        for step in ('setup', 'turn'):
            self.ledger.run(f'resume.no_network_{step}',
                            lambda: self.no_network(step))
        self.ledger.run('resume.two_setups', self.two_setups)
        self.ledger.run('resume.setup_again', self.setup_again)

    # -- compat ----------------------------------------------------------------

    def compat(self):
        home, shared = self.shared_folders('compat')
        # A shared box owns /home/user/.local (its share mount), so the
        # "is the home empty" question is asked of a throwaway one.
        leak_probe(self.box('compat-leak'))
        old_box = self.box('compat-old', home_dir=home, shared_data=shared)
        state = {}

        def opens():
            self.compat_opens(old_box, home, shared, state)
            return 'projects, limits and library are still there'

        def continues():
            if 'walk' not in state:
                raise NotRun('needs compat.opens_old_data')
            walk = state['walk']
            walk.project_id = state['projects'][0]
            walk.repo = '/home/user/work/legacy-a'
            walk.main_oid = walk.sh(f'git -C {walk.repo} rev-parse main').strip()
            try:
                walk.upto('report', first='task')
                walk.status()
            finally:
                walk.stop_runner_quiet()
            return 'a task in an old project reached its report'

        def back():
            if 'walk' not in state:
                raise NotRun('needs compat.opens_old_data')
            return self.compat_back(old_box, shared, state)

        def newer():
            if 'walk' not in state:
                raise NotRun('needs compat.opens_old_data')
            return self.compat_newer(home, shared)

        self.ledger.run('compat.opens_old_data', opens)
        self.ledger.run('compat.continues_work', continues)
        self.ledger.run('compat.old_refuses_new', back)
        self.ledger.run('compat.newer_refused', newer)

    def old_cmd(self, box, args):
        return box.run(['/home/user/downloads/wefton-old', *args,
                        '--data-dir', SHARED_DATA_TARGET])

    def compat_opens(self, old_box, home, shared, state):
        # Data made by the main of a week ago, each step in the old
        # binary's words. The week-old binary predates community setup
        # and `task create`, and its agent spawn needs a READY vendor
        # runtime, so offline it makes no tasks or agents: the honest
        # week-old dataset is setup plus projects with limits and a
        # library. Partial setup (data dir and sandbox done, sign-in
        # waiting) is its shape too.
        old = Walk(old_box, self.build)
        old_box.fetch('wefton-old')
        old.sh('chmod +x downloads/wefton-old')
        old.stage_answers()
        stage_sysroot(old_box, strict=True)
        self.old_cmd(old_box, ['setup', '--defaults', '--no-project',
                               '--machine', '--answers-file',
                               '/home/user/.config/answers.json',
                               '--confirm', '--json'])
        old.prove_setup()
        projects = []
        for name, heart in (('legacy-a', 31), ('legacy-b', 47)):
            old.sh(f'mkdir -p work && cd work && git init -q {name} && '
                   f'cd {name} && '
                   'git -c user.name=rehearsal -c user.email=r@invalid '
                   '-c commit.gpgsign=false -c init.defaultBranch=main '
                   'commit -q --allow-empty -m init && git branch -M main')
            opened = self.old_cmd(old_box, ['project', 'open', '--name', name,
                                            '--repo', f'/home/user/work/{name}',
                                            '--actor', STUB_ACTOR])
            if opened.returncode:
                raise Fail(f'week-old project open {name} failed: '
                           f'{(opened.stderr or opened.stdout).strip()[-400:]}')
            project = str(last_json(opened.stdout).get('id', ''))
            limited = self.old_cmd(
                old_box, ['project', 'limits', 'set', f'heartbeat_s={heart}',
                          '--project', project, '--actor', STUB_ACTOR])
            if limited.returncode:
                raise Fail(f'week-old limits set {name} failed: '
                           f'{(limited.stderr or limited.stdout).strip()[-400:]}')
            projects.append((project, heart))
        old.sh("mkdir -p work/docs && printf 'hello last week\\n' "
               '> work/docs/note.txt')
        added = self.old_cmd(old_box, ['library', 'add', '--root',
                                       '/home/user/work/docs',
                                       '--project', projects[0][0]])
        if added.returncode or 'docs-' not in added.stdout:
            raise Fail('week-old library add failed: '
                       f'{(added.stderr or added.stdout).strip()[-400:]}')
        if set(old.store.records('projects')) != {p for p, _ in projects}:
            raise Fail('the week-old program left no two projects on disk')
        state['old_schema'] = schema_version(old.store.path('wefton.db'))
        # Today's program opens it with everything still there.
        walk = Walk(self.box('compat-new', home_dir=home, shared_data=shared),
                    self.build)
        walk.upto('install')
        walk.add_runtime()
        walk.sign_in()
        status = last_json(walk.check(['status', '--json']).stdout)
        if set(status.get('mods') or {}) != {p for p, _ in projects}:
            raise Fail(f'old projects not shown: {sorted(status.get("mods") or {})}')
        for project, heart in projects:
            shown = last_json(walk.check(['project', 'limits', 'show',
                                          '--project', project]).stdout)
            if shown.get('heartbeat_s') != heart:
                raise Fail(f'old limit of {project} shows '
                           f'{shown.get("heartbeat_s")}, was {heart}')
        listed = walk.check(['library', 'list', '--project', projects[0][0]])
        if 'docs-' not in listed.stdout:
            raise Fail('old library did not survive')
        state['walk'] = walk
        state['projects'] = [p for p, _ in projects]

    def compat_back(self, old_box, shared, state):
        current = state['walk']
        version = current.box.run([current.wefton, '--version'])
        if version.returncode:
            raise Fail('the release program did not answer --version')
        database = old_box.host(f'{SHARED_DATA_TARGET}/wefton.db')
        now = schema_version(database)
        if now <= state['old_schema']:
            raise NotRun('today\'s program did not move the data past the '
                         f'week-old schema ({state["old_schema"]} -> {now})')
        before = file_sha(database)
        note = check_back_to_old(self.old_cmd(old_box, ['status', '--json']))
        if file_sha(database) != before:
            raise Fail('the refusing old program changed the data')
        return note

    def compat_newer(self, home, shared):
        newer = self.work.boxes / 'compat-newer-data'
        if newer.is_dir():
            shutil.rmtree(newer)
        shutil.copytree(shared, newer)
        connection = sqlite3.connect(str(newer / 'wefton.db'))
        connection.execute('PRAGMA user_version = 99')
        # Newer data is gated on the marks, not the bare version: a
        # newer wefton also raises the read minimum past this one.
        connection.execute("UPDATE store_meta SET value = '99' "
                           "WHERE key = 'format_read_min'")
        connection.commit()
        connection.close()
        walk = Walk(self.box('compat-newer', home_dir=home, shared_data=newer),
                    self.build)
        before = file_sha(newer / 'wefton.db')
        refused = walk.cmd(['status', '--json'])
        joined = (refused.stdout + refused.stderr).strip()
        if refused.returncode == 0 or 'newer wefton' not in joined:
            raise Fail(f'newer data was not refused clearly: {joined[-400:]}')
        if '較新的 wefton' not in joined:
            raise Fail('newer-data refusal is not bilingual')
        if file_sha(newer / 'wefton.db') != before:
            raise Fail('the refused newer data was changed')
        return 'refused, data untouched'

    # -- preflight -------------------------------------------------------------

    def installed(self, name, **kwargs):
        walk = Walk(self.box(name, **kwargs), self.build)
        walk.install()
        return walk

    def doctor(self, walk, env=None):
        return walk.box.run(walk.argv(['doctor']), extra_env=env)

    def room(self, code, repairs, name, env=None, prepare=None, **kwargs):
        """One broken room: the fault shows there and not in a healthy one."""
        healthy = self.installed(f'{name}-healthy')
        fine = self.doctor(healthy)
        if fine.returncode or code in fine.stdout:
            raise Fail(f'a healthy room already answers {code} or fails: '
                       f'{(fine.stdout + fine.stderr).strip()[-400:]}')
        walk = self.installed(name, **kwargs)
        if prepare:
            prepare(walk.box)
        assert_fault(self.doctor(walk, env), code, *repairs)
        return f'{code} with its repair'

    def no_userns_shim(self, box):
        shim = box.host_home / 'shim'
        shim.mkdir(exist_ok=True)
        (shim / 'bwrap').write_text(
            '#!/bin/sh\necho "bwrap: No permissions to create new '
            'namespace" >&2\nexit 1\n')
        (shim / 'bwrap').chmod(0o755)

    def other_filesystem(self):
        box = self.box('pre-tmpfs', data_limit=SMALL_DISK)
        walk = Walk(box, self.build)
        try:
            walk.install()
            if box.same_disk():
                raise Fail('the data folder is not on another filesystem')
            walk.setup()
            status = last_json(walk.check(['status', '--json']).stdout)
            if status.get('projects') != 0:
                raise Fail('fresh status misreports projects')
        finally:
            box.close()
        return 'setup works with data on another filesystem'

    def network_filesystem(self):
        if not self.network_dir:
            raise NotRun('give --network-dir, a folder on a network filesystem')
        home = pathlib.Path(self.network_dir) / f'wefton-fresh-{os.getpid()}'
        try:
            home.mkdir(exist_ok=False)
        except OSError as error:
            raise NotRun(f'cannot make a folder in --network-dir: {error}')
        try:
            walk = self.installed('pre-9p', home_dir=str(home))
            assert_netfs_refusal(walk)
        finally:
            shutil.rmtree(home, ignore_errors=True)
        return 'refused with a repair'

    def wsl(self):
        if 'microsoft' not in self.kernel.lower():
            raise NotRun('this kernel is not WSL')
        plain = self.installed('pre-wsl')
        first = self.doctor(plain)
        detected = last_json(first.stdout).get('wsl') or {}
        if not detected.get('detected') or detected.get('version') != 2:
            raise Fail(f'WSL2 not detected: {first.stdout.strip()[-300:]}')
        if 'wsl_systemd_off' in first.stdout:
            raise Fail('a room that is no distro already says systemd is off')
        distro = self.installed('pre-wsl-distro', wsl_distro=True)
        assert_fault(self.doctor(distro), 'wsl_systemd_off', 'wsl.exe',
                     'wsl.conf', blocking=False)
        return 'WSL2 detected; a distro without systemd names the repair'

    def preflight(self):
        old_git = ('#!/bin/sh\n'
                   'if [ "$1" = "--version" ]; then echo "git version 2.7.4"; exit 0; fi\n'
                   'case "$1 $2" in\n'
                   '  "init -q") mkdir -p .git && exit 0;;\n'
                   '  "commit -q") exit 0;;\n'
                   '  "rev-parse --short") echo abc1234; exit 0;;\n'
                   'esac\nexit 0\n')
        install = ('sudo apt update && sudo apt install git curl bubblewrap '
                   'xvfb xauth dbus-daemon x11-apps at-spi2-core')
        rooms = {
            'no_bwrap': lambda: self.room(
                'bwrap_missing', (install,),
                'pre-no-bwrap', with_bwrap=False),
            'no_userns': lambda: self.room(
                'sandbox_namespace_denied', ('sudo',), 'pre-no-userns',
                env={'PATH': '/home/user/shim:/usr/bin:/bin'},
                prepare=self.no_userns_shim),
            'no_git': lambda: self.room(
                'shell_git_missing', (install,), 'pre-no-git',
                with_git=False),
            'old_git': lambda: self.room(
                'shell_git_too_old', ('sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git',), 'pre-old-git',
                with_git=False, git_shim=old_git),
            'other_filesystem': self.other_filesystem,
            'network_filesystem': self.network_filesystem,
            'wsl': self.wsl,
        }
        for name, action in rooms.items():
            self.ledger.run(f'preflight.{name}', action)

    # -- timing ----------------------------------------------------------------

    def timing(self):
        """The finished task needs the review, so a person times it. What
        can be measured here, up to the report, still has to fit."""
        walk = Walk(self.box('timing'), self.build)
        try:
            walk.upto('report')
            total = sum(elapsed for _, elapsed, kind in walk.timings
                        if kind != 'vendor')
        except Fail as wrong:
            self.ledger.set('timing.first_task', BY_HAND,
                            f'the walk to the report failed here: {wrong}')
            log(f'timing.first_task: {wrong}')
            return
        finally:
            walk.stop_runner_quiet()
        if total >= FIRST_TASK_BUDGET_SECONDS:
            self.ledger.set('timing.first_task', FAILED,
                            f'{total:.1f} s up to the report alone, over the '
                            f'{FIRST_TASK_BUDGET_SECONDS} s goal')
        else:
            self.ledger.set('timing.first_task', BY_HAND,
                            f'{total:.1f} s up to the report; the rest needs '
                            'the review')
        log(f'timing.first_task: {self.ledger.results["timing.first_task"][1]}')


def schema_version(database):
    if not pathlib.Path(database).is_file():
        raise Fail(f'no database at {database}')
    with database_copy(database) as connection:
        return connection.execute('PRAGMA user_version').fetchone()[0]


def assert_netfs_refusal(walk):
    """HOME on a network filesystem refuses with a repair.

    Runtime-less setup exits non-zero before any project lock is
    acquired, so the refusal can only surface from opening the project;
    that step runs whatever setup said. A Windows drive under WSL is
    refused first, naming the Linux path instead. Either way no project
    is recorded.
    """
    walk.stage_answers()
    setup = walk.cmd(['setup', '--defaults', '--no-project', '--machine',
                      '--answers-file', '/home/user/.config/answers.json',
                      '--confirm', '--json'])
    joined = setup.stdout + setup.stderr
    try:
        walk.project()
    except Fail as stuck:
        joined += str(stuck)
    else:
        raise Fail('a project opened on the network filesystem')
    if 'data_dir_on_windows_drive' in joined \
            or 'stay on the Linux side' in joined:
        if 'Linux path' not in joined:
            raise Fail(f'drive refusal names no repair: {joined.strip()[-400:]}')
    elif 'lock_filesystem_unsupported' not in joined:
        raise Fail(f'9P data was never refused: {joined.strip()[-400:]}')
    elif '--data-dir' not in joined:
        raise Fail(f'refusal names no repair: {joined.strip()[-400:]}')


def assert_fault(result, code, *repairs, blocking=True):
    joined = result.stdout + result.stderr
    if blocking and result.returncode == 0:
        raise Fail(f'doctor exit 0 in a broken room: {joined.strip()[-400:]}')
    doctor = last_json(result.stdout)
    codes = [item.get('code', '') for item in
             doctor.get('platform_faults', []) + doctor.get('human_steps', [])]
    if code not in codes:
        raise Fail(f'no {code} in doctor output: {joined.strip()[-500:]}')
    missing = [fix for fix in repairs if fix not in joined]
    if missing:
        raise Fail(f'{code} names no repair ({missing}): {joined.strip()[-500:]}')


def check_back_to_old(back):
    """The week-old binary refuses new-touched data in one sentence.

    The old schema is older than today's, so opening must fail; the
    old binary prints `error: <message> (reason=schema_too_new)` on
    exactly one line.
    """
    joined = (back.stdout + back.stderr).strip()
    if back.returncode == 0:
        raise Fail('old binary opened new-touched data: '
                   'back-to-old must refuse')
    lines = [line for line in joined.splitlines() if line.strip()]
    if len(lines) != 1 or 'schema_too_new' not in lines[0]:
        raise Fail(f'old binary refused unclearly: {joined[-400:]}')
    return f'refused: {joined[:100]}'


def leak_probe(box):
    """The review question as asserts: nothing of the build machine shows."""
    result = box.sh('command -v cargo rustc wefton codex muse copilot grok pi 2>/dev/null; echo "---"; env | sort; true')
    if result.returncode:
        raise Fail('leak probe failed to run')
    before, _, env = result.stdout.partition('---')
    if before.strip():
        raise Fail(f'build tools shine through: {before.strip()[:200]}')
    for line in env.splitlines():
        key = line.split('=', 1)[0]
        if key.startswith(('CARGO_', 'RUSTUP_', 'RUSTC_', 'WEFTON_TEST_',
                           'WEFTON_RELEASE_')) or key in ('META_API_KEY',):
            raise Fail(f'build env shines through: {key}')
    result = box.sh('ls -A /home/user | head -20')
    if result.stdout.strip():
        raise Fail(f'HOME was not empty: {result.stdout.strip()[:200]}')


class Rehearsal:
    def __init__(self, workdir_path, only, report_path, fresh_build,
                 table_path='', hand_records=(), package='', network_dir=''):
        self.work = Workdir(workdir_path)
        self.only = only
        self.report_path = report_path
        self.table_path = table_path
        self.hand_records = hand_records
        self.package = package
        self.network_dir = network_dir
        self.fresh_build = fresh_build
        self.ledger = Ledger()
        self.build = Build(self.work)
        self.build.ledger = self.ledger
        self.stub = None
        self.notes = []
        self.boxes = []

    def wanted(self, name):
        return not self.only or name in self.only

    def selftest(self):
        manifest = stub_manifest()
        if not re.fullmatch(r'unverified\.[a-z0-9-]{1,32}', manifest['id']):
            raise Fail('stub manifest id breaks the community rule')
        if manifest['login']['check']['kind'] not in ('file_exists',
                                                      'env_present',
                                                      'acp_auth'):
            raise Fail('stub manifest check kind is unknown')
        re.compile(manifest['launch']['version']['pattern'])
        if not manifest['launch']['pinned_files']:
            raise Fail('stub manifest names no pinned files')
        test_pin_pair(TEST_PINS)
        if git_date_cutoff() <= 0:
            raise Fail('cutoff date does not parse')
        sha, date = old_commit()
        if len(sha) != 40:
            raise Fail('no week-old commit resolves')
        return f'manifest ok, week-old {sha[:12]} ({date})'

    def stage_stub(self):
        for path in (self.build.archive, self.build.dist / 'SHA256SUMS',
                     self.build.dist / 'install.sh',
                     self.build.dist / 'runtime-list.json'):
            shutil.copy(path, self.work.stub / path.name)
        shutil.copy(self.build.fake_acp, self.work.stub / 'wefton-fake-acp')
        (self.work.stub / 'demo.bundle').write_text('bundle')
        shutil.copy(self.build.old_wefton, self.work.stub / 'wefton-old')

    def stage_release_package(self):
        """Replace the test archive with the supplied release archive."""
        source = pathlib.Path(self.package)
        name = re.fullmatch(r'wefton-(\d[A-Za-z0-9.]*)-[A-Za-z0-9._-]+\.tar\.gz',
                            source.name)
        if not name:
            raise Fail('invalid release archive name')
        destination = self.work.stub / source.name
        copy_archive(source, destination)
        staged = self.work.builds / 'release-program'
        try:
            with destination.open('rb') as archive, staged.open('wb') as out:
                program_sha = archive_program_sha(archive, copy_to=out)
                archive.seek(0)
                digest = hashlib.sha256()
                for block in iter(lambda: archive.read(1024 * 1024), b''):
                    digest.update(block)
        except ARCHIVE_ERRORS:
            staged.unlink(missing_ok=True)
            raise
        if file_sha(staged) != program_sha:
            raise Fail('staged program differs from release archive')
        staged.chmod(0o755)
        (self.work.stub / 'SHA256SUMS').write_text(
            f'{digest.hexdigest()}  {destination.name}\n')
        self.build.archive = destination
        self.build.staged = staged
        self.build.program_sha = program_sha
        self.build.version = name.group(1)

    def build_artifacts(self):
        if self.fresh_build and (self.work.builds / 'stamp.json').exists():
            (self.work.builds / 'stamp.json').unlink()
        if not self.build.fresh():
            self.build.copy_tree()
            self.build.stage_muse_stand_in()
            self.build.make_envelope()
            binary = self.build.release_binary()
            self.build.package(binary)
            self.build.stub_cli()
            self.build.old_binary()
            self.build.save()
            glibc = self.build.glibc_needed
            if glibc not in ('unknown', 'unknown (no objdump)'):
                if [int(p) for p in glibc.split('.')] > [2, 36]:
                    self.notes.append(
                        f'test binary needs glibc {glibc}: newer than the '
                        '2.36 release floor; an older build image owns this.')
        self.build.program_sha = archive_program_sha(self.build.archive)
        self.build.old_program_sha = file_sha(self.build.old_wefton)
        if not self.build.old_program_sha:
            raise Fail('cannot hash the week-old program')
        self.stage_stub()
        if self.package:
            self.stage_release_package()
        return f'{self.build.archive.name}, glibc {self.build.glibc_needed}'

    def box(self, name, **kwargs):
        box = Box(self.work, name, self.build, self.stub.url,
                  f'127.0.0.1:{self.stub.server.server_port}', **kwargs)
        self.boxes.append(box)
        return box

    def program_sha(self):
        """The program a hand record must have seen."""
        return getattr(self.build, 'program_sha', '')

    def run_legs(self):
        groups = [name for name in GROUPS if self.wanted(name)]
        for name in set(GROUPS) - set(groups):
            for leg in GROUPS[name]:
                if f'{name}.{leg}' not in BY_HAND_LEGS:
                    self.ledger.set(f'{name}.{leg}', NOT_RUN, 'not selected')
        try:
            if self.package:
                try:
                    archive_program_sha(self.package)
                except ARCHIVE_ERRORS as error:
                    self.ledger.set('walk.install', FAILED, f'package unreadable: {error}')
                    return
            Prereqs().check()
            log(f'selftest: {self.selftest()}')
            if not groups:
                return
            self.stub = StubServer(self.work.stub)
            log(f'build: {self.build_artifacts()}')
        except (Fail, Skip) as wrong:
            log(f'nothing can run: {wrong}')
            for name in groups:
                for leg in GROUPS[name]:
                    if f'{name}.{leg}' not in BY_HAND_LEGS:
                        self.ledger.set(f'{name}.{leg}', NOT_RUN, wrong)
            return
        legs = Legs(self.ledger, self.build, self.box, self.work,
                    self.network_dir)
        for name in groups:
            log(f'--- {name} ---')
            try:
                getattr(legs, name)()
            except Exception as error:  # noqa: BLE001 - the table still prints
                traceback.print_exc()
                for leg in GROUPS[name]:
                    key = f'{name}.{leg}'
                    if self.ledger.results[key] == (NOT_RUN, 'not reached'):
                        self.ledger.set(key, NOT_RUN, f'{name} stopped: {error}')

    def run(self):
        try:
            self.run_legs()
        finally:
            for box in self.boxes:
                box.close()
            if self.stub is not None:
                self.stub.close()
        return self.finish()

    def finish(self):
        try:
            program_sha = self.program_sha()
        except ARCHIVE_ERRORS as error:
            self.ledger.set('walk.install', FAILED, f'package unreadable: {error}')
            program_sha = ''
        self.ledger.take_hand_records(self.hand_records, program_sha)
        text = self.ledger.text(program_sha)
        document = self.ledger.document(program_sha)
        evidence_errors = []
        if self.ledger.passed():
            evidence_errors = (check_table(document, self.build.archive)
                               if self.build.archive else ['no release archive'])
        if evidence_errors:
            text = text.replace('fresh-rehearsal: PASS', 'fresh-rehearsal: FAIL')
            text += '\nrelease evidence incomplete: ' + '; '.join(evidence_errors)
        for note in self.notes:
            text += f'\n  note: {note}'
        log(text)
        if self.report_path:
            pathlib.Path(self.report_path).write_text(text + '\n')
        if self.table_path:
            pathlib.Path(self.table_path).write_text(
                json.dumps(document, indent=1) + '\n')
        return 0 if self.ledger.passed() and not evidence_errors else 1


def _stop(signum, frame):
    # A stop in the middle runs every cleanup on the way out.
    raise KeyboardInterrupt


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--only', action='append', default=[],
                        help='run only these legs; the others are NOT RUN')
    parser.add_argument('--report', default='',
                        help='write the result table as text to FILE')
    parser.add_argument('--table', default='',
                        help='write the result table as JSON to FILE')
    parser.add_argument('--hand-record', action='append', default=[],
                        help='a JSON record of a leg a person ran')
    parser.add_argument('--package', default='',
                        help='release archive the hand records must match '
                             '(default: the package built here)')
    parser.add_argument('--network-dir', default='',
                        help='an existing folder on a network filesystem')
    parser.add_argument('--workdir', default='',
                        help='scratch dir (default: $TMPDIR/wefton-fresh); '
                             'retained between runs, including with --fresh-build. '
                             'The default is dedicated to this rehearsal; delete it '
                             'when no rehearsal is running to reclaim space. / '
                             '暫存目錄執行後保留，即使使用 --fresh-build 亦然；'
                             '沒有演練執行時可刪除預設目錄以回收空間。')
    parser.add_argument('--fresh-build', action='store_true',
                        help='rebuild even if the stamp matches')
    args = parser.parse_args(argv)
    only = []
    for chunk in args.only:
        only.extend(part.strip() for part in chunk.split(',') if part.strip())
    unknown = [name for name in only if name not in GROUPS]
    if unknown:
        parser.error(f'unknown legs: {", ".join(unknown)} '
                     f'(choose from {", ".join(GROUPS)})')
    workdir = args.workdir or os.path.join(tempfile.gettempdir(), 'wefton-fresh')
    if not os.path.isabs(workdir):
        parser.error('--workdir must be absolute')
    signal.signal(signal.SIGTERM, _stop)
    rehearsal = Rehearsal(workdir, only, args.report, args.fresh_build,
                          args.table, args.hand_record, args.package,
                          args.network_dir)
    try:
        return rehearsal.run()
    except Fail as fail:
        log(f'fresh-rehearsal: FAIL {fail}')
        return 1
    except KeyboardInterrupt:
        log('fresh-rehearsal: interrupted')
        return 130


if __name__ == '__main__':
    sys.exit(main())
