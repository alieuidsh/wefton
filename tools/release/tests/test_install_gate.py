"""Run the documented release checks with local files and stand-ins."""

import hashlib
import pathlib
import subprocess
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
ORIGIN = 'https://github.com/alieuidsh/wefton/releases/latest/download'
VERSION = '0.1.0'
ARCHIVE = f'wefton-{VERSION}-x86_64-unknown-linux-gnu.tar.gz'
READMES = ('README.md', 'README.zh-TW.md')
INSTALL = ('INSTALL_FOR_AGENTS.md',)
VERIFY = ('docs/release-verification.md', 'docs/release-verification.zh-TW.md')
ARTIFACTS = (ARCHIVE, 'install.sh', 'runtime-list.json')
QUICK = f'''(cd "$(mktemp -d)" &&
  U={ORIGIN} &&
  curl -fsSLO "$U/install.sh" && curl -fsSLO "$U/SHA256SUMS" &&
  sha256sum --check --ignore-missing SHA256SUMS &&
  sh install.sh)
'''


def block(name):
    return next(part.split('```', 1)[0] for part in
                (ROOT / name).read_text().split('```sh\n')[1:]
                if '_SUM=$(awk' in part.split('```', 1)[0])


OWNER_STEPS = (ROOT.parent / 'OWNER-RELEASE.md',)
HAVE_OWNER = OWNER_STEPS[0].is_file()
NEEDS_OWNER = 'needs OWNER-RELEASE.md next to the checkout'


def owner_block(step):
    """The ```sh fence with the checksum check under the owner's `## N.`
    heading (steps may hold other fences too)."""
    text = OWNER_STEPS[0].read_text()
    head = f'## {step}.'
    start = text.index(head)
    end = text.index('## ', start + len(head))
    section = text[start:end]
    return next(part.split('```', 1)[0] for part in section.split('```sh\n')[1:]
                if 'sha256sum --check' in part.split('```', 1)[0])


def core_and_tail(text):
    """The check core (first `*_SUM` line through `sha256sum --check`) and
    everything after it. Preambles differ (curl vs handover); the core and
    the tail must be one form for all."""
    lines = text.splitlines()
    first = next(i for i, line in enumerate(lines) if '_SUM=$(awk' in line)
    check = next(i for i, line in enumerate(lines) if 'sha256sum --check' in line)
    return '\n'.join(lines[first:check + 1]), '\n'.join(lines[check + 1:])


