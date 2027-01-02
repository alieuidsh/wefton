"""Unit tests for the fresh-install rehearsal.

The slow end-to-end legs live in tools/release/fresh_rehearsal.py and run
through scripts/tests/fresh-rehearsal.sh. This file covers only fast,
hermetic pieces: the test-list/test-key packaging path (with a fake binary,
like test_release_check.py) and the rehearsal's pure helpers.
"""
import base64
import calendar
import contextlib
import datetime
import functools
import hashlib
import io
import json
import os
import pathlib
import re
import shlex
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import tomllib
import types
import unittest
from unittest import mock

from release_fixture import release_package

ROOT = pathlib.Path(__file__).resolve().parents[3]

# The fake binary's build identity, passed to the packaging through the
# baked-identity environment (as the release build bakes it): the whole
# `version --json` answer must equal the tree's expectations.
FAKE_COMMIT = 'abcdef0123456789abcdef0123456789abcdef0123'
FAKE_DESCRIBE = 'test-build'
FILES = ('LICENSE', 'NOTICE', 'THIRD-PARTY/crates-LICENSES.txt',
         'THIRD-PARTY/oxllm-LICENSE', 'THIRD-PARTY/oxllm-NOTICE')


class WorkdirHelp(unittest.TestCase):
    def test_help_explains_retained_workdir(self):
        result = subprocess.run(
            [sys.executable, str(ROOT / 'tools/release/fresh_rehearsal.py'), '--help'],
            capture_output=True, text=True, timeout=10, check=True)
        text = ' '.join(result.stdout.split())
        self.assertIn('retained between runs', text)
        self.assertIn('delete it when no rehearsal is running', text)
        self.assertIn('執行後保留', text)


def tree_version():
    match = re.search(r'^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"',
                      (ROOT / 'Cargo.toml').read_text(), re.M | re.S)
    return match[1]


EXAMPLES = ('make_test_release_envelope', 'check_release_runtime_list')


@functools.cache
def build_examples():
    """Build tools that the Python tests need to execute on this machine."""
    # 'rustup which' returns Cargo itself, bypassing the proxy that sets
    # RUSTUP_TOOLCHAIN for rustc invocations in dependency directories.
    with (ROOT / 'rust-toolchain.toml').open('rb') as stream:
        channel = tomllib.load(stream)['toolchain']['channel']
    env = dict(os.environ, RUSTUP_TOOLCHAIN=channel)
    cargo = os.environ.get('CARGO')
    if not cargo and shutil.which('rustup'):
        found = subprocess.run(['rustup', 'which', 'cargo'], cwd=ROOT, env=env,
                               capture_output=True, text=True, timeout=30)
        if found.returncode:
            return {}, 'the repository Rust toolchain is unavailable locally'
        cargo = found.stdout.strip()
    cargo = shutil.which(cargo or 'cargo')
    if not cargo:
        return {}, 'Cargo is unavailable locally'
    command = [cargo, 'build', '--offline', '--locked', '-p', 'wefton-contracts',
               '--message-format=json']
    for example in EXAMPLES:
        command.extend(('--example', example))
    built = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True, timeout=900)
    if built.returncode and ('offline mode' in built.stderr and
                             ('no matching package' in built.stderr or
                              'attempting to make an HTTP request' in built.stderr)):
        return {}, 'Cargo dependencies are missing from the offline cache'
    if built.returncode:
        raise AssertionError(built.stderr[-4000:])
    artifacts = {}
    for line in built.stdout.splitlines():
        if line.startswith('{'):
            message = json.loads(line)
            if message.get('reason') == 'compiler-artifact' and message.get('executable'):
                artifacts[message['target']['name']] = pathlib.Path(message['executable'])
    if any(name not in artifacts or not artifacts[name].is_file() for name in EXAMPLES):
        return {}, 'Cargo did not produce the example executables on this machine'
    return artifacts, None


def scratch_dir(test, prefix):
    folder = pathlib.Path(tempfile.mkdtemp(prefix=prefix))
    test.addCleanup(shutil.rmtree, folder, True)
    return folder


