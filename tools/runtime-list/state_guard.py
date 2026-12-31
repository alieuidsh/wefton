"""Discard observation records that go backwards relative to the parent commit."""
import json
import sys
from pathlib import Path
import observation_clock


def previous(path):
    try:
        with Path(path).open('rb') as source:
            raw = source.read(65537)
        if len(raw) > 65536:
            return None
        value = json.loads(raw)
        return value if isinstance(value, dict) else None
    except (OSError, ValueError, UnicodeError, RecursionError):
        return None


def main():
    current_path, previous_path = sys.argv[1:]
    state = observation_clock.load_state(current_path)
    safe = observation_clock.discard_older(state, previous(previous_path))
    observation_clock.save_state(current_path, safe)


if __name__ == '__main__':
    main()
