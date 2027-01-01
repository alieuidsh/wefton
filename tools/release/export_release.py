#!/usr/bin/env python3
"""Export a verified clean HEAD as a fresh, single-commit repository.

The same commit gives the same exported commit, byte for byte. The export then
checks itself: leak scan, document links, references to left-out files, build.
"""
import argparse
import io
import os
import pathlib
import posixpath
import re
import shutil
import subprocess
import sys
import tempfile

import leak_scan
import public_ci
from release_git import git
from tracked_file import read_tracked


class Rejection(Exception):
    """Only fixed, value-free messages may cross the CLI boundary."""


def stored_files(work, tree):
    """Read exactly the approved Git tree, including raw link targets."""
    entries = []
    for record in git(work, 'ls-tree', '-rz', tree).split(b'\0'):
        if not record:
            continue
        meta, name = record.split(b'\t', 1)
        mode, kind, oid = meta.split()
        if kind != b'blob':
            raise Rejection('unsupported tree entry / 不支援的樹項目')
        entries.append((name, mode, oid))

    request = b''.join(oid + b'\n' for _, _, oid in entries)
    blobs = io.BytesIO(git(work, 'cat-file', '--batch', input=request))
    for name, mode, oid in entries:
        actual, kind, size = blobs.readline().split()
        data = blobs.read(int(size))
        if actual != oid or kind != b'blob' or len(data) != int(size) or blobs.read(1) != b'\n':
            raise Rejection('cannot verify stored file / 無法驗證已儲存的檔案')
        yield name, mode, data


AUTHOR = ('alieuidsh', 'alieuidsh@users.noreply.github.com')


def identity(root, revision):
    """Fixed author and the source commit's time, so the output is repeatable."""
    when = git(root, 'show', '-s', '--format=%ct +0000', revision).strip().decode('ascii')
    env = {}
    for role in ('AUTHOR', 'COMMITTER'):
        env[f'GIT_{role}_NAME'], env[f'GIT_{role}_EMAIL'] = AUTHOR
        env[f'GIT_{role}_DATE'] = when
    return env


def entries_of(root, tree):
    """Recursive (name, mode, oid) rows of a tree."""
    rows = []
    for record in git(root, 'ls-tree', '-rz', tree).split(b'\0'):
        if record:
            meta, name = record.split(b'\t', 1)
            mode, _, oid = meta.split()
            rows.append((name, mode, oid))
    return rows


PATH_TOKEN = re.compile(r'(?<![\w.-])[\w.-]+(?:/[\w.-]+)+/?')
LINK = re.compile(r'\]\(\s*<?([^)\s>]+)')


def public_entries(source, skipped):
    excluded = skipped + ['release-private']
    return [row for row in source if not leak_scan.excluded(os.fsdecode(row[0]), excluded)]


def check_documents(files, removed):
    """Relative document links resolve, and no file names a left-out file."""
    names = {os.fsdecode(name) for name, _, _ in files}
    folders = {posixpath.dirname(n) for n in names}
    for name in list(folders):
        while name:
            folders.add(name)
            name = posixpath.dirname(name)
    problems = []
    # The maintainer folder's name is how the tools find it, so naming it is fine.
    gone = {p for p in removed if not p.startswith('release-private')}
    for raw, _, data in files:
        name = os.fsdecode(raw)
        text = data.decode('utf-8', 'replace')
        if name.endswith('.md'):
            for link in LINK.findall(text):
                target = link.split('#')[0]
                if not target or re.match(r'[a-z][a-z0-9+.-]*:', target, re.I):
                    continue
                path = posixpath.normpath(posixpath.join(posixpath.dirname(name), target))
                if path not in names and path.rstrip('/') not in folders and path != '.':
                    problems.append(f'{name}: broken link / 連結失效: {target}')
        tokens = {t.rstrip('./') for t in PATH_TOKEN.findall(text)}
        for found in sorted(tokens & gone):
            problems.append(f'{name}: names a left-out file / 引用了未匯出的檔案: {found}')
    return problems


def write_files(work, files, wanted):
    for raw, mode, data in files:
        if raw not in wanted:
            continue
        parts = os.fsdecode(raw).split('/')
        if any(part in ('', '.', '..', '.git') for part in parts):
            raise Rejection('unsafe path / 不安全的路徑')
        path = work.joinpath(*parts)
        path.parent.mkdir(parents=True, exist_ok=True)
        if mode == b'120000':
            target = os.fsdecode(data)
            joined = posixpath.normpath(posixpath.join(*parts[:-1], target) if parts[:-1] else target)
            if posixpath.isabs(target) or joined == '..' or joined.startswith('../'):
                raise Rejection('unsafe link in archive / 封存中有不安全的連結')
            os.symlink(target, path)
        else:
            path.write_bytes(data)
            path.chmod(0o755 if mode == b'100755' else 0o644)


