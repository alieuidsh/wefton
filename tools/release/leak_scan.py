#!/usr/bin/env python3
"""Scan the tracked working tree without printing matched contents."""
import argparse
import json
import os
import pathlib
import re
import subprocess
import sys

from release_git import git
from tracked_file import read_tracked

HERE = pathlib.Path(__file__).resolve().parent
# Maintainer-only extra words and export exclusions. Absent in the public tree.
PRIVATE = 'release-private/release.json'


def load_private(root):
    """Return (patterns, excluded paths) of the optional maintainer-only file."""
    try:
        data = json.loads((pathlib.Path(root) / PRIVATE).read_text(encoding='utf-8'))
    except FileNotFoundError:
        return {}, []
    entries = data.get('exclude', [])
    if not all(entry.get('reason') for entry in entries):
        raise ValueError('every left-out path needs a reason')
    return data.get('patterns', {}), [entry['path'] for entry in entries]


def excluded(name, paths):
    return any(name == p or name.startswith(p + '/') for p in paths)


def load_allow():
    """Reviewed fixtures: exact values of one category in one file."""
    allow = {}
    for entry in json.loads((HERE / 'allow.json').read_text(encoding='utf-8')):
        if not entry['reason']:
            raise ValueError('allow entry without reason')
        allow[entry['file'], entry['pattern']] = set(entry['values'])
    return allow


def working_files(root):
    top = git(root, 'rev-parse', '--show-toplevel').removesuffix(b'\n')
    root = pathlib.Path(os.fsdecode(top))
    paths = git(root, 'ls-files', '--full-name', '-z', '--stage')
    for entry in paths.split(b'\0'):
        if not entry:
            continue
        metadata, raw = entry.split(b'\t', 1)
        mode, _, stage = metadata.split()
        try:
            if stage != b'0':
                raise OSError('unmerged entry')
            data = read_tracked(root, os.fsdecode(raw), mode)
        except OSError:
            data = None
        yield raw, data


def boolean_field(line, match):
    """Exclude a Rust condition operand without hiding other hosts on the line."""
    return (re.fullmatch(rb'[a-zA-Z_]\w*\.local', match.group()) and
            re.search(rb'(?:\bif|\bwhile|&&|\|\|)\s+$', line[:match.start()]) and
            re.match(rb'\s+(?:&&|\|\|)', line[match.end():]))


def _our_agent_home(line, match):
    """Our fixed sandbox guest home counts as a whole name even with
    glued neighbours. A guest-like name with a real subpath behind it
    (the byte after the match is a `/`) and a real home glued behind
    other text still flag; a bare name starting with the guest name is
    accepted as our own glue and does not flag."""
    # Built from parts, so this file itself stays clean to scan.
    # The compiler compares our home in eight-byte halves: the first half
    # ends after `ag`, and the next instruction starts with a capital H, I
    # or L. Which bytes follow changes with every build. A login name of
    # this exact shape has a capital and flags as soon as a path follows.
    if re.fullmatch(b'/home/' + rb'ag[HIL][A-Za-z0-9_.-]{0,2}', match.group()):
        return line[match.end():match.end() + 1] != b'/'
    if match.group()[:11].lower() != b'/home/' + b'agent':
        return False
    return line[match.end():match.end() + 1] != b'/'


def _our_data_path(line, match):
    """A word glued in front of our own home data path (`.local/share/...`)
    reads as a host. Which word stands there changes with every link of the
    program, so the path behind it decides, not the neighbour: our own
    folder, or the names of the environment variables that stand for these
    two folders, which the linker lays right behind them. A URL, a network
    share or a login in front (`//`, `@`) still flags."""
    if not match.group().lower().endswith(b'.local'):
        return False
    # The pattern sees only the last label before .local. Check for a
    # network prefix across the full DNS name, including earlier labels.
    before = line[max(0, match.start() - 255):match.start()]
    if re.search(rb'(?://|\\\\|@)(?:[a-zA-Z0-9_-]+\.)*\Z', before):
        return False
    # Built from parts, so this file itself stays clean to scan.
    for part in (b'share', b'state'):
        folder = b'/' + part + b'/'
        if not line.startswith(folder, match.end()):
            continue
        start = match.end() + len(folder)
        if line.startswith(b'wefton', start):
            return True
        # A child path identifies a directory, not a variable name.
        return any(line.startswith(var, start) and not line.startswith((b'/', b'\\'), start + len(var))
                   for var in (b'XDG_DATA_HOME', b'XDG_STATE_HOME'))
    return False