class TestListPackaging(unittest.TestCase):
    """package-release.sh packages with a test list and a test key."""

    def example_bin(self, name):
        artifacts, unavailable = build_examples()
        if unavailable:
            self.skipTest(unavailable)
        return artifacts[name]

    def fake_release(self, folder, snapshot, pins, *, version, sequence):
        name = f'wefton-{version}-x86_64-unknown-linux-gnu-no-browser-test'
        release = folder / name
        (release / 'bin').mkdir(parents=True)
        report = {'version': version,
                  'git': {'commit': FAKE_COMMIT[:12], 'describe': FAKE_DESCRIBE},
                  'browser': {'builtIn': False, 'engine': None},
                  'listSequence': sequence}
        binary = release / 'bin' / 'wefton'
        binary.write_bytes(
            ('#!/bin/sh\n'
             'if [ "${1-}" = version ] && [ "${2-}" = --json ]; then '
             f'printf \'%s\' \'{json.dumps(report)}\'; exit 0; fi\n'
             f'[ "${{1-}}" = --version ] || exit 2\necho \'wefton {version}\'\nexit 0\n').encode()
            + snapshot
            + b'WEFTON-GHA-PINS1'
            + struct.pack('<QQ', *map(int, pins.split())))
        binary.chmod(0o755)
        for file in FILES:
            path = release / file
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('stale\n')
        return release

    def package_env(self, test_key):
        return dict(os.environ, WEFTON_RELEASE_TEST_KEY=test_key,
                    WEFTON_RELEASE_TEST_PINS='12345 67890',
                    WEFTON_BUILD_COMMIT=FAKE_COMMIT,
                    WEFTON_BUILD_DESCRIBE=FAKE_DESCRIBE)

    def mock_cargo(self, folder, checker):
        # Cargo as the packaging sees it: the runtime-list check runs the
        # real verifier on the test envelope, while the licence-texts legs
        # and the shipped-program check are stubbed (the notice unit tests
        # and the release proof cover those for real; the FP16 text is
        # still missing, so real --verify-texts refuses this tree).
        tools = folder / 'mock-tools'
        tools.mkdir(exist_ok=True)
        wrapper = tools / 'cargo'
        wrapper.write_text(
            '#!/bin/sh\n'
            'case "$*" in\n'
            '    *check_release_runtime_list*) for last; do :; done; exec "$CHECKER_BIN" "$last" ;;\n'
            '    *check-notice*--texts*) last=; for a in "$@"; do case "$a" in --*) ;; *) last=$a;; esac; done; echo \'licence texts\' > "$last" ;;\n'
            '    *check-notice*) exit 0 ;;\n'
            '    *check-release-features*) exit 0 ;;\n'
            '    *) echo "mock cargo: no stub for $*" >&2; exit 1 ;;\n'
            'esac\n')
        wrapper.chmod(0o755)
        return f'{tools}{os.pathsep}{os.environ.get("PATH", "")}', str(checker)

    def make_envelope(self, folder, key_id=None, stand_in=None):
        maker = self.example_bin('make_test_release_envelope')
        envelope = folder / 'test-envelope.json'
        argv = [str(maker), str(envelope)]
        if key_id is not None:
            argv.append(key_id)
        if stand_in is not None:
            argv += ['--stand-in', str(stand_in[0]), stand_in[1]]
        made = subprocess.run(argv, capture_output=True,
                              text=True, timeout=120)
        self.assertEqual(made.returncode, 0, made.stderr[-1000:])
        self.assertIn('WEFTON_RELEASE_TEST_KEY=', made.stdout)
        test_key = made.stdout.strip().split('=', 1)[1]
        if key_id is None:
            self.assertIn('test', test_key.split(':', 1)[0])
        return envelope, test_key

    def stand_in_file(self, folder):
        sys.path.insert(0, str(ROOT / 'tools' / 'release'))
        import fresh_rehearsal as fr
        path = folder / 'muse-stand-in'
        path.write_bytes(fr.muse_stand_in_bytes())
        return path, fr.MUSE_STAND_IN_VERSION

    def test_package_with_test_list_and_test_key(self):
        folder = scratch_dir(self, 'wefton-fresh-pack-')
        envelope, test_key = self.make_envelope(folder)
        payload = json.loads(base64.b64decode(
            json.loads(envelope.read_text())['payload']))
        snapshot = envelope.read_bytes()[:4194305]
        checker = self.example_bin('check_release_runtime_list')
        # Without the test key the test envelope is refused ...
        denied = subprocess.run([str(checker), str(envelope)], capture_output=True,
                                text=True, timeout=120)
        self.assertNotEqual(denied.returncode, 0)
        self.assertIn('runtime_list_rejected', denied.stderr)
        # ... and accepted with it.
        env = self.package_env(test_key)
        env['WEFTON_RELEASE_TEST_ENVELOPE'] = str(envelope)
        pins = subprocess.run([str(checker), str(envelope)], capture_output=True,
                              text=True, timeout=120, env=env)
        self.assertEqual(pins.returncode, 0, pins.stderr[-1000:])
        version = tree_version()
        release = self.fake_release(folder, snapshot, pins.stdout.strip(),
                                    version=version, sequence=payload['sequence'])
        asset_before = (ROOT / 'assets/runtime-list.envelope.json').read_bytes()
        env['PATH'], env['CHECKER_BIN'] = self.mock_cargo(folder, checker)
        dist = folder / 'dist'
        package = subprocess.run(
            ['sh', str(ROOT / 'scripts/package-release.sh'), str(release), str(dist)],
            capture_output=True, text=True, timeout=900, cwd=ROOT, env=env)
        self.assertEqual(package.returncode, 0, package.stderr[-2000:])
        self.assertIn('TEST MODE', package.stderr)
        archive = dist / (release.name + '.tar.gz')
        program = (release / 'bin/wefton').read_bytes()
        self.assertEqual(release_package.archive_program_sha(archive),
                         hashlib.sha256(program).hexdigest())
        self.assertTrue((dist / 'SHA256SUMS').is_file())
        self.assertTrue((dist / 'install.sh').is_file())
        self.assertEqual((dist / 'runtime-list.json').read_bytes(), snapshot)
        # The real asset path is untouched by test packaging.
        self.assertEqual((ROOT / 'assets/runtime-list.envelope.json').read_bytes(),
                         asset_before)
        # The leak scan runs over the unpacked package, including when
        # the optional maintainer list is absent from a public export.
        self.assertIn('Scan complete: 0 findings', package.stdout)
        self.assertNotIn('not looked at', package.stderr)

    def test_test_key_without_test_name_is_refused(self):
        # The key id guard (not the pins guard, not the envelope key
        # binding) refuses: pins are set and both envelope and key use
        # a production-looking id, so only the guard stands between
        # accept and refuse.
        folder = scratch_dir(self, 'wefton-fresh-key-')
        envelope, test_key = self.make_envelope(folder,
                                                key_id='prod-looking')
        checker = self.example_bin('check_release_runtime_list')
        env = dict(os.environ,
                   WEFTON_RELEASE_TEST_KEY=test_key,
                   WEFTON_RELEASE_TEST_PINS='12345 67890')
        result = subprocess.run([str(checker), str(envelope)], capture_output=True,
                                text=True, timeout=120, env=env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('runtime_list_rejected', result.stderr)

    def test_stand_in_row_needs_the_test_key(self):
        # The rehearsal's vendor stand-in row rides the test envelope:
        # refused without the test key (naming the rehearsal row),
        # accepted and packaged with it.
        folder = scratch_dir(self, 'wefton-fresh-standin-')
        path, version = self.stand_in_file(folder)
        envelope, test_key = self.make_envelope(folder, stand_in=(path, version))
        payload = json.loads(base64.b64decode(
            json.loads(envelope.read_text())['payload']))
        blocks = [block for block in payload['clis']
                  if block['runtime_id'] == 'meta.muse']
        self.assertEqual(len(blocks), 1)
        rows = [row for listed in blocks[0]['versions']
                if listed['version'] == version
                for row in listed['platforms']]
        self.assertEqual(len(rows), 1)
        row = rows[0]
        self.assertEqual(row['executable']['sha256'],
                         hashlib.sha256(path.read_bytes()).hexdigest())
        self.assertEqual(row['manifest_sha256'], row['executable']['sha256'])
        self.assertTrue(row['manifest_url'].startswith('rehearsal://'))
        checker = self.example_bin('check_release_runtime_list')
        denied = subprocess.run([str(checker), str(envelope)], capture_output=True,
                                text=True, timeout=120)
        self.assertNotEqual(denied.returncode, 0)
        self.assertIn('runtime_list_rejected', denied.stderr)
        self.assertIn('rehearsal', denied.stderr)
        env = self.package_env(test_key)
        env['WEFTON_RELEASE_TEST_ENVELOPE'] = str(envelope)
        pins = subprocess.run([str(checker), str(envelope)], capture_output=True,
                              text=True, timeout=120, env=env)
        self.assertEqual(pins.returncode, 0, pins.stderr[-1000:])
        snapshot = envelope.read_bytes()[:4194305]
        release = self.fake_release(folder, snapshot, pins.stdout.strip(),
                                    version=tree_version(),
                                    sequence=payload['sequence'])
        env['PATH'], env['CHECKER_BIN'] = self.mock_cargo(folder, checker)
        dist = folder / 'dist'
        package = subprocess.run(
            ['sh', str(ROOT / 'scripts/package-release.sh'), str(release), str(dist)],
            capture_output=True, text=True, timeout=900, cwd=ROOT, env=env)
        self.assertEqual(package.returncode, 0, package.stderr[-2000:])
        self.assertIn('TEST MODE', package.stderr)

    def test_expiring_list_is_refused(self):
        # A list with less than the warning window left refuses, even in
        # test mode: ten days before expiry the packaging says expiring.
        folder = scratch_dir(self, 'wefton-fresh-expiry-')
        envelope, test_key = self.make_envelope(folder)
        payload = json.loads(base64.b64decode(
            json.loads(envelope.read_text())['payload']))
        expiry = calendar.timegm(datetime.datetime.strptime(
            payload['expires_at'], '%Y-%m-%dT%H:%M:%SZ').timetuple())
        env = self.package_env(test_key)
        env['WEFTON_RELEASE_TEST_ENVELOPE'] = str(envelope)
        env['SOURCE_DATE_EPOCH'] = str(expiry - 10 * 86_400)
        checker = self.example_bin('check_release_runtime_list')
        plain = dict(env)
        del plain['SOURCE_DATE_EPOCH']
        pins = subprocess.run([str(checker), str(envelope)], capture_output=True,
                              text=True, timeout=120, env=plain)
        self.assertEqual(pins.returncode, 0, pins.stderr[-1000:])
        snapshot = envelope.read_bytes()[:4194305]
        release = self.fake_release(folder, snapshot, pins.stdout.strip(),
                                    version=tree_version(),
                                    sequence=payload['sequence'])
        env['PATH'], env['CHECKER_BIN'] = self.mock_cargo(folder, checker)
        dist = folder / 'dist'
        package = subprocess.run(
            ['sh', str(ROOT / 'scripts/package-release.sh'), str(release), str(dist)],
            capture_output=True, text=True, timeout=900, cwd=ROOT, env=env)
        self.assertNotEqual(package.returncode, 0)
        self.assertIn('runtime_list_expiring', package.stderr)

    def test_clean_envelope_refusal_names_no_rehearsal(self):
        # Without a stand-in row the production refusal stays generic:
        # the rehearsal marker never fires on a clean envelope.
        folder = scratch_dir(self, 'wefton-fresh-clean-')
        envelope, _ = self.make_envelope(folder)
        checker = self.example_bin('check_release_runtime_list')
        denied = subprocess.run([str(checker), str(envelope)], capture_output=True,
                                text=True, timeout=120)
        self.assertNotEqual(denied.returncode, 0)
        self.assertIn('runtime_list_rejected', denied.stderr)
        self.assertNotIn('rehearsal', denied.stderr)


class TestPatchTestPins(unittest.TestCase):
    """The rehearsal bakes test pins into its tree copy."""

    def test_pinned_tree_takes_test_pins(self):
        # The tree carries the real release ids (with underscores);
        # the rehearsal must still bake its test ids over them.
        fr = import_rehearsal()
        text = (ROOT / 'crates/contracts/src/runtime_list/keyless/trust.rs').read_text()
        patched = fr.patch_test_pins(text)
        repository, owner = fr.TEST_PINS.split()
        self.assertIn(f'const REPOSITORY_ID: u64 = {repository};', patched)
        self.assertIn(f'const OWNER_ID: u64 = {owner};', patched)
        self.assertNotIn('u64 = 0;', patched)

    def test_copy_tree_bakes_pins(self):
        fr = import_rehearsal()
        root = scratch_dir(self, 'rehearsal-pins-')
        source = root / 'source'
        pins = source / 'crates/contracts/src/runtime_list/keyless/trust.rs'
        pins.parent.mkdir(parents=True)
        pins.write_text('const REPOSITORY_ID: u64 = 144_925;\n'
                        'const OWNER_ID: u64 = 127_293;\n')
        build = fr.Build(types.SimpleNamespace(builds=root / 'build'))
        build.dir.mkdir()
        with mock.patch.object(fr, 'ROOT', source), mock.patch.object(
                fr, 'run', side_effect=[types.SimpleNamespace(returncode=0, stdout='abc|2026-12-28\n'),
                                        types.SimpleNamespace(returncode=0, stdout='')]):
            build.copy_tree()
        copied = (build.tree / pins.relative_to(source)).read_text()
        repository, owner = fr.TEST_PINS.split()
        self.assertIn(f'const REPOSITORY_ID: u64 = {repository};', copied)
        self.assertIn(f'const OWNER_ID: u64 = {owner};', copied)
        self.assertIn('144_925', pins.read_text())

    def test_zero_tree_still_takes_test_pins(self):
        fr = import_rehearsal()
        text = ('const REPOSITORY_ID: u64 = 0;\n'
                'const OWNER_ID: u64 = 0;\n')
        patched = fr.patch_test_pins(text)
        repository, owner = fr.TEST_PINS.split()
        self.assertIn(f'const REPOSITORY_ID: u64 = {repository};', patched)
        self.assertIn(f'const OWNER_ID: u64 = {owner};', patched)

    def test_invalid_pin_pair_is_a_rehearsal_failure(self):
        fr = import_rehearsal()
        text = ('const REPOSITORY_ID: u64 = 12;\n'
                'const OWNER_ID: u64 = 34;\n')
        for pins in ('12', '12 34 56', '12 zero', '0 34', f'12 {2**64}'):
            with self.subTest(pins=pins), self.assertRaisesRegex(fr.Fail, 'test pins'):
                fr.patch_test_pins(text, pins)

    def test_missing_pins_are_refused(self):
        fr = import_rehearsal()
        for text in ('// no pins here\n',
                     'const REPOSITORY_ID: u64 = 123;\n',
                     'const OWNER_ID: u64 = 456;\n',
                     'const REPOSITORY_ID: u64 = 123;\n'
                     'const REPOSITORY_ID: u64 = 124;\n'
                     'const OWNER_ID: u64 = 456;\n'):
            with self.subTest(text=text), self.assertRaises(fr.Fail):
                fr.patch_test_pins(text)


class TestBoxArgv(unittest.TestCase):
    """The rehearsal box exposes what the sandbox canary needs."""

    def test_pinned_exec_runs_only_the_hashed_program(self):
        fr = import_rehearsal()
        folder = scratch_dir(self, 'fresh-pinned-')
        program = folder / 'wefton'
        program.write_text('#!/bin/sh\necho ran\n')
        program.chmod(0o755)
        digest = fr.file_sha(program)
        result = subprocess.run([sys.executable, '-c', fr.PINNED_EXEC,
                                 str(program), digest], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), 'ran')
        self.assertTrue(result.stderr.startswith('WEFTON-REHEARSAL-PROGRAM ' + digest))
        refused = subprocess.run([sys.executable, '-c', fr.PINNED_EXEC,
                                  str(program), '0' * 64], capture_output=True, text=True)
        self.assertNotEqual(refused.returncode, 0)
        self.assertNotIn('ran', refused.stdout)

    def test_box_run_records_only_the_verified_program(self):
        fr = import_rehearsal()
        folder = scratch_dir(self, 'fresh-pinned-box-')
        program = folder / 'wefton'
        program.write_text('#!/bin/sh\necho ran\n')
        program.chmod(0o755)
        box = object.__new__(fr.Box)
        box.program_sha = fr.file_sha(program)
        box.ledger = fr.Ledger()
        box._launch = lambda argv, extra: (
            [sys.executable, '-c', fr.PINNED_EXEC, str(program), *argv[4:]], None)
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertTrue(box.ledger.run('walk.setup',
                            lambda: box.run(['/home/user/.local/bin/wefton']).stdout))
        row = next(row for row in box.ledger.document(box.program_sha)['legs']
                   if row['leg'] == 'walk.setup')
        self.assertEqual(row['program_sha256'], box.program_sha)
        program.write_text('#!/bin/sh\necho changed\n')
        with contextlib.redirect_stdout(io.StringIO()):
            box.ledger.run('walk.setup', lambda: box.run(['/home/user/.local/bin/wefton']))
        row = next(row for row in box.ledger.document(box.program_sha)['legs']
                   if row['leg'] == 'walk.setup')
        self.assertNotIn('program_sha256', row)

    def test_scope_probe_sees_cgroup_limits(self):
        # The systemd scope probe verifies MemoryMax/TasksMax/CPUQuota by
        # reading /sys/fs/cgroup; without that bind every canary reports
        # sandbox_user_scope_unavailable even though scopes work.
        if shutil.which('bwrap') is None or shutil.which('systemd-run') is None:
            self.skipTest('needs bwrap and systemd-run on PATH')
        sys.path.insert(0, str(ROOT / 'tools' / 'release'))
        import fresh_rehearsal as fr
        work = types.SimpleNamespace(boxes=scratch_dir(self, 'fresh-box-'))
        build = types.SimpleNamespace(staged=None, fake_acp=None,
                                      old_wefton=None)
        box = fr.Box(work, 'argv', build, 'http://127.0.0.1:9/',
                     '127.0.0.1:9')
        argv = box.argv
        triples = [(argv[i], argv[i + 1], argv[i + 2])
                   for i, token in enumerate(argv[:-2])
                   if token == '--ro-bind']
        self.assertIn(('--ro-bind', '/sys/fs/cgroup', '/sys/fs/cgroup'),
                      triples)
        self.assertIn('--dir', argv)
        self.assertLess(argv.index('--dir'), argv.index('/sys/fs/cgroup'))

    def test_box_runs_as_root_in_userns(self):
        # Setup trusts only root-owned system roots, and an unprivileged
        # user namespace maps a single uid, so the box runs as root
        # inside (still the invoking user outside); the borrowed user
        # bus then lives at the euid-derived path /run/user/0/bus.
        if shutil.which('bwrap') is None or shutil.which('systemd-run') is None:
            self.skipTest('needs bwrap and systemd-run on PATH')
        sys.path.insert(0, str(ROOT / 'tools' / 'release'))
        import fresh_rehearsal as fr
        work = types.SimpleNamespace(boxes=scratch_dir(self, 'fresh-box-'))
        build = types.SimpleNamespace(staged=None, fake_acp=None,
                                      old_wefton=None)
        box = fr.Box(work, 'argv', build, 'http://127.0.0.1:9/',
                     '127.0.0.1:9')
        argv = box.argv
        flat = ' '.join(argv)
        self.assertIn('--uid 0 --gid 0', flat)
        triples = [(argv[i], argv[i + 1], argv[i + 2])
                   for i, token in enumerate(argv[:-2])
                   if token == '--ro-bind']
        self.assertIn(
            ('--ro-bind', f'/run/user/{os.getuid()}/bus', '/run/user/0/bus'),
            triples)
        self.assertEqual(box.env['XDG_RUNTIME_DIR'], '/run/user/0')

    def test_box_keeps_caps_for_nested_sandbox(self):
        # bwrap drops all capabilities; the sandbox canary and the
        # community probes run bwrap nested inside the box, which needs
        # CAP_SYS_ADMIN for namespaces and CAP_NET_ADMIN for the new
        # network namespace's loopback (both contained in the user
        # namespace). One cap per flag: a comma list keeps only the first.
        if shutil.which('bwrap') is None or shutil.which('systemd-run') is None:
            self.skipTest('needs bwrap and systemd-run on PATH')
        sys.path.insert(0, str(ROOT / 'tools' / 'release'))
        import fresh_rehearsal as fr
        work = types.SimpleNamespace(boxes=scratch_dir(self, 'fresh-box-'))
        build = types.SimpleNamespace(staged=None, fake_acp=None,
                                      old_wefton=None)
        box = fr.Box(work, 'argv', build, 'http://127.0.0.1:9/',
                     '127.0.0.1:9')
        argv = box.argv
        pairs = [(argv[i], argv[i + 1]) for i, token in enumerate(argv[:-1])
                 if token == '--cap-add']
        self.assertIn(('--cap-add', 'CAP_SYS_ADMIN'), pairs)
        self.assertIn(('--cap-add', 'CAP_NET_ADMIN'), pairs)
        for _, caps in pairs:
            self.assertNotIn(',', caps)

    def test_box_masks_binfmt_misc(self):
        # The box shares the host's /proc, whose binfmt_misc would make
        # the box look like a WSL distro (and earn distro advice that is
        # wrong for a container); it is masked away.
        if shutil.which('bwrap') is None or shutil.which('systemd-run') is None:
            self.skipTest('needs bwrap and systemd-run on PATH')
        sys.path.insert(0, str(ROOT / 'tools' / 'release'))
        import fresh_rehearsal as fr
        work = types.SimpleNamespace(boxes=scratch_dir(self, 'fresh-box-'))
        build = types.SimpleNamespace(staged=None, fake_acp=None,
                                      old_wefton=None)
        box = fr.Box(work, 'argv', build, 'http://127.0.0.1:9/',
                     '127.0.0.1:9')
        argv = box.argv
        pairs = [(argv[i], argv[i + 1]) for i, token in enumerate(argv[:-1])
                 if token == '--tmpfs']
        self.assertIn(('--tmpfs', '/proc/sys/fs/binfmt_misc'), pairs)

    def test_box_stages_machine_id(self):
        # Community admissions bind the machine id; without
        # /etc/machine-id the record cannot round-trip and add fails.
        if shutil.which('bwrap') is None or shutil.which('systemd-run') is None:
            self.skipTest('needs bwrap and systemd-run on PATH')
        if not pathlib.Path('/etc/machine-id').is_file():
            self.skipTest('needs a host /etc/machine-id')
        sys.path.insert(0, str(ROOT / 'tools' / 'release'))
        import fresh_rehearsal as fr
        work = types.SimpleNamespace(boxes=scratch_dir(self, 'fresh-box-'))
        build = types.SimpleNamespace(staged=None, fake_acp=None,
                                      old_wefton=None)
        box = fr.Box(work, 'argv', build, 'http://127.0.0.1:9/',
                     '127.0.0.1:9')
        staged = box.dir / 'etc' / 'machine-id'
        self.assertTrue(staged.is_file())
        value = staged.read_text().strip()
        self.assertEqual(len(value), 32)
        self.assertTrue(all(c in '0123456789abcdef' for c in value))


