"""Pure scheduling primitives; callers must persist state and validate candidates.

This module does not authorize artifacts or replace signed-list verification.
Times are integer Unix seconds supplied by the caller.
"""

import re
from urllib.parse import urlsplit

HOUR = 3600
QUIET = 12 * HOUR
VANISH_LOOKS_APART = 12 * HOUR
MIN_INTERVAL = 2 * HOUR
MAX_INTERVAL = 24 * HOUR
COALESCE = 5 * 60


def _time(now):
    if type(now) is not int or now < 0:
        raise ValueError('invalid time')


def _valid_state(state, now):
    if not isinstance(state, dict):
        return False
    first, last = state.get('first_seen'), state.get('last_seen')
    changed = state.get('changed_at')
    return (isinstance(state.get('artifact'), list) and len(state['artifact']) == 4
            and type(first) is int and type(last) is int and 0 <= first <= last <= now
            and (changed is None or (type(changed) is int and 0 <= changed <= last))
            and type(state.get('next_look')) is int and state['next_look'] >= 0
            and type(state.get('failures')) is int and 0 <= state['failures'] <= 5)


def observe(state, artifact, now):
    _time(now)
    if not isinstance(artifact, tuple) or len(artifact) != 4:
        raise ValueError('invalid artifact')
    version, address, size, digest = artifact
    if (not isinstance(version, str) or not version or not isinstance(address, str)
            or type(size) is not int or size <= 0 or not isinstance(digest, str)
            or re.fullmatch(r'(?:[0-9a-f]{64}|[0-9a-f]{128})', digest) is None):
        raise ValueError('invalid artifact')
    parsed = urlsplit(address)
    if parsed.scheme != 'https' or not parsed.hostname or parsed.username or parsed.password or parsed.fragment:
        raise ValueError('invalid artifact address')
    if not _valid_state(state, now):
        state = None
    same = state is not None and tuple(state['artifact']) == artifact
    first = state['first_seen'] if same else now
    confirmed_at = state.get('confirmed_at') if same else None
    if type(confirmed_at) is not int or not first + MIN_INTERVAL <= confirmed_at <= now:
        confirmed_at = now if same and now - first >= MIN_INTERVAL else None
    accepted = confirmed_at is not None
    changed = (state.get('changed_at') if same else now) if state is not None else None
    interval = QUIET if changed is None else interval_for_age(now - changed)
    return {
        'artifact': list(artifact), 'first_seen': first, 'last_seen': now,
        'next_look': now + (interval if accepted else MIN_INTERVAL), 'failures': 0,
        'changed_at': changed, 'confirmed': accepted, 'confirmed_at': confirmed_at,
        'last_difference': ('artifact_changed' if state is not None and not same
                            else state.get('last_difference') if same else None),
    }, accepted


def event(state, now):
    _time(now)
    if now < state['last_seen']:
        raise ValueError('clock rollback')
    result = dict(state)
    if now - state['last_seen'] >= COALESCE:
        result['next_look'] = min(state['next_look'], now)
    return result


def failed(state, now):
    _time(now)
    if now < state['last_seen']:
        raise ValueError('clock rollback')
    result = dict(state)
    result['failures'] = min(state.get('failures', 0) + 1, 5)
    result['next_look'] = now + min(MAX_INTERVAL, MIN_INTERVAL * 2 ** (result['failures'] - 1))
    return result


def interval_for_age(age):
    """Interpolate 2h at release, 12h after a week, 24h after four weeks.

    Recent releases get quicker follow-up; the upper bound avoids leaving a
    quiet vendor unchecked for more than a day.
    """
    _time(age)
    week = 7 * 86400
    if age <= week:
        return MIN_INTERVAL + (QUIET - MIN_INTERVAL) * age // week
    return min(MAX_INTERVAL, QUIET + (MAX_INTERVAL - QUIET) * (age - week) // (3 * week))


def load_state(path):
    """Load a bounded state file; loss or corruption starts observations anew."""
    import json
    from pathlib import Path
    try:
        with Path(path).open('rb') as source:
            raw = source.read(65537)
        if len(raw) > 65536:
            return {}
        state = json.loads(raw)
        if not isinstance(state, dict) or len(state) > 256:
            return {}
        if not all(isinstance(key, str) and len(key) <= 128 and isinstance(value, dict)
                   for key, value in state.items()):
            return {}
        return state
    except (OSError, UnicodeError, ValueError, RecursionError):
        return {}


def save_state(path, state):
    """Atomically replace the workflow-owned observation file."""
    import json
    import os
    import tempfile
    from pathlib import Path
    path = Path(path)
    raw = (json.dumps(state, sort_keys=True, separators=(',', ':')) + '\n').encode()
    if len(raw) > 65536 or len(state) > 256:
        raise ValueError('observation state too large')
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(prefix='.observation-', dir=path.parent)
    try:
        with os.fdopen(fd, 'wb') as output:
            output.write(raw)
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def due(state, now):
    """An invalid or missing record must be looked at again."""
    _time(now)
    return not _valid_state(state, now) or now >= state['next_look']


def qualified(state, artifact, now):
    """A persisted confirmation qualifies only the exact measured artifact."""
    _time(now)
    confirmed = state.get('confirmed_at') if isinstance(state, dict) else None
    return (_valid_state(state, now) and type(confirmed) is int and state.get('confirmed') is True
            and tuple(state['artifact']) == artifact
            and state['first_seen'] + MIN_INTERVAL <= confirmed <= state['last_seen'])


def discard_older(current, previous):
    """Drop regressed observations compared with the branch's previous file."""
    if not isinstance(previous, dict):
        previous = {}
    safe = {}
    for key, state in current.items():
        before = previous.get(key)
        if not isinstance(state, dict):
            continue
        if key.startswith('vanished/') and 'confirmed_at' in state:
            first, confirmed = state.get('first_gone'), state['confirmed_at']
            if (not isinstance(before, dict) or before.get('identity') != state.get('identity')
                    or before.get('first_gone') != first or type(first) is not int
                    or type(confirmed) is not int or confirmed - first < VANISH_LOOKS_APART
                    or ('confirmed_at' in before and before['confirmed_at'] != confirmed)):
                continue
        if not isinstance(before, dict) and state.get('confirmed') is True:
            continue
        if isinstance(before, dict):
            old_time, new_time = before.get('last_seen'), state.get('last_seen')
            if state.get('confirmed') is True:
                confirmed = state.get('confirmed_at')
                if (before.get('artifact') != state.get('artifact')
                        or before.get('first_seen') != state.get('first_seen')
                        or type(old_time) is not int or type(new_time) is not int
                        or not _valid_state(state, new_time)
                        or not qualified(state, tuple(state['artifact']), new_time)
                        or (confirmed != before.get('confirmed_at') and confirmed != new_time)
                        or (new_time == old_time and before.get('confirmed') is not True)):
                    continue
            if type(old_time) is int and (type(new_time) is not int or new_time < old_time):
                continue
            if (type(old_time) is int and new_time == old_time
                    and (before.get('artifact') != state.get('artifact')
                         or (before.get('confirmed') is not True and state.get('confirmed') is True))):
                continue
        safe[key] = state
    return safe
