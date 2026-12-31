"""The test of the checker: no leg may be SEEN for a program that does nothing.

Every leg of the release list runs against three stand-ins of the program
under test, in boxes that are plain folders:

* `works` does what the leg asks for and leaves it on disk (the control:
  without it a red row would prove nothing);
* `silent` exits 0 and does nothing;
* `words` exits 0, prints what a success prints and does nothing.

The stand-in works until the leg reaches the thing it is about, so a red
row means the leg itself looked, not that an earlier step broke.
"""
import contextlib
import hashlib
import io
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import types
import unittest

from release_fixture import package_archive

ROOT = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / 'tools/release'))
import fresh_rehearsal as fr  # noqa: E402
import fresh_results as results  # noqa: E402

HOME = '/home/user'
WEFTON = f'{HOME}/.local/bin/wefton'
OLD = f'{HOME}/downloads/wefton-old'
DATA = fr.SHARED_DATA_TARGET
PROGRAM = '#!/bin/sh\n# the program of the package\n'
INSTALLER = ('mkdir -p "$HOME/.local/bin" && printf \'%s\' '
             f'"{PROGRAM}" > "$HOME/.local/bin/wefton"\n'
             'mkdir -p "$HOME/.local/share/wefton" && echo record > "$HOME/.local/share/wefton/installed"\n')
VERSION = '9.9.9'
# What a success prints, with ids no box will ever hold.
WORDS = json.dumps({
    'ok': True, 'ready': True, 'applied': True, 'id': 'proj_said',
    'agentId': 'agent_said', 'taskId': 'task_said', 'planId': 'plan_said',
    'projects': 0, 'mods': {'proj_said': {}}, 'leftOver': [], 'kept': [],
    'platform_faults': [], 'human_steps': [], 'heartbeat_s': 31,
    'wsl': {'detected': True, 'version': 2},
    'steps': [{'step': 'data_dir', 'ok': True, 'detail': 'already done'},
              {'step': 'sandbox', 'ok': True, 'detail': 'done'}],
})
WORD_LINES = (f'\nwefton {VERSION}\ngoal: docs-1 schema_too_new newer wefton '
              '較新的 wefton\n')
UBUNTU_INSTALL = ('sudo apt update && sudo apt install git curl bubblewrap '
                  'xvfb xauth dbus-daemon x11-apps at-spi2-core')
ROOM_WORDS = ('bwrap_missing sandbox_namespace_denied shell_git_missing '
              'shell_git_too_old wsl_systemd_off lock_filesystem_unsupported '
              f'{UBUNTU_INSTALL} '
              'sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git wsl.exe wsl.conf --data-dir No space left')


class Machine:
    """The state the three stand-ins share: which of them answers now."""

    def __init__(self, root, broken=None, trigger=None):
        self.root = root
        self.broken = broken          # 'silent', 'words' or None
        self.trigger = trigger        # (machine, box, program, args) -> bool
        self.active = False
        self.tripped = False
        self.schema = 1
        self.counts = {}

    def answers(self, box, program, args):
        if not self.broken or not self.active:
            return 'works'
        if not self.tripped and self.trigger(self, box, program, args):
            self.tripped = True
        return self.broken if self.tripped else 'works'