class TestStageSysroot(unittest.TestCase):
    def test_copy_is_box_owned_and_runs(self):
        # The staged bwrap copy is owned by box root (host-root files
        # show as nobody inside) and runs, so the turn's outer probe
        # trusts it like a real machine's.
        fr = import_rehearsal()
        box = make_box(self, fr)
        fr.stage_sysroot(box, strict=True)
        copy = os.path.join(box.host_home, 'stubs', 'sysroot', 'bin',
                            'bwrap')
        self.assertTrue(os.path.isfile(copy))
        self.assertEqual(os.stat(copy).st_uid, os.getuid())
        version = box.sh('/home/user/stubs/sysroot/bin/bwrap --version')
        self.assertEqual(version.returncode, 0, version.stderr[-300:])
        owned = box.sh('stat -c %u /home/user/stubs/sysroot/bin/bwrap || '
                       'python3 -c "import os; '
                       'print(os.stat(\'/home/user/stubs/sysroot/bin/bwrap\').st_uid)"')
        self.assertEqual(owned.stdout.strip(), '0')


class TestLastJson(unittest.TestCase):
    def test_pretty_and_single_line_documents(self):
        # status prints pretty multi-line JSON; other commands mix
        # progress lines with one JSON line; both must parse.
        fr = import_rehearsal()
        pretty = '{\n  "ready": true,\n  "projects": 2\n}\n'
        self.assertEqual(fr.last_json(pretty),
                         {'ready': True, 'projects': 2})
        mixed = 'run one\n{"ok": true}\n'
        self.assertEqual(fr.last_json(mixed), {'ok': True})
        with self.assertRaises(fr.Fail):
            fr.last_json('no json here\n')