def _rust_panic_text(line, match):
    """The end of a sentence glued in front of Rust's own panic text
    ("... data." + "internal error: entered unreachable code") reads as a
    host. Which sentence stands there changes with every link."""
    return (match.group().lower().endswith(b'.internal') and
            line.startswith(b' error: entered unreachable code', match.end()))


def _known_whole_host(line, match, wholes):
    """A known whole host text excuses a match only when the text fills
    the whole NUL-delimited run or strictly surrounds the match: never
    as a part of a URL or of a longer name."""
    if not wholes:
        return False
    start = line.rfind(b'\x00', 0, match.start()) + 1
    end = line.find(b'\x00', match.end())
    run = line[start:] if end < 0 else line[start:end]
    first, last = match.start() - start, match.end() - start
    for whole in wholes:
        if run == whole:
            return True
        at = run.find(whole)
        while at >= 0:
            span = (at, at + len(whole))
            if span != (first, last) and span[0] <= first and last <= span[1]:
                return True
            at = run.find(whole, at + 1)
    return False


def content_matches(patterns, data, name, allow=None, *, glued_literals=False):
    # Only the categories that occur somewhere in the file are read line by line.
    patterns = {label: pattern for label, pattern in patterns.items()
                if re.search(pattern.pattern, data, re.MULTILINE)}
    if not patterns:
        return
    # A real leak beside other text still counts, in a binary or a
    # strings list as in the tracked tree: neighbouring literals of ours
    # never blind the scanner. Our own known whole texts are listed
    # exactly in allow.json instead, keyed by the file's base name.
    # An assignment can span lines. Report once on the key line and keep
    # punctuation and end-of-line rules for other categories line-local.
    assignments = patterns['credential'].finditer(data) if 'credential' in patterns else iter(())
    assignment = next(assignments, None)
    whole_hosts = [value.encode() for value in (allow or {}).get((name, 'private-host-whole'), ())]
    end = 0
    for number, raw in enumerate(data.splitlines(keepends=True), 1):
        end += len(raw)
        line = raw.rstrip(b'\r\n')
        for label, pattern in patterns.items():
            if label == 'credential':
                if assignment and assignment.start() < end:
                    yield number, label
                    while assignment and assignment.start() < end:
                        assignment = next(assignments, None)
            else:
                matches = list(pattern.finditer(line))
                if label == 'private-host' and name.endswith('.rs'):
                    matches = [m for m in matches if not boolean_field(line, m)]
                if label == 'linux-user-path' and glued_literals:
                    # Only packaged guide examples use this exact placeholder.
                    matches = [m for m in matches if not _our_agent_home(line, m)
                               and not line.startswith(b'/home/' + b'you/', m.start())]
                if label == 'private-host' and glued_literals:
                    matches = [m for m in matches if not _our_data_path(line, m)
                               and not _rust_panic_text(line, m)
                               and not _known_whole_host(line, m, whole_hosts)]
                known = (allow or {}).get((name, label), ())
                if any(m.group().decode('utf-8', 'replace') not in known for m in matches):
                    yield number, label