class FakeBox:
    def __init__(self, machine, name, home_dir=None, shared_data=None,
                 offline=False, data_limit=None, with_bwrap=True,
                 with_git=True, git_shim=None, wsl_distro=False):
        self.machine = machine
        self.name = name
        self.dir = machine.root / 'boxes' / name
        shutil.rmtree(self.dir, ignore_errors=True)
        (self.dir / 'stage').mkdir(parents=True)
        self.host_home = pathlib.Path(home_dir) if home_dir else self.dir / 'home'
        self.host_home.mkdir(parents=True, exist_ok=True)
        self.shared = pathlib.Path(shared_data) if shared_data else None
        self.offline = offline
        self.data_limit = data_limit
        self.broken_room = (not with_bwrap or not with_git or wsl_distro
                            or git_shim is not None)
        self.with_bwrap = with_bwrap
        self.with_git = with_git
        self.git_shim = git_shim
        self.wsl_distro = wsl_distro
        self.full = False

    # -- the box itself --------------------------------------------------

    def real(self, text):
        if self.shared is not None:
            text = text.replace(DATA, str(self.shared))
        return (text.replace(HOME, str(self.host_home))
                .replace('cd /stage', f'cd {self.dir}/stage'))

    def host(self, path):
        return pathlib.Path(self.real(str(path)))

    def same_disk(self):
        return not self.data_limit

    def close(self):
        pass

    def fill_disk(self):
        self.full = True

    def free_disk(self):
        self.full = False

    def sh(self, script, **kwargs):
        done = subprocess.run(
            ['/bin/sh', '-c', self.real(script)], capture_output=True,
            text=True, cwd=self.host_home, timeout=60,
            env={'HOME': str(self.host_home), 'PATH': '/usr/bin:/bin'})
        out = done.stdout.replace(str(self.host_home), HOME)
        return types.SimpleNamespace(returncode=done.returncode, stdout=out,
                                     stderr=done.stderr)

    def fetch(self, name):
        downloads = self.host_home / 'downloads'
        downloads.mkdir(exist_ok=True)
        content = 'x'
        if name == 'install.sh':
            mode = self.machine.answers(self, 'installer', [])
            content = INSTALLER if mode == 'works' else 'exit 0\n'
        (downloads / name).write_text(content)
        if name == 'SHA256SUMS':
            (downloads / 'package.tar.gz').write_text('x')
            digest = fr.file_sha(downloads / 'package.tar.gz')
            (downloads / name).write_text(f'{digest}  package.tar.gz\n')
        return name

    def run(self, command, seconds=300, extra_env=None):
        command = list(map(str, command))
        program = command[0]
        if program not in (WEFTON, OLD):
            raise AssertionError(f'unexpected program {command}')
        args = [a for i, a in enumerate(command[1:], 1)
                if a != '--data-dir' and command[i - 1] != '--data-dir']
        mode = self.machine.answers(self, program, args)
        if mode == 'silent':
            return done(0, '')
        if mode == 'words':
            return done(0, WORDS + WORD_LINES + ROOM_WORDS)
        return Product(self, program, extra_env).do(args)

    def run_pty(self, command, answers, seconds=120):
        result = self.run(command)
        return result.returncode, result.stdout

    def popen(self, command):
        """A real process below one of ours, named as the program."""
        mode = self.machine.answers(self, WEFTON, command[1:])
        if mode != 'works':
            return subprocess.Popen(['/bin/sh', '-c', 'exit 0'])
        data = self.host(DATA)
        script = f'mkdir -p {data} && echo started > {data}/.writing; sleep 30'
        parent = ('import subprocess, sys; subprocess.run([sys.argv[1], "-c", '
                  'sys.argv[2]], executable="/bin/sh")')
        return subprocess.Popen([sys.executable, '-c', parent, WEFTON, script])


def done(rc, stdout, stderr=''):
    return types.SimpleNamespace(returncode=rc, stdout=stdout, stderr=stderr)