def import_rehearsal():
    sys.path.insert(0, str(ROOT / 'tools' / 'release'))
    import fresh_rehearsal as fr
    return fr


def make_box(test, fr, name='argv', **kwargs):
    if shutil.which('bwrap') is None or shutil.which('systemd-run') is None:
        test.skipTest('needs bwrap and systemd-run on PATH')
    if not pathlib.Path('/etc/machine-id').is_file():
        test.skipTest('needs a host /etc/machine-id')
    work = types.SimpleNamespace(boxes=scratch_dir(test, 'fresh-box-'))
    build = types.SimpleNamespace(staged=None, fake_acp=None,
                                  old_wefton=None)
    return fr.Box(work, name, build, 'http://127.0.0.1:9/',
                  '127.0.0.1:9', **kwargs)


class TestReportCarriesEpoch(unittest.TestCase):
    def test_report_passes_the_current_assignment_epoch(self):
        fr = import_rehearsal()
        walk = fr.Walk(None, None)
        walk.task_id = 'task'
        walk.worker = 'worker'
        walk.task_record = mock.Mock(return_value={'ownerEpoch': 7})
        walk.committed_change = mock.Mock(return_value='a' * 40)
        walk.check = mock.Mock()
        walk.prove_report = mock.Mock()
        walk.report()
        walk.check.assert_called_once()
        args = walk.check.call_args.args[0]
        self.assertEqual(args[:3], ['task', 'report', 'task'])
        self.assertEqual(args.count('--owner-epoch'), 1)
        self.assertEqual(args[args.index('--owner-epoch') + 1], '7')


