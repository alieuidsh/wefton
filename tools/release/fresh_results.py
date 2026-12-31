"""The fresh-install rehearsal's results: the release list and its table.

Every leg on the release list ends as exactly one of SEEN, FAILED,
BY HAND or NOT RUN. The rehearsal passes only when every leg is SEEN.
SEEN means the leg looked at the output and at the state on disk that
prove it. A leg that only a person can see becomes SEEN through a hand
record (see `HAND_FIELDS`), and through nothing else.
"""
import datetime
import json
import pathlib
import re

from release_package import ARCHIVE_ERRORS, archive_program_sha

SEEN = 'SEEN'
FAILED = 'FAILED'
BY_HAND = 'BY HAND'
NOT_RUN = 'NOT RUN'

WALK_LEGS = ('install', 'setup', 'add_runtime', 'sign_in', 'project', 'task',
             'agents', 'assign', 'turn', 'report', 'vendor_runtime', 'review',
             'promote', 'close', 'status', 'uninstall')
RESUME_LEGS = ('kill_setup', 'kill_add_runtime', 'kill_sign_in', 'kill_turn',
               'kill_report', 'kill_promote', 'full_disk_setup',
               'full_disk_turn', 'no_network_setup', 'no_network_turn',
               'two_setups', 'setup_again')
COMPAT_LEGS = ('opens_old_data', 'continues_work', 'old_refuses_new',
               'newer_refused')
PREFLIGHT_LEGS = ('no_bwrap', 'no_userns', 'no_git', 'old_git',
                  'other_filesystem', 'network_filesystem', 'wsl')
TIMING_LEGS = ('first_task',)

GROUPS = {'walk': WALK_LEGS, 'resume': RESUME_LEGS, 'compat': COMPAT_LEGS,
          'preflight': PREFLIGHT_LEGS, 'timing': TIMING_LEGS}

RELEASE_LIST = tuple(f'{group}.{name}'
                     for group, names in GROUPS.items() for name in names)

# Legs the rehearsal cannot see: the review needs a real vendor CLI, and
# closing (so also the finished task and its time) needs that review.
BY_HAND_LEGS = {
    'walk.vendor_runtime': 'a real vendor CLI is needed',
    'walk.review': 'a real vendor CLI must review',
    'walk.promote': 'promotion needs the review',
    'walk.close': 'closing needs the review',
    'resume.kill_promote': 'promotion needs the review',
    'timing.first_task': 'a finished task needs the review',
}

HAND_FIELDS = ('leg', 'date', 'program_sha256', 'seen', 'promoted_commit')


class Fail(Exception):
    """The leg saw something wrong."""


class NotRun(Exception):
    """The leg did not get to see; the message says why."""


def check_record(record, program_sha, today=None):
    """The reason a hand record does not count, or None when it does."""
    if not isinstance(record, dict):
        return 'a record is a JSON object'
    missing = [name for name in HAND_FIELDS
               if not str(record.get(name, '')).strip()]
    if missing:
        return f'fields missing: {", ".join(missing)}'
    if record['leg'] not in BY_HAND_LEGS:
        return f'{record["leg"]} is not a leg a person may fill in'
    try:
        day = datetime.date.fromisoformat(str(record['date']))
    except ValueError:
        return 'date is not YYYY-MM-DD'
    if day > (today or datetime.date.today()):
        return 'date is in the future'
    if not program_sha or record['program_sha256'] != program_sha:
        return (f'program_sha256 is not the package\'s program '
                f'({program_sha or "unknown"})')
    if not re.fullmatch(r'[0-9a-f]{40}', str(record['promoted_commit'])):
        return 'promoted_commit is not a full commit id'
    return None