class Product:
    """A working stand-in: what each command leaves on disk."""

    def __init__(self, box, program, env):
        self.box = box
        self.program = program
        self.env = env
        self.data = box.host(DATA)

    def db(self, project=None):
        folder = self.data / 'projects' / project if project else self.data
        folder.mkdir(parents=True, exist_ok=True)
        connection = sqlite3.connect(folder / 'wefton.db', timeout=30)
        connection.execute('create table if not exists records (collection '
                           'text, id text, body text, '
                           'primary key (collection, id))')
        # The product's schema, as the newer-data leg expects it: the
        # read minimum of current data is 2.
        connection.execute('create table if not exists store_meta (key text '
                           'primary key, value text not null)')
        connection.execute("insert or ignore into store_meta values "
                           "('format_read_min', '2')")
        connection.commit()
        return connection

    def put(self, collection, ident, body, project=None):
        with contextlib.closing(self.db(project)) as connection, connection:
            connection.execute('insert or replace into records values (?,?,?)',
                               (collection, ident, json.dumps(body)))

    def rows(self, collection, project=None):
        with contextlib.closing(self.db(project)) as connection:
            return {i: json.loads(b) for i, b in connection.execute(
                'select id, body from records where collection=?',
                (collection,))}

    def write(self, relative, text):
        path = self.data / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def git(self, *args, cwd):
        done_ = subprocess.run(
            ['git', '-c', 'user.name=a', '-c', 'user.email=a@invalid',
             '-c', 'commit.gpgsign=false', *args], cwd=cwd,
            capture_output=True, text=True, check=True)
        return done_.stdout.strip()

    def flag(self, args, name):
        return args[args.index(name) + 1]

    def ok(self, **body):
        return done(0, json.dumps(body))

    def do(self, args):
        if self.box.full:
            return done(1, '', 'error: No space left on device (os error 28)')
        if self.program == OLD:
            return self.old(args)
        if args[0] == '--version':
            return done(0, f'wefton {VERSION}\n')
        if (self.data / 'wefton.db').is_file():
            with contextlib.closing(self.db()) as connection:
                version = connection.execute('pragma user_version').fetchone()[0]
                if version == 99:
                    return done(1, '', 'newer wefton / 較新的 wefton')
                if args[0] != 'uninstall' and version < 2:
                    connection.execute('pragma user_version = 2')
        return getattr(self, args[0])(args[1:])

    def old(self, args):
        database = self.data / 'wefton.db'
        if database.is_file():
            with contextlib.closing(self.db()) as connection:
                if connection.execute('pragma user_version').fetchone()[0] > 1:
                    return done(1, '', 'error: newer (reason=schema_too_new)')
        return getattr(self, args[0])(args[1:])

    def setup(self, args):
        if self.box.host_home.parent == self.box.machine.root / 'net':
            return done(1, '', 'error: not set up')
        again = (self.data / 'sandbox.json').is_file()
        if not again:
            self.write('sandbox.json', '{"backend": "bubblewrap"}')
        self.write('sandbox/authority.json', '{}')
        self.put('effect-authorization', 'current', {})
        steps = [{'step': 'data_dir', 'ok': True,
                  'detail': 'already done' if again else 'done'},
                 {'step': 'sandbox', 'ok': True, 'detail': 'done'}]
        if '--runtime' not in args:
            return done(1, json.dumps({'ok': False, 'steps': steps}))
        self.write('context.json', '{}')
        self.put('model-policy', 'policy', {})
        return self.ok(ok=True, steps=steps)

    def runtime(self, args):
        if args[1] == 'add':
            self.write('runtimes/registry.json', json.dumps({'runtimes': [
                {'id': fr.STUB_RUNTIME, 'state': 'READY'}]}))
        else:
            self.write(f'logins/community/{fr.STUB_RUNTIME}/signed-in', 'x')
        return self.ok(ok=True)

    def project(self, args):
        if args[0] == 'open':
            if self.box.host_home.parent == self.box.machine.root / 'net':
                return done(1, '', 'error: lock_filesystem_unsupported; use '
                            '--data-dir')
            repo = self.flag(args, '--repo')
            ident = 'proj_' + os.urandom(8).hex()
            self.put('projects', ident,
                     {'name': self.flag(args, '--name'), 'repo': repo})
            return self.ok(id=ident)
        project = self.flag(args, '--project')
        row = self.rows('projects')[project]
        if args[1] == 'set':
            key, value = args[2].split('=')
            row[key] = int(value)
            self.put('projects', project, row)
        return self.ok(**{k: v for k, v in row.items() if k == 'heartbeat_s'})

    def library(self, args):
        if args[0] == 'add':
            self.put('library', 'docs-1', {})
        return done(0, ' '.join(self.rows('library')))

    def task(self, args):
        if args[0] == 'create' and '--example' in args:
            return done(0, 'goal: say hello\n')
        if args[0] == 'create':
            project = self.flag(args, '--project')
            ident = 'task_' + os.urandom(8).hex()
            brief = ''
            if '--brief-file' in args:
                brief = self.box.host(
                    self.flag(args, '--brief-file')).read_text()
            self.put('tasks', ident, {'state': 'OPEN', 'brief': brief},
                     project)
            return self.ok(taskId=ident)
        ident = args[1]
        for project in self.rows('projects'):
            row = self.rows('tasks', project).get(ident)
            if row:
                row.update(state='REPORTED',
                           reportedArtifacts=[self.flag(args, '--artifact')])
                self.put('tasks', ident, row, project)
                return self.ok(ok=True)
        return done(1, '', 'no such task')

    def agent(self, args):
        project = self.flag(args, '--project')
        if args[0] == 'spawn':
            name = self.flag(args, '--name')
            ident = 'agent_' + os.urandom(8).hex()
            self.put('agents', ident, {'name': name}, project)
            if name == 'worker1':
                repo = self.box.host(self.rows('projects')[project]['repo'])
                tree = self.data / 'worktrees' / project / name
                self.git('worktree', 'add', '-q', '-B', f'w-{project}',
                         str(tree), cwd=repo)
            return self.ok(id=ident)
        task = self.flag(args, '--task')
        row = self.rows('tasks', project)[task]
        row['assignee'] = self.flag(args, '--agent')
        self.put('tasks', task, row, project)
        # Like the product: the ask hands over the stored brief, and an
        # override that differs from it is refused (task_brief_conflict).
        brief = row.get('brief', '')
        if '--task-text' in args:
            supplied = self.flag(args, '--task-text')
            if supplied.strip() and supplied.strip() != brief.strip():
                return done(1, '', 'task_brief_conflict')
            text = supplied if supplied.strip() else brief
        else:
            text = brief
        # Like the product: the message carries no brief text (an
        # override travels with it, the stored brief by reference).
        self.put('messages', 'msg_ask',
                 {'text': text if '--task-text' in args else '',
                  'task': task},
                 project)
        return self.ok(taskId=task)

    def session(self, args):
        project = self.flag(args, '--project')
        # Like the product: the turn reads the stored brief of the
        # asked task. The brief's first hello is the template's; the
        # task line's hello carries the word the turn must write.
        asked = self.rows('messages', project)['msg_ask']
        said = self.rows('tasks', project)[asked['task']]['brief']
        word = said.rsplit('hello ', 1)[1].split()[0]
        tree = self.data / 'worktrees' / project / 'worker1'
        with open(tree / 'README.md', 'a') as out:
            out.write(f'hello {word}\n')
        self.git('add', 'README.md', cwd=tree)
        self.git('commit', '-q', '-m', 'say hello', cwd=tree)
        self.put('settled-replies', 'reply', {'reply': 'committed'}, project)
        return self.ok(ok=True)

    def status(self, args):
        projects = self.rows('projects')
        return self.ok(ready=True, projects=len(projects),
                       mods={ident: {} for ident in projects})

    def doctor(self, args):
        box = self.box
        fault = None
        if not box.with_bwrap:
            fault = ('bwrap_missing', UBUNTU_INSTALL)
        elif self.env:
            fault = ('sandbox_namespace_denied', 'sudo sysctl')
        elif box.git_shim is not None:
            fault = ('shell_git_too_old', 'sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git')
        elif not box.with_git:
            fault = ('shell_git_missing', UBUNTU_INSTALL)
        elif box.wsl_distro:
            fault = ('wsl_systemd_off', 'edit wsl.conf, then wsl.exe --shutdown')
        body = {'ready': not fault, 'human_steps': [], 'platform_faults': [],
                'wsl': {'detected': True, 'version': 2}}
        if fault:
            body['platform_faults'] = [{'code': fault[0], 'fix': fault[1]}]
        return done(1 if fault else 0, json.dumps(body))

    def runner(self, args):
        return self.ok(ok=True)

    def uninstall(self, args):
        if '--yes' not in args:
            return self.ok(applied=False, planId='plan_1', remove=[
                {'path': WEFTON}], leftOver=[], kept=[DATA])
        if args != ['--yes', '--plan', 'plan_1', '--json']:
            return done(2, '', 'wrong plan')
        self.box.host(WEFTON).unlink()
        return self.ok(applied=True, failed=[])