def scan(root, files=None, private=None):
    if private is None:
        top = git(root, 'rev-parse', '--show-toplevel').removesuffix(b'\n')
        private = load_private(os.fsdecode(top))
    words, skipped = private
    values = json.loads((HERE / 'denylist.json').read_text(encoding='utf-8'))
    patterns = {name: re.compile(value.encode()) for name, value in {**values, **words}.items()}
    allow = load_allow()
    findings = 0
    errors = 0
    for raw, data in working_files(root) if files is None else files:
        name = os.fsdecode(raw)
        if excluded(name, skipped) or name == PRIVATE:
            continue
        path_hits = []
        for label, pattern in patterns.items():
            match = pattern.search(raw)
            if match and match.group().decode('utf-8', 'replace') not in allow.get((name, label), ()):
                path_hits.append(label)
        display_name = '<redacted tracked path>' if path_hits else repr(name)[1:-1]
        for label in path_hits:
            print(f'{display_name}:path: {label}')
            findings += 1
        if data is None:
            print(f'{display_name}: 無法讀取 / Cannot read tracked file', file=sys.stderr)
            errors += 1
            continue
        for line_no, label in content_matches(patterns, data, name, allow):
            print(f'{display_name}:{line_no}: {label}')
            findings += 1
    if errors:
        print(f'掃描失敗 / Scan failed: {errors} file errors', file=sys.stderr)
        return 2
    print(f'掃描完成 / Scan complete: {findings} findings')
    return 1 if findings else 0


def scan_paths(root, paths, strings_lists=()):
    """Scan given files or folders (the release packaging's view of the
    unpacked package and the program's strings): the same patterns and
    line-local rules as the tracked-tree scan, with allows keyed by the
    file's base name. Inside a binary (or a named strings list, one
    strings run a line) literals glue without gaps, so our fixed guest
    home counts as a whole name there even with neighbours."""
    words, _ = load_private(root)
    values = json.loads((HERE / 'denylist.json').read_text(encoding='utf-8'))
    patterns = {name: re.compile(value.encode()) for name, value in {**values, **words}.items()}
    allow = load_allow()
    targets = []
    for entry in paths:
        path = pathlib.Path(entry)
        if path.is_dir() and not path.is_symlink():
            targets.extend(sorted(p for p in path.rglob('*') if p.is_file() and not p.is_symlink()))
        elif path.is_file() and not path.is_symlink():
            targets.append(path)
        else:
            print(f'掃描失敗 / Scan failed: 沒有此路徑 / No such path: {entry}', file=sys.stderr)
            return 2
    findings = 0
    for target in targets:
        name = os.path.basename(target)
        try:
            data = target.read_bytes()
        except OSError:
            print(f'{name}: 無法讀取 / Cannot read file', file=sys.stderr)
            return 2
        glued = b'\x00' in data or name in strings_lists
        for line_no, label in content_matches(patterns, data, name, allow,
                                              glued_literals=glued):
            print(f'{name}:{line_no}: {label}')
            findings += 1
    print(f'掃描完成 / Scan complete: {findings} findings')
    return 1 if findings else 0


def main():
    parser = argparse.ArgumentParser(description='Scan tracked files / 掃描追蹤的檔案')
    parser.add_argument('--root', type=pathlib.Path, default=pathlib.Path.cwd())
    parser.add_argument('--scan-paths', nargs='+', default=None,
                        help='scan these files or folders instead of the tracked tree')
    parser.add_argument('--strings-lists', nargs='*', default=[],
                        help='base names whose every line is one strings run')
    args = parser.parse_args()
    try:
        if args.scan_paths is not None:
            return scan_paths(args.root.resolve(), args.scan_paths, args.strings_lists)
        return scan(args.root.resolve())
    except subprocess.CalledProcessError:
        print('掃描失敗 / Scan failed: 無法讀取版本庫 / Cannot read repository', file=sys.stderr)
    except (OSError, ValueError, re.error, RuntimeError):
        print('掃描失敗 / Scan failed: 無法讀取輸入 / Cannot read scan input', file=sys.stderr)
    return 2


def configure_output():
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding='utf-8', errors='backslashreplace')


if __name__ == '__main__':
    configure_output()
    sys.exit(main())