class Ledger:
    """One result per leg of the release list."""

    def __init__(self):
        self.active_leg = None
        self.programs = {}
        self.other_programs = {}
        self.results = {leg: (BY_HAND, why) if leg in BY_HAND_LEGS
                        else (NOT_RUN, 'not reached')
                        for leg, why in ((leg, BY_HAND_LEGS.get(leg))
                                         for leg in RELEASE_LIST)}

    def set(self, leg, result, detail=''):
        if leg not in self.results:
            raise KeyError(leg)
        # A failure that was seen stays.
        if self.results[leg][0] != FAILED:
            self.results[leg] = (result, ' '.join(str(detail).split()))

    def get(self, leg):
        return self.results[leg][0]

    def run(self, leg, action):
        """Run one leg's action; True when it was SEEN."""
        self.programs.pop(leg, None)
        self.other_programs.pop(leg, None)
        self.active_leg = leg
        try:
            detail = action() or ''
        except NotRun as why:
            self.set(leg, NOT_RUN, why)
        except Fail as wrong:
            self.set(leg, FAILED, wrong)
        except Exception as error:  # noqa: BLE001 - a leg never ends the run
            self.set(leg, FAILED, f'harness: {error!r}')
        else:
            self.set(leg, SEEN, detail)
        finally:
            self.active_leg = None
        print(f'{leg}: {self.results[leg][0]} {self.results[leg][1][:600]}',
              flush=True)
        return self.get(leg) == SEEN

    def program_ran(self, digest, *, release=True):
        if self.active_leg is not None:
            if release:
                self.programs[self.active_leg] = digest
            else:
                self.other_programs[self.active_leg] = digest

    def take_hand_records(self, paths, program_sha):
        """Turn a by-hand leg into SEEN from a valid record; else say why."""
        for path in paths:
            try:
                loaded = json.loads(pathlib.Path(path).read_text('utf-8'))
            except (OSError, ValueError) as error:
                print(f'hand record {path}: unreadable ({error})', flush=True)
                continue
            for record in loaded if isinstance(loaded, list) else [loaded]:
                why = check_record(record, program_sha)
                leg = record.get('leg') if isinstance(record, dict) else None
                if why is None:
                    self.set(leg, SEEN, f'by hand {record["date"]}, promoted '
                             f'{record["promoted_commit"][:12]}: {record["seen"]}')
                elif leg in BY_HAND_LEGS and self.get(leg) == BY_HAND:
                    self.set(leg, BY_HAND, f'record refused: {why}')
                else:
                    print(f'hand record {path}: refused ({why})', flush=True)

    def passed(self):
        return all(result == SEEN for result, _ in self.results.values())

    def document(self, program_sha):
        return {'program_sha256': program_sha,
                'legs': [{'leg': leg, 'result': result, 'detail': detail,
                          **({'program_sha256': self.programs[leg]}
                             if leg in self.programs else {}),
                          **({'other_program_sha256': self.other_programs[leg]}
                             if leg in self.other_programs else {})}
                         for leg, (result, detail) in self.results.items()]}

    def text(self, program_sha):
        lines = ['fresh-rehearsal results:']
        for leg, (result, detail) in self.results.items():
            program = self.programs.get(leg)
            suffix = f' program_sha256={program}' if program else ''
            other = self.other_programs.get(leg)
            if other:
                suffix += f' other_program_sha256={other}'
            lines.append(f'  {result:7} {leg:28} {detail[:200]}{suffix}')
        unseen = [leg for leg in self.results if self.get(leg) != SEEN]
        if unseen:
            lines.append(f'not seen ({len(unseen)} of {len(self.results)}): '
                         + ', '.join(unseen))
        if any(leg in BY_HAND_LEGS and self.get(leg) != FAILED for leg in unseen):
            lines.append('a by-hand leg counts with a record '
                         f'--hand-record FILE, fields {", ".join(HAND_FIELDS)}; '
                         f'program_sha256 is {program_sha or "unknown"}')
        if any(leg in BY_HAND_LEGS and self.get(leg) == FAILED for leg in unseen):
            lines.append('a failed measurement cannot be replaced by a hand record')
        lines.append('fresh-rehearsal: ' + ('PASS' if self.passed() else 'FAIL'))
        return '\n'.join(lines)


def check_table(document, archive=None, *, program_sha=None):
    """What is wrong with a written table, as release checking reads it."""
    if not isinstance(document, dict) or not isinstance(document.get('legs'), list):
        return ['invalid result table']
    rows = document['legs']
    if len(rows) > len(RELEASE_LIST) or any(not isinstance(row, dict) for row in rows):
        return ['invalid result rows']
    names = [row.get('leg') for row in rows]
    if any(not isinstance(name, str) for name in names) or len(set(names)) != len(names):
        return ['invalid or duplicate leg']
    legs = {row['leg']: row.get('result') for row in rows}
    errors = [f'{leg}: {legs.get(leg) or "missing"}'
              for leg in RELEASE_LIST if legs.get(leg) != SEEN]
    if archive is not None:
        try:
            program_sha = archive_program_sha(archive)
        except ARCHIVE_ERRORS as error:
            errors.append(f'cannot verify archive program: {error}')
    if program_sha is not None:
        if document.get('program_sha256') != program_sha:
            errors.append('program_sha256 does not match the archive')
        for row in rows:
            leg = row.get('leg')
            if (leg in RELEASE_LIST and leg not in BY_HAND_LEGS
                    and row.get('result') == SEEN
                    and row.get('program_sha256') != program_sha):
                errors.append(f'{leg}: no matching program evidence')
    return errors