class TestCheckDenied(unittest.TestCase):
    def test_shared_data_target_passes_while_tools_still_fail(self):
        # The box binds the product data dir at a path whose basename
        # is `wefton` by design; the deny check lets exactly that
        # target through and still refuses every build tool.
        fr = import_rehearsal()
        fr.check_denied([fr.SHARED_DATA_TARGET])
        fr.check_denied(['/home/user/work/repo', '/usr/bin/git'])
        for tool in ('cargo', 'rustc', 'wefton', 'codex', 'node'):
            with self.assertRaises(fr.Fail, msg=tool):
                fr.check_denied([f'/opt/x/{tool}'])
        with self.assertRaises(fr.Fail):
            fr.check_denied(['/home/user/.cargo/bin/sh'])
        with self.assertRaises(fr.Fail):
            fr.check_denied(['/home/user/stubs/wefton'])


class TestBackToOld(unittest.TestCase):
    OLD_LINE = 'error: storage I/O failed (reason=schema_too_new)'

    def test_refusal_is_one_sentence_with_the_reason(self):
        fr = import_rehearsal()
        back = types.SimpleNamespace(returncode=1, stdout='',
                                     stderr=self.OLD_LINE + '\n')
        self.assertIn('refused', fr.check_back_to_old(back))

    def test_opening_new_touched_data_is_refused(self):
        fr = import_rehearsal()
        back = types.SimpleNamespace(returncode=0, stdout='{"projects": 2}',
                                     stderr='')
        with self.assertRaises(fr.Fail):
            fr.check_back_to_old(back)

    def test_refusal_without_the_reason_is_unclear(self):
        fr = import_rehearsal()
        back = types.SimpleNamespace(returncode=1, stdout='',
                                     stderr='error: something broke\n')
        with self.assertRaises(fr.Fail):
            fr.check_back_to_old(back)

    def test_multiline_refusal_is_not_one_sentence(self):
        fr = import_rehearsal()
        back = types.SimpleNamespace(
            returncode=1, stdout='',
            stderr=self.OLD_LINE + '\nnote: extra line\n')
        with self.assertRaises(fr.Fail):
            fr.check_back_to_old(back)