def publish(work, destination):
    """Atomically claim a previously absent name, or leave it untouched."""
    if os.name == 'nt':
        # Windows rename already refuses an existing target.
        work.rename(destination)
        return
    if sys.platform == 'linux':
        import ctypes
        rename = getattr(ctypes.CDLL(None, use_errno=True), 'renameat2', None)
        if rename is not None:
            at_fdcwd, no_replace = -100, 1
            if rename(at_fdcwd, os.fsencode(work), at_fdcwd, os.fsencode(destination),
                      no_replace) == 0:
                return
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error))
    raise Rejection('atomic publication unavailable / 無法原子匯出')


def export(root, destination, build=True):
    if destination.exists() or destination.is_symlink():
        raise Rejection('destination already exists / 目的地已存在')
    revision = git(root, 'rev-parse', '--verify', 'HEAD^{commit}').strip().decode('ascii')
    git(root, 'diff', '--quiet', '--no-ext-diff', revision, '--')
    git(root, 'diff', '--cached', '--quiet', '--no-ext-diff', revision, '--')
    words, skipped = leak_scan.load_private(root)
    source = entries_of(root, revision)
    needs_ci = any(row[0] in (b'Cargo.toml', b'.github/workflows/ci.yml') for row in source)
    if needs_ci and sys.platform != 'linux':
        raise Rejection('public CI requires Linux / 公開版本檢查需要 Linux')
    wanted = public_entries(source, skipped)
    removed = sorted({os.fsdecode(row[0]) for row in source} -
                     {os.fsdecode(row[0]) for row in wanted})
    # A left-out folder may be named without any file in it.
    named = removed + [p for p in skipped if any(leak_scan.excluded(n, [p]) for n in removed)]
    who = identity(root, revision)
    # The temporary directory itself becomes the export. No parent cleanup
    # remains after the successful rename.
    work = pathlib.Path(tempfile.mkdtemp(prefix='.wefton-export-', dir=destination.parent))
    try:
        # Stored bytes, not an archive: no line-ending or attribute rewriting.
        write_files(work, stored_files(root, revision), {row[0] for row in wanted})
        git(work, 'init', '-q', '--template=', '--initial-branch=main')
        git(work, 'add', '-f', '--all')
        tree = git(work, 'write-tree').strip()
        if entries_of(work, tree.decode('ascii')) != wanted:
            raise Rejection('archive differs from tracked tree / 封存與追蹤樹不同')
        files = list(stored_files(work, tree.decode('ascii')))
        if leak_scan.scan(work, ((name, data) for name, _, data in files),
                          private=(words, [])):
            raise Rejection('leak scan rejected export / 外洩掃描拒絕匯出')
        problems = check_documents(files, named)
        if problems:
            print('\n'.join(problems[:40]), file=sys.stderr)
            raise Rejection(f'{len(problems)} document problems / {len(problems)} 個文件問題')
        git(work, 'commit', '-q', '--allow-empty', '-m', 'Initial public release', identity=who)
        if needs_ci:
            try:
                public_ci.check(work, build)
            except subprocess.TimeoutExpired as exc:
                raise Rejection(f'public CI TIMEOUT {exc.cmd} / 公開版本檢查逾時') from exc
            except subprocess.CalledProcessError as exc:
                raise Rejection(f'public CI failed {exc.cmd} / 公開版本檢查失敗') from exc
            except OSError as exc:
                raise Rejection('public CI failed / 公開版本檢查失敗') from exc
        if git(work, 'rev-parse', 'HEAD^{tree}').strip() != tree:
            raise Rejection('committed tree changed / 提交的樹已變更')
        # Git status also checks modes and extra files. Compare raw bytes
        # separately because stat caching and attribute conversion can hide edits.
        if (git(work, 'status', '--porcelain', '--ignored', '--untracked-files=all') or
                any(read_tracked(work, os.fsdecode(name), mode) != data
                    for name, mode, data in files)):
            raise Rejection('export files changed / 匯出檔案已變更')
        publish(work, destination)
    except BaseException:
        shutil.rmtree(work)
        raise
    print('匯出完成 / Export complete: one initial commit')


def main():
    parser = argparse.ArgumentParser(description='Export release / 匯出發行版本')
    parser.add_argument('--root', type=pathlib.Path, default=pathlib.Path.cwd())
    parser.add_argument('--no-build', action='store_true',
                        help='skip the extra program build only; public CI still runs')
    parser.add_argument('destination', type=pathlib.Path)
    args = parser.parse_args()
    try:
        export(args.root.resolve(), args.destination.absolute(), not args.no_build)
        return 0
    except Rejection as exc:
        reason = str(exc)
    except subprocess.CalledProcessError:
        reason = '版本庫有變更或 Git 操作失敗 / Dirty repository or Git operation failed'
    except (OSError, ValueError, RuntimeError):
        reason = '無法處理匯出檔案 / Cannot process export files'
    print(f'匯出失敗 / Export failed: {reason}', file=sys.stderr)
    return 2


if __name__ == '__main__':
    leak_scan.configure_output()
    sys.exit(main())