# -- what "the thing the leg is about" is, per leg ---------------------------

def command(*words):
    return lambda machine, box, program, args: args[:len(words)] == list(words)


def nth(count, match):
    def trigger(machine, box, program, args):
        if not match(machine, box, program, args):
            return False
        machine.counts['n'] = machine.counts.get('n', 0) + 1
        return machine.counts['n'] >= count
    return trigger


def installer(machine, box, program, args):
    return program == 'installer'


def new_program(machine, box, program, args):
    return program == WEFTON and box.name == 'compat-new'


def broken_room(machine, box, program, args):
    return box.broken_room and args[:1] == ['doctor']


def in_box(name, *words):
    return lambda machine, box, program, args: (
        box.name == name and args[:len(words)] == list(words))


TRIGGERS = {
    'walk.install': installer,
    'walk.setup': command('setup'),
    'walk.add_runtime': command('runtime'),
    'walk.sign_in': command('setup'),
    'walk.project': command('project', 'open'),
    'walk.task': command('task', 'create'),
    'walk.agents': command('agent', 'spawn'),
    'walk.assign': command('agent', 'ask'),
    'walk.turn': command('session', 'run'),
    'walk.report': command('task', 'report'),
    'walk.status': command('status'),
    'walk.uninstall': command('uninstall'),
    'resume.kill_setup': command('setup'),
    'resume.kill_add_runtime': command('runtime', 'community', 'add'),
    'resume.kill_sign_in': nth(2, command('setup')),
    'resume.kill_turn': command('session', 'run'),
    'resume.kill_report': command('task', 'report'),
    'resume.full_disk_setup': command('setup'),
    'resume.full_disk_turn': command('session', 'run'),
    'resume.no_network_setup': in_box('resume-nonet-setup-off', 'setup'),
    'resume.no_network_turn': in_box('resume-nonet-turn-off', 'session'),
    'resume.two_setups': command('setup'),
    'resume.setup_again': nth(2, command('setup')),
    'compat.opens_old_data': new_program,
    'compat.continues_work': command('task'),
    'compat.old_refuses_new': lambda m, box, program, args: (
        program == OLD and args[:1] == ['status']),
    'compat.newer_refused': in_box('compat-newer', 'status'),
    'preflight.no_bwrap': broken_room,
    'preflight.no_userns': lambda m, box, program, args: (
        box.name == 'pre-no-userns' and args[:1] == ['doctor']),
    'preflight.no_git': broken_room,
    'preflight.old_git': broken_room,
    'preflight.other_filesystem': command('setup'),
    'preflight.network_filesystem': command('project', 'open'),
    'preflight.wsl': broken_room,
}