class TestBoxBusAndEnv(unittest.TestCase):
    def test_box_binds_only_the_user_bus_and_manager(self):
        # The box borrows the user bus plus the manager's private
        # socket (scope requests need both), never the whole
        # per-user runtime dir with its other sockets.
        fr = import_rehearsal()
        bus = f'/run/user/{os.getuid()}/bus'
        private = f'/run/user/{os.getuid()}/systemd/private'
        if not os.path.exists(bus) or not os.path.exists(private):
            self.skipTest('needs a host user bus and manager')
        box = make_box(self, fr)
        triples = [(box.argv[i], box.argv[i + 1], box.argv[i + 2])
                   for i, token in enumerate(box.argv[:-2])
                   if token == '--ro-bind']
        self.assertIn(('--ro-bind', bus, '/run/user/0/bus'), triples)
        self.assertIn(('--ro-bind', private, '/run/user/0/systemd/private'),
                      triples)
        for _, source, _ in triples:
            self.assertNotEqual(source, f'/run/user/{os.getuid()}')

    def test_scope_probe_reaches_the_user_manager(self):
        # The walk showed setup failing with only the bus bound
        # ("Failed to connect to user scope bus via local
        # transport"); a scope request from the box must succeed.
        probe = subprocess.run(
            ['systemd-run', '--user', '--scope', '--quiet', 'true'],
            capture_output=True, timeout=60)
        if probe.returncode != 0:
            self.skipTest('needs a host user manager for scopes')
        fr = import_rehearsal()
        box = make_box(self, fr)
        scoped = box.sh('systemd-run --user --scope --quiet true')
        self.assertEqual(scoped.returncode, 0, scoped.stderr[-500:])

    def test_box_keeps_default_runner_auto_start(self):
        # The rehearsal walks a fresh install as it ships; forcing
        # the runner switch off would mask default auto-start.
        fr = import_rehearsal()
        box = make_box(self, fr)
        self.assertNotIn('WEFTON_RUNNER_AUTO_START', box.env)


class TestPackagingKeyId(unittest.TestCase):
    def test_test_in_key_body_does_not_pass_the_id_check(self):
        # Only the key id (before the colon) may say `test`; a
        # production-named id with `test` in the base64 body fails.
        folder = scratch_dir(self, 'wefton-fresh-keyid-')
        release = folder / 'wefton-9.9.9-x86_64-unknown-linux-gnu'
        (release / 'bin').mkdir(parents=True)
        env = dict(os.environ,
                   WEFTON_RELEASE_TEST_KEY='prod-looking:dGVzdA==')
        package = subprocess.run(
            ['sh', str(ROOT / 'scripts/package-release.sh'),
             str(release), str(folder / 'dist')],
            capture_output=True, text=True, timeout=120, cwd=ROOT, env=env)
        self.assertNotEqual(package.returncode, 0)
        self.assertIn('A test key id must say', package.stderr)


class TestMuseStandIn(unittest.TestCase):
    def test_bytes_come_from_the_test_tree_stand_in(self):
        # The vendor stand-in is the test tree's rehearsal_vendor.py
        # with the recorded muse frames and the version line staged
        # in, byte-identical between runs; no marker may be left over.
        fr = import_rehearsal()
        first = fr.muse_stand_in_bytes()
        self.assertEqual(first, fr.muse_stand_in_bytes())
        text = first.decode()
        self.assertTrue(text.startswith('#!/usr/bin/python3'))
        self.assertIn('"%s"' % fr.MUSE_STAND_IN_LINE, text)
        self.assertIn('run_output_delta', text)
        self.assertIn('run_terminal', text)
        self.assertNotIn('MUSE_FRAMES', text)
        self.assertNotIn('VERSION_LINE', text)

    def test_stand_in_answers_version_and_a_muse_turn(self):
        # The staged bytes run: --version prints the row's version,
        # and a muse turn answers with framed verdict words.
        fr = import_rehearsal()
        folder = scratch_dir(self, 'wefton-fresh-standin-run-')
        program = folder / 'muse'
        program.write_bytes(fr.muse_stand_in_bytes())
        program.chmod(0o755)
        version = subprocess.run([str(program), '--version'],
                                 capture_output=True, text=True, timeout=60)
        self.assertEqual(version.returncode, 0, version.stderr[-500:])
        self.assertIn(fr.MUSE_STAND_IN_VERSION, version.stdout)
        prompt = folder / 'prompt.md'
        prompt.write_text('judge the change\n')
        turned = subprocess.run(
            [str(program), 'exec', '--json', '--prompt-file', str(prompt)],
            capture_output=True, text=True, timeout=60, cwd=folder)
        self.assertEqual(turned.returncode, 0, turned.stderr[-500:])
        self.assertIn('VERDICT', turned.stdout)


class TestStopRunner(unittest.TestCase):
    def test_stop_names_the_project(self):
        # The runner stops by project id, as the person would.
        fr = import_rehearsal()
        seen = []

        class FakeBox:
            def run(self, argv, **kwargs):
                seen.append(argv)
                return types.SimpleNamespace(returncode=0, stdout='{}',
                                             stderr='')

        walk = fr.Walk(FakeBox(), None)
        walk.project_id = 'proj_x'
        walk.stop_runner()
        self.assertEqual(len(seen), 1)
        stopped = seen[0]
        self.assertEqual(stopped[1:3], ['runner', 'stop'])
        self.assertEqual(stopped[stopped.index('--project') + 1], 'proj_x')

    def test_stop_skips_without_project(self):
        fr = import_rehearsal()

        class FakeBox:
            def run(self, argv, **kwargs):
                raise AssertionError('no command expected')

        walk = fr.Walk(FakeBox(), None)
        walk.stop_runner()

    def test_quiet_swallows_a_failed_stop(self):
        # Cleanup must not mask the failure being handled.
        fr = import_rehearsal()

        class FakeBox:
            def run(self, argv, **kwargs):
                return types.SimpleNamespace(returncode=1, stdout='',
                                             stderr='nope')

        walk = fr.Walk(FakeBox(), None)
        walk.project_id = 'proj_x'
        walk.stop_runner_quiet()


class TestSetupRepair(unittest.TestCase):
    def test_only_the_doctor_named_permission_repair_is_applied(self):
        fr = import_rehearsal()

        class Box:
            def __init__(self, fix):
                self.fix = fix
                self.calls = []
                self.shell = []
            def run(self, argv, **_kwargs):
                self.calls.append(argv)
                fault = {'code': 'data_dir_mode', 'fix': {'en': self.fix}}
                return types.SimpleNamespace(returncode=1, stdout=json.dumps({'platform_faults': [fault]}), stderr='')
            def sh(self, script):
                self.shell.append(script)
                return types.SimpleNamespace(returncode=0, stdout='', stderr='')

        wrong = Box('Use a different data folder.')
        fr.Walk(wrong, None).setup_run(['--defaults'])
        self.assertEqual(wrong.shell, [])
        self.assertEqual(len(wrong.calls), 1)
        named = Box('Run `chmod 700 <data dir>` and rerun `wefton setup`.')
        fr.Walk(named, None).setup_run(['--defaults'])
        self.assertEqual(len(named.shell), 1)
        self.assertEqual(len(named.calls), 2)