@unittest.skipUnless(sys.platform == 'linux', 'requires GNU sha256sum')
class InstallGate(unittest.TestCase):
    def run_text(self, script, manifest=None, changed=None, empty_manifest=False):
        with tempfile.TemporaryDirectory(prefix='install-gate-') as temp:
            root = pathlib.Path(temp)
            release, home, bin_dir = (root / part for part in ('release', 'home', 'bin'))
            for folder in (release, home, bin_dir):
                folder.mkdir()
            (release / ARCHIVE).write_bytes(b'archive fixture')
            (release / 'install.sh').write_text('#!/bin/sh\nprintf "%s\\n" INSTALLER-RAN\n')
            (release / 'runtime-list.json').write_text('{}')
            gh = bin_dir / 'gh'
            gh.write_text('#!/bin/sh\nprintf "ATTESTED %s\\n" "$3"\n')
            gh.chmod(0o755)
            sums = {file: f'{hashlib.sha256((release / file).read_bytes()).hexdigest()}  {file}\n'
                    for file in ARTIFACTS}
            if empty_manifest:
                (release / 'SHA256SUMS').write_text('')
            else:
                names = ARTIFACTS if manifest is None else manifest
                (release / 'SHA256SUMS').write_text(''.join(sums[file] for file in names))
            if changed:
                (release / changed).write_bytes(b'changed bytes')
            # Keep the download destination separate from the deliberately
            # damaged release. Never let a new URL fall through to real curl.
            curl = bin_dir / 'curl'
            curl.write_text("""#!/bin/sh
for url do :; done
case "$url" in
    ORIGIN/*|PINNED/*) ;;
    *) exit 2 ;;
esac
file=${url##*/}
case "$file" in
    SHA256SUMS|install.sh|runtime-list.json|ARCHIVE) ;;
    *) exit 2 ;;
esac
case "$1" in
    -fsSL) cat "$FIXTURE/$file" ;;
    -fsSLO) cp "$FIXTURE/$file" "$file" ;;
    -q) while [ "$#" -gt 2 ] && [ "$1" != -o ]; do shift; done
        [ "$1" = -o ] && [ "$2" = "$file" ] && cp "$FIXTURE/$file" "$2" ;;
    *) exit 2 ;;
esac
""".replace('ORIGIN', ORIGIN).replace('ARCHIVE', ARCHIVE).replace(
                'PINNED', ORIGIN.replace('latest/download', 'download/v' + VERSION)))
            curl.chmod(0o755)
            script = script.replace('<version>', VERSION)
            cwd = release if 'curl ' not in script else home
            return subprocess.run(['sh', '-c', script], cwd=cwd, text=True,
                                  env={'FIXTURE': str(release), 'HOME': str(home), 'PATH': f'{bin_dir}:/usr/bin:/bin',
                                       'LC_ALL': 'C'}, capture_output=True, timeout=30)

    def run_block(self, name, **options):
        return self.run_text(block(name), **options)

    def run_owner(self, step, **options):
        """The owner's block pointed at the fixture. Step 1 hands files
        over (`cd <dist>`); step 6 runs where the four files were put."""
        text = owner_block(step)
        if step == 1:
            text = text.replace('cd <dist> && ', '')
        return self.run_text(text, **options)

    def test_install_surfaces_use_the_same_block(self):
        # The READMEs publish the quick install: download, check, run. The
        # agent guide carries the longer form of the checksum tests below.
        for name in READMES:
            with self.subTest(name=name):
                blocks = (ROOT / name).read_text().split('```sh\n')[1:]
                commands = [b.split('```', 1)[0] for b in blocks if 'install.sh' in b]
                self.assertEqual(commands, [QUICK])
                done = self.run_text(commands[0])
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertEqual(done.stdout.splitlines(), ['install.sh: OK', 'INSTALLER-RAN'])
        for name in VERIFY:
            self.assertIn('```sh\n' + QUICK + '```', (ROOT / name).read_text(), name)
        self.assertEqual(block(VERIFY[0]), block(VERIFY[1]))

    def test_quick_install_runs_nothing_that_was_not_checked(self):
        cases = {'changed installer': {'changed': 'install.sh'},
                 'no checksum for it': {'manifest': (ARCHIVE,)},
                 'empty checksum file': {'empty_manifest': True}}
        for name, options in cases.items():
            with self.subTest(name=name):
                done = self.run_text(QUICK, **options)
                self.assertNotEqual(done.returncode, 0)
                self.assertNotIn('INSTALLER-RAN', done.stdout)
        # A failed download must end with an error, not with an empty script.
        done = self.run_text(QUICK.replace(ORIGIN, 'https://example.invalid'))
        self.assertNotEqual(done.returncode, 0)
        self.assertNotIn('INSTALLER-RAN', done.stdout)

    @unittest.skipUnless(HAVE_OWNER, NEEDS_OWNER)
    def test_owner_steps_use_the_same_check_core_and_tail(self):
        install_core, install_tail = core_and_tail(block(INSTALL[0]))
        verify_core, verify_tail = core_and_tail(block(VERIFY[0]))
        owner_core, owner_tail = core_and_tail(owner_block(1))
        self.assertEqual(owner_core, install_core)
        self.assertEqual(owner_tail, install_tail)
        owner_core, owner_tail = core_and_tail(owner_block(6))
        self.assertEqual(owner_core, verify_core)
        # The handover verifies only. The public guide then installs.
        self.assertEqual(owner_tail + ' &&\n' + install_tail, verify_tail)

    def test_every_step_is_joined_so_a_failure_stops_everything(self):
        texts = [block(name) for name in INSTALL + VERIFY]
        if HAVE_OWNER:
            texts += [owner_block(1), owner_block(6)]
        for text in texts:
            lines = [line for line in text.splitlines() if line.strip()]
            in_loop = False
            for line in lines[:-1]:
                stripped = line.strip()
                if stripped.startswith('for '):
                    in_loop = True
                if in_loop or stripped in ('do', 'done'):
                    in_loop = stripped != 'done'
                    continue
                self.assertTrue(line.rstrip().endswith('&&'), line)
            self.assertIn('sha256sum --check --strict', text)
            self.assertIn('wc -l', text)

    def test_good_folder_prints_every_ok_and_reaches_next_command(self):
        for name in INSTALL + VERIFY:
            with self.subTest(name=name):
                done = self.run_block(name)
                self.assertEqual(done.returncode, 0, done.stderr)
                files = ARTIFACTS if name in VERIFY else ARTIFACTS[:2]
                for file in files:
                    self.assertIn(f'{file}: OK', done.stdout)
                if name in VERIFY:
                    self.assertEqual([line for line in done.stdout.splitlines() if line.startswith('ATTESTED')],
                                     [f'ATTESTED {file}' for file in ARTIFACTS])
                self.assertIn('INSTALLER-RAN', done.stdout)
        for step, files, marker in ((1, ARTIFACTS[:2], 'INSTALLER-RAN'),
                                    (6, ARTIFACTS, 'ATTESTED')):
            if not HAVE_OWNER:
                continue
            with self.subTest(owner_step=step):
                done = self.run_owner(step)
                self.assertEqual(done.returncode, 0, done.stderr)
                for file in files:
                    self.assertIn(f'{file}: OK', done.stdout)
                self.assertIn(marker, done.stdout)

    def test_missing_duplicate_or_changed_files_stop_the_chain(self):
        for name, options in (
            (INSTALL[0], {'manifest': (ARCHIVE, 'runtime-list.json')}),
            (INSTALL[0], {'manifest': ARTIFACTS + ('install.sh',)}),
            (INSTALL[0], {'changed': ARCHIVE}),
            (INSTALL[0], {'changed': 'install.sh'}),
            (INSTALL[0], {'empty_manifest': True}),
            (VERIFY[0], {'manifest': ARTIFACTS[:2]}),
            (VERIFY[0], {'manifest': ARTIFACTS + ('runtime-list.json',)}),
            (VERIFY[0], {'changed': 'runtime-list.json'}),
            (VERIFY[0], {'empty_manifest': True}),
        ):
            with self.subTest(name=name, **options):
                done = self.run_block(name, **options)
                self.assertNotEqual(done.returncode, 0)
                self.assertNotIn('INSTALLER-RAN', done.stdout)
                self.assertNotIn('ATTESTED', done.stdout)

    @unittest.skipUnless(HAVE_OWNER, NEEDS_OWNER)
    def test_owner_blocks_start_nothing_on_a_bad_folder(self):
        for step, options in (
            (1, {'manifest': (ARCHIVE, 'runtime-list.json')}),
            (1, {'manifest': ARTIFACTS + ('install.sh',)}),
            (1, {'changed': ARCHIVE}),
            (1, {'changed': 'install.sh'}),
            (1, {'empty_manifest': True}),
            (6, {'manifest': ARTIFACTS[:2]}),
            (6, {'changed': 'runtime-list.json'}),
            (6, {'empty_manifest': True}),
        ):
            with self.subTest(owner_step=step, **options):
                done = self.run_owner(step, **options)
                self.assertNotEqual(done.returncode, 0)
                self.assertNotIn('INSTALLER-RAN', done.stdout)
                self.assertNotIn('ATTESTED', done.stdout)