class Table(unittest.TestCase):
    """One row per leg of the release list and per stand-in."""

    def setUp(self):
        self.root = pathlib.Path(tempfile.mkdtemp(prefix='fresh-table-'))
        self.addCleanup(shutil.rmtree, self.root, True)

    def rehearse(self, group, leg=None, broken=None):
        """Run one group of legs; the product breaks while `leg` runs."""
        root = self.root / f'{group}-{leg}-{broken}'
        for name in ('boxes', 'stub', 'net'):
            (root / name).mkdir(parents=True)
        (root / 'stub/package.tar.gz').write_text('x')
        (root / 'stub/SHA256SUMS').write_text(
            f'{fr.file_sha(root / "stub/package.tar.gz")}  package.tar.gz\n')
        (root / 'stub/install.sh').write_text(INSTALLER)
        machine = Machine(root, broken, TRIGGERS.get(leg))
        program = root / 'program'
        program.write_text(PROGRAM)
        build = types.SimpleNamespace(
            archive=root / 'stub/package.tar.gz', version=VERSION,
            program_sha=fr.file_sha(program))
        work = types.SimpleNamespace(boxes=root / 'boxes', stub=root / 'stub')

        class OneLeg(results.Ledger):
            def run(ledger, name, action):
                machine.active = name == leg
                try:
                    return super().run(name, action)
                finally:
                    machine.active = False

        ledger = OneLeg()

        def box(name, **kwargs):
            # A network folder given to the run is where `net` rooms live.
            return FakeBox(machine, name, **kwargs)

        legs = fr.Legs(ledger, build, box, work, network_dir=str(root / 'net'))
        legs.kernel = '5.15.0-microsoft-standard-WSL2'
        with contextlib.redirect_stdout(io.StringIO()):
            getattr(legs, group)()
        return ledger

    def test_every_leg_has_a_row(self):
        unattended = set(results.RELEASE_LIST) - set(results.BY_HAND_LEGS)
        self.assertEqual(set(TRIGGERS), unattended)

    def test_a_working_program_is_seen_on_every_leg(self):
        for group in ('walk', 'resume', 'compat', 'preflight'):
            ledger = self.rehearse(group)
            for leg in results.GROUPS[group]:
                name = f'{group}.{leg}'
                if name in results.BY_HAND_LEGS:
                    continue
                with self.subTest(leg=name):
                    self.assertEqual(ledger.results[name][0], results.SEEN,
                                     ledger.results[name][1])

    def test_no_leg_is_seen_for_a_program_that_does_nothing(self):
        for leg in TRIGGERS:
            for broken in ('silent', 'words'):
                with self.subTest(leg=leg, program=broken):
                    ledger = self.rehearse(leg.split('.')[0], leg, broken)
                    self.assertNotEqual(ledger.get(leg), results.SEEN,
                                        ledger.results[leg][1])

    def test_a_run_of_unbroken_legs_still_fails_without_hand_records(self):
        ledger = self.rehearse('walk')
        self.assertFalse(ledger.passed())
        for leg in ('walk.review', 'walk.promote', 'walk.close',
                    'walk.vendor_runtime'):
            self.assertEqual(ledger.get(leg), results.BY_HAND)