class TestUninstallPlan(unittest.TestCase):
    def test_uninstall_does_not_prove_an_unverified_named_leftover(self):
        fr = import_rehearsal()
        leftover = '/home/user/.local/share/unexpected'

        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        data = pathlib.Path(tmp.name)
        program = data / 'bin' / 'wefton'
        program.parent.mkdir()
        program.touch()
        folder = data / 'data'
        folder.mkdir()
        (folder / 'installed').write_text('record')

        class Box:
            def host(self, path): return folder if path == fr.SHARED_DATA_TARGET else program
            def run(self, argv, **_kwargs):
                if '--yes' in argv:
                    program.unlink()
                    return types.SimpleNamespace(returncode=0, stdout='{"applied":true,"failed":[]}', stderr='')
                plan = {'applied': False, 'planId': 'p',
                        'leftOver': [{'path': leftover, 'why': 'unverified'}]}
                return types.SimpleNamespace(returncode=0, stdout=json.dumps(plan), stderr='')
            def sh(self, _script):
                return types.SimpleNamespace(returncode=0, stdout='./.local/share/unexpected\0', stderr='')

        with self.assertRaisesRegex(fr.NotRun, 'unverified named leftovers'):
            fr.Walk(Box(), None).uninstall()

    def test_uninstall_cannot_pass_by_deleting_project_data(self):
        fr = import_rehearsal()
        with tempfile.TemporaryDirectory() as tmp:
            program = pathlib.Path(tmp) / 'wefton'
            program.touch()
            data = pathlib.Path(tmp) / 'data'
            data.mkdir()
            (data / 'installed').touch()
            project = data / 'project-note'
            project.write_text('keep')

            class Box:
                def host(self, path):
                    return data if path == fr.SHARED_DATA_TARGET else program

                def run(self, argv, **_kwargs):
                    if '--yes' in argv:
                        program.unlink()
                        project.unlink()
                        result = {'applied': True, 'failed': []}
                    else:
                        result = {'applied': False, 'planId': 'p'}
                    return types.SimpleNamespace(returncode=0, stdout=json.dumps(result), stderr='')

            with self.assertRaisesRegex(fr.Fail, 'changed the data folder'):
                fr.Walk(Box(), None).uninstall()

    def test_oversized_home_listing_is_not_accepted(self):
        fr = import_rehearsal()

        class Absent:
            def exists(self): return False

        class Box:
            def host(self, _path): return Absent()
            def sh(self, _script):
                return types.SimpleNamespace(returncode=0, stdout='x' * 1_000_001, stderr='')

        with self.assertRaisesRegex(fr.NotRun, 'listing exceeded'):
            fr.Walk(Box(), None).prove_uninstalled({}, set())

    def test_uninstall_refuses_when_the_home_scan_fails(self):
        fr = import_rehearsal()

        class Absent:
            def exists(self): return False

        with tempfile.TemporaryDirectory() as tmp:
            class Box:
                def host(self, _path): return Absent()
                def sh(self, script):
                    script = script.replace('cd /home/user', 'cd ' + shlex.quote(tmp))
                    script = script.replace('find . -mindepth 1', 'find ./missing -mindepth 1')
                    return subprocess.run(['/bin/sh', '-c', script], capture_output=True,
                                          text=True, timeout=10)

            with self.assertRaises(fr.Fail):
                fr.Walk(Box(), None).prove_uninstalled({}, set())

    def test_removed_path_is_one_shell_argument(self):
        fr = import_rehearsal()
        path = '/home/user/a "quoted" name'
        with tempfile.TemporaryDirectory() as tmp:
            class Box:
                def __init__(self):
                    self.commands = []

                def host(self, _path):
                    return pathlib.Path(tmp) / 'gone'

                def sh(self, script):
                    self.commands.append(script)
                    return types.SimpleNamespace(returncode=0, stdout='', stderr='')

            box = Box()
            fr.Walk(box, None).prove_uninstalled({'remove': [{'path': path}]}, set())
            self.assertEqual(shlex.split(box.commands[0]), ['test', '!', '-e', path, '&&', 'test', '!', '-L', path])


class TestKillIsProven(unittest.TestCase):
    """The kill counts only when the program was stopped in the middle."""

    def start(self, fr, script, program):
        parent = ('import subprocess, sys; subprocess.run([sys.argv[1], "-c", '
                  'sys.argv[2]], executable="/bin/sh")')
        proc = subprocess.Popen([sys.executable, '-c', parent, program, script])
        self.addCleanup(proc.wait, 60)
        return proc

    def test_a_program_in_the_middle_is_killed_and_seen_dead(self):
        fr = import_rehearsal()
        folder = scratch_dir(self, 'fresh-kill-')
        program = f'{folder}/program'
        proc = self.start(fr, f'echo a > {folder}/out; sleep 30; '
                          f'echo end > {folder}/end', program)
        self.assertTrue(fr.kill_midway(proc, program, folder,
                                       fr.tree_state(folder), seconds=60))
        proc.wait(timeout=60)
        self.assertFalse((folder / 'end').exists())

    def test_a_program_that_finishes_first_is_not_a_kill(self):
        fr = import_rehearsal()
        folder = scratch_dir(self, 'fresh-kill-')
        program = f'{folder}/program'
        proc = self.start(fr, 'true', program)
        proc.wait(timeout=60)
        self.assertFalse(fr.kill_midway(proc, program, folder,
                                        fr.tree_state(folder), seconds=60))

    def test_a_program_that_writes_nothing_is_not_killed(self):
        fr = import_rehearsal()
        folder = scratch_dir(self, 'fresh-kill-')
        program = f'{folder}/program'
        proc = self.start(fr, 'sleep 1', program)
        self.assertFalse(fr.kill_midway(proc, program, folder,
                                        fr.tree_state(folder), seconds=60))
        self.assertEqual(proc.wait(timeout=60), 0)

    def test_an_unproven_kill_leaves_the_leg_not_run(self):
        fr = import_rehearsal()
        folder = scratch_dir(self, 'fresh-kill-')

        class Box:
            def host(self, path):
                return folder

            def popen(self, argv):
                return subprocess.Popen(['/bin/sh', '-c', 'exit 0'])

        walk = fr.Walk(Box(), None)
        walk.fault = fr.KillFault('setup')
        with self.assertRaises(fr.NotRun):
            walk.cmd(['setup'])
        self.assertFalse(walk.fault.proven)