class HandRecords(unittest.TestCase):
    PROGRAM_SHA = 'ab' * 32

    def record(self, leg, **changes):
        record = {'leg': leg, 'date': '2026-01-02',
                  'program_sha256': self.PROGRAM_SHA, 'seen': 'it did',
                  'promoted_commit': 'c' * 40}
        record.update(changes)
        return record

    def take(self, records):
        with tempfile.TemporaryDirectory() as folder:
            path = pathlib.Path(folder) / 'hand.json'
            path.write_text(json.dumps(records))
            ledger = results.Ledger()
            with contextlib.redirect_stdout(io.StringIO()):
                ledger.take_hand_records([path], self.PROGRAM_SHA)
            return ledger

    def test_a_good_record_makes_its_leg_seen(self):
        ledger = self.take([self.record('walk.review')])
        self.assertEqual(ledger.get('walk.review'), results.SEEN)
        self.assertEqual(ledger.get('walk.promote'), results.BY_HAND)

    def test_a_bad_record_is_not_seen(self):
        for changes in ({'program_sha256': '0' * 64}, {'date': '2999-01-01'},
                        {'date': 'today'}, {'seen': ''},
                        {'promoted_commit': 'abc'}):
            with self.subTest(changes=changes):
                ledger = self.take([self.record('walk.review', **changes)])
                self.assertEqual(ledger.get('walk.review'), results.BY_HAND)

    def test_a_record_cannot_stand_in_for_an_automatic_leg(self):
        ledger = self.take([self.record('walk.turn')])
        self.assertEqual(ledger.get('walk.turn'), results.NOT_RUN)

    def test_all_seen_passes_and_one_missing_does_not(self):
        ledger = self.take([self.record(leg) for leg in results.BY_HAND_LEGS])
        for leg in results.RELEASE_LIST:
            if leg not in results.BY_HAND_LEGS:
                ledger.set(leg, results.SEEN)
        self.assertTrue(ledger.passed())
        document = ledger.document(self.PROGRAM_SHA)
        self.assertEqual(results.check_table(document), [])
        document['legs'] = document['legs'][1:]
        self.assertEqual(results.check_table(document),
                         [f'{results.RELEASE_LIST[0]}: missing'])

    def test_a_seen_failure_is_not_overwritten_by_a_record(self):
        ledger = results.Ledger()
        ledger.set('walk.review', results.FAILED, 'saw it fail')
        ledger.set('walk.review', results.SEEN, 'later')
        self.assertEqual(ledger.get('walk.review'), results.FAILED)

    def test_failed_timing_explains_hand_record_cannot_override(self):
        ledger = results.Ledger()
        ledger.set('timing.first_task', results.FAILED, 'over budget')
        self.assertIn('a failed measurement cannot be replaced',
                      ledger.text(self.PROGRAM_SHA))

    def test_the_program_hash_is_read_from_the_package(self):
        with tempfile.TemporaryDirectory() as folder:
            program = pathlib.Path(folder) / 'wefton'
            program.write_text(PROGRAM)
            archive = pathlib.Path(folder) / 'wefton-1.tar.gz'
            package_archive(archive, program.read_bytes())
            self.assertEqual(fr.archive_program_sha(archive),
                             fr.file_sha(program))

    def test_release_table_must_name_the_program_in_the_archive(self):
        with tempfile.TemporaryDirectory() as folder:
            archive = pathlib.Path(folder) / 'wefton-1.tar.gz'
            data = b'actual program'
            package_archive(archive, data)
            document = {'program_sha256': '0' * 64, 'legs': [
                {'leg': leg, 'result': results.SEEN} for leg in results.RELEASE_LIST]}
            self.assertTrue(results.check_table(document, archive))
            document['program_sha256'] = hashlib.sha256(data).hexdigest()
            self.assertTrue(results.check_table(document, archive))
            for row in document['legs']:
                row['program_sha256'] = document['program_sha256']
            self.assertEqual(results.check_table(document, archive), [])

    def test_missing_package_writes_failed_table(self):
        with tempfile.TemporaryDirectory() as folder:
            table = pathlib.Path(folder) / 'table.json'
            rehearsal = fr.Rehearsal(folder, [], '', False, str(table),
                                     package=str(pathlib.Path(folder) / 'missing.tar.gz'))
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(rehearsal.run(), 1)
            rows = {row['leg']: row for row in json.loads(table.read_text())['legs']}
            self.assertEqual(rows['walk.install']['result'], results.FAILED)
            self.assertIn('package unreadable', rows['walk.install']['detail'])

    def test_selected_release_package_supplies_the_program(self):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder)
            archive = root / 'wefton-9.9.9-test.tar.gz'
            payload = b'published program'
            package_archive(archive, payload)
            rehearsal = fr.Rehearsal(str(root / 'work'), [], '', False,
                                     package=str(archive))
            rehearsal.stage_release_package()
            self.assertEqual(rehearsal.build.staged.read_bytes(), payload)
            self.assertEqual(rehearsal.build.program_sha, hashlib.sha256(payload).hexdigest())
            self.assertEqual(rehearsal.build.archive.read_bytes(), archive.read_bytes())
            self.assertEqual(rehearsal.build.version, '9.9.9')
            duplicate = tarfile.TarInfo('wefton-9.9.9-test/bin/wefton')
            duplicate.mode = 0o755
            package_archive(archive, payload, before=[(duplicate, payload)])
            with self.assertRaises(ValueError):
                rehearsal.stage_release_package()
            self.assertFalse((rehearsal.work.builds / 'release-program').exists())

    def test_gate_refuses_replaced_program_and_ambiguous_archive(self):
        with tempfile.TemporaryDirectory() as folder:
            archive = pathlib.Path(folder) / 'wefton-1-release.tar.gz'
            original = b'original program'
            digest = hashlib.sha256(original).hexdigest()
            document = {'program_sha256': digest, 'legs': [
                {'leg': leg, 'result': results.SEEN, 'program_sha256': digest}
                for leg in results.RELEASE_LIST]}

            package_archive(archive, original)
            self.assertEqual(results.check_table(document, archive), [])
            package_archive(archive, b'a different program')
            self.assertTrue(results.check_table(document, archive))
            duplicate = tarfile.TarInfo('wefton-1-release/bin/wefton')
            duplicate.mode = 0o755
            package_archive(archive, original, before=[(duplicate, original)])
            self.assertTrue(results.check_table(document, archive))

    def test_gate_refuses_duplicate_or_malformed_rows(self):
        rows = [{'leg': leg, 'result': results.SEEN} for leg in results.RELEASE_LIST]
        self.assertTrue(results.check_table({'legs': rows + [rows[0]]}))
        self.assertTrue(results.check_table({'legs': [None]}))
        self.assertTrue(results.check_table({'legs': 'not a list'}))

    def test_rehearsal_cannot_pass_without_leg_program_evidence(self):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder)
            archive = root / 'wefton-1-test.tar.gz'
            data = b'program'
            package_archive(archive, data)
            rehearsal = fr.Rehearsal(str(root / 'work'), [], '', False)
            rehearsal.build.archive = archive
            rehearsal.build.program_sha = hashlib.sha256(data).hexdigest()
            for leg in results.RELEASE_LIST:
                rehearsal.ledger.set(leg, results.SEEN)
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                self.assertEqual(rehearsal.finish(), 1)
            self.assertIn('release evidence incomplete', output.getvalue())
            self.assertNotIn('fresh-rehearsal: PASS', output.getvalue())

    def test_ledger_records_program_only_for_active_leg(self):
        ledger = results.Ledger()
        ledger.program_ran('ignored')
        with contextlib.redirect_stdout(io.StringIO()):
            def action():
                ledger.program_ran(self.PROGRAM_SHA)
                ledger.program_ran('cd' * 32, release=False)
            self.assertTrue(ledger.run('walk.setup', action))
        rows = {row['leg']: row for row in ledger.document(self.PROGRAM_SHA)['legs']}
        self.assertEqual(rows['walk.setup']['program_sha256'], self.PROGRAM_SHA)
        self.assertEqual(rows['walk.setup']['other_program_sha256'], 'cd' * 32)
        self.assertNotIn('program_sha256', rows['walk.install'])
        self.assertIn('program_sha256=' + self.PROGRAM_SHA, ledger.text(self.PROGRAM_SHA))


if __name__ == '__main__':
    unittest.main()