class TestFullDiskIsProven(unittest.TestCase):
    def run_fault(self, returncode, stderr):
        fr = import_rehearsal()
        calls = []

        class Box:
            def fill_disk(self):
                calls.append('fill')

            def free_disk(self):
                calls.append('free')

            def run(self, argv, **kwargs):
                return types.SimpleNamespace(returncode=returncode,
                                             stdout='', stderr=stderr)

        walk = fr.Walk(Box(), None)
        walk.fault = fr.DiskFault('setup')
        try:
            walk.cmd(['setup'])
        except fr.NotRun:
            return False, calls
        return walk.fault.proven, calls

    def test_only_the_products_full_disk_answer_counts(self):
        self.assertEqual(self.run_fault(1, 'No space left on device'),
                         (True, ['fill', 'free']))
        for returncode, answer in ((0, 'No space left on device'),
                                   (1, 'storage I/O failed'), (0, '')):
            with self.subTest(answer=answer, returncode=returncode):
                self.assertEqual(self.run_fault(returncode, answer),
                                 (False, ['fill', 'free']))

    def test_timeout_on_full_disk_is_not_run_and_frees_space(self):
        fr = import_rehearsal()
        calls = []

        class Box:
            def fill_disk(self):
                calls.append('fill')

            def free_disk(self):
                calls.append('free')

            def run(self, argv, **kwargs):
                raise fr.Fail('no answer within the deadline')

        walk = fr.Walk(Box(), None)
        walk.fault = fr.DiskFault('setup')
        with self.assertRaises(fr.NotRun):
            walk.cmd(['setup'])
        self.assertFalse(walk.fault.proven)
        self.assertEqual(calls, ['fill', 'free'])


class TestReportCarriesEpoch(unittest.TestCase):
    def test_report_uses_current_assignment_epoch(self):
        fr = import_rehearsal()
        walk = fr.Walk(object(), None)
        walk.worker = 'worker'
        walk.task_id = 'task_one'
        walk.committed_change = lambda: 'abc123'
        for assignment, expected in [({'ownerEpoch': 17}, '17'), ({}, '0')]:
            with self.subTest(assignment=assignment):
                walk.task_record = mock.Mock(side_effect=[
                    assignment, {'state': 'REPORTED', 'reportedArtifacts': ['abc123']}])
                walk.check = mock.Mock()
                walk.report()
                walk.check.assert_called_once()
                args = walk.check.call_args.args[0]
                self.assertEqual(args[:3], ['task', 'report', 'task_one'])
                self.assertEqual(args.count('--owner-epoch'), 1)
                self.assertEqual(args[args.index('--owner-epoch') + 1], expected)


class TestTurnWaitsForBusy(unittest.TestCase):
    """A turn the lingering runner already runs is waited for, not failed."""

    def run_turn(self, checks, words, ticks):
        fr = import_rehearsal()
        walk = fr.Walk(object(), None)
        calls = []
        check_iter = iter(checks)
        word_iter = iter(words)

        def check(args, kind='wefton'):
            calls.append(' '.join(args[:2]))
            outcome = next(check_iter)
            if isinstance(outcome, str):
                raise fr.Fail(f'session run failed: {outcome}')
            return outcome

        walk.check = check
        walk.word_in_worktree = lambda: next(word_iter)
        with mock.patch.object(fr.time, 'monotonic',
                               side_effect=ticks), \
                mock.patch.object(fr.time, 'sleep') as slept:
            walk.run_turn_until_free()
        return calls, slept.call_count

    def test_busy_then_word_returns_without_a_second_run(self):
        calls, _ = self.run_turn(
            ['agent_busy: another turn holds the lock'], [False, True],
            [1000, 1000])
        self.assertEqual(calls, ['session run'])

    def test_busy_then_success_runs_again(self):
        calls, slept = self.run_turn(
            ['agent_busy: another turn holds the lock', object()],
            [False, False], [1000, 1000])
        self.assertEqual(calls, ['session run', 'session run'])
        self.assertEqual(slept, 1)

    def test_empty_queue_after_finished_work_returns(self):
        # The killed run had already written the word; the retry finds
        # nothing left to do, which is the proof, not a failure.
        calls, _ = self.run_turn(['session_message_unavailable: gone'],
                                 [False, True], [1000])
        self.assertEqual(calls, ['session run'])

    def test_empty_queue_without_the_word_raises(self):
        # The message is really lost: the turn never happened.
        with self.assertRaises(Exception) as raised:
            self.run_turn(['session_message_unavailable: gone'],
                          [False, False], [1000])
        self.assertIn('session_message_unavailable', str(raised.exception))

    def test_busy_past_the_deadline_raises(self):
        with self.assertRaises(Exception) as raised:
            self.run_turn(['agent_busy: stuck'], [False], [1000, 1181])
        self.assertIn('agent_busy', str(raised.exception))

    def test_other_errors_raise_without_waiting(self):
        # The full-disk fault's answer still fails fast, never retried.
        fr = import_rehearsal()
        walk = fr.Walk(object(), None)

        def check(args, kind='wefton'):
            raise fr.Fail('session run failed: No space left on device')

        walk.check = check
        walk.word_in_worktree = lambda: False
        with mock.patch.object(fr.time, 'sleep') as slept:
            with self.assertRaises(fr.Fail):
                walk.run_turn_until_free()
        slept.assert_not_called()


class TestNetfsRefusal(unittest.TestCase):
    def refusal(self, fr, message):
        class Walk:
            def stage_answers(self):
                pass

            def cmd(self, args, kind='wefton', **kwargs):
                return types.SimpleNamespace(returncode=1, stdout='{}',
                                             stderr='no_runtime_probed')

            def project(self):
                if message:
                    raise fr.Fail(message)

        fr.assert_netfs_refusal(Walk())

    def test_project_refusal_counts_when_setup_failed(self):
        fr = import_rehearsal()
        self.refusal(fr, 'project open failed: lock_filesystem_unsupported, '
                     'pass --data-dir <local folder>')

    def test_windows_drive_refusal_counts_with_its_repair(self):
        fr = import_rehearsal()
        self.refusal(fr, 'the data directory must stay on the Linux side; '
                     'pass a Linux path such as /home/user/.local/share/wefton')

    def test_silent_success_is_not_a_refusal(self):
        fr = import_rehearsal()
        with self.assertRaises(fr.Fail):
            self.refusal(fr, '')


class TestSeenByNobody(unittest.TestCase):
    def test_a_room_that_cannot_run_is_not_run_not_passed(self):
        fr = import_rehearsal()
        ledger = fr.Ledger()
        legs = fr.Legs(ledger, None, None, None)
        legs.kernel = '6.8.0-generic'
        with contextlib.redirect_stdout(io.StringIO()):
            ledger.run('preflight.wsl', legs.wsl)
            ledger.run('preflight.network_filesystem', legs.network_filesystem)
        self.assertEqual(ledger.get('preflight.wsl'), 'NOT RUN')
        self.assertEqual(ledger.get('preflight.network_filesystem'), 'NOT RUN')

    def test_unselected_legs_keep_the_whole_from_passing(self):
        fr = import_rehearsal()
        rehearsal = fr.Rehearsal(str(scratch_dir(self, 'fresh-only-')),
                                 ['preflight'], '', False)
        rehearsal.run_legs = lambda: None
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(rehearsal.run(), 1)


if __name__ == '__main__':
    unittest.main()
