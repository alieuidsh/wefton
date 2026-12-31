"""Run Git fixtures in disposable repositories with child-only settings."""
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TOOLS))
import export_release
import leak_scan
import release_package
sys.path.pop(0)


def package_archive(path, program, *, omit=(), before=(), change=None):
    """Write a release-layout fixture, optionally changing its tar entries."""
    top = path.name.removesuffix('.tar.gz')
    with tarfile.open(path, 'w:gz', format=tarfile.USTAR_FORMAT) as archive:
        for info, data in before:
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
        for name, (kind, mode) in release_package.member_layout(top).items():
            relative = name.removeprefix(top).lstrip('/')
            if relative in omit:
                continue
            info = tarfile.TarInfo(name)
            info.type, info.mode = kind, mode
            data = program if relative == release_package.PROGRAM else b'text\n'
            if change:
                change(relative, info)
            if info.type == tarfile.REGTYPE:
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))
            else:
                archive.addfile(info)


def environment(**overrides):
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith('GIT_')}
    env.update(GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull,
               GIT_AUTHOR_NAME='Test', GIT_AUTHOR_EMAIL='test@example.invalid',
               GIT_COMMITTER_NAME='Test', GIT_COMMITTER_EMAIL='test@example.invalid',
               PYTHONIOENCODING='utf-8')
    env.update(overrides)
    return env


def git(root, *args, **overrides):
    return subprocess.run(['git', '-C', root, *args], env=environment(**overrides),
                          capture_output=True, check=True).stdout.strip()


def cli(script, root, *args, **overrides):
    return subprocess.run([sys.executable, TOOLS / script, '--root', root, *args],
                          env=environment(**overrides), capture_output=True,
                          encoding='utf-8', timeout=10)


class Repository(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.root = self.base / 'source'
        self.out = self.base / 'export'
        self.root.mkdir()
        self.git('init', '-q', '--template=')
        # Extra words come from the maintainer-only file; fixtures use a made-up one.
        (self.root / 'release-private').mkdir()
        (self.root / 'release-private/release.json').write_text(
            json.dumps({'patterns': {'seat': r'(?i)\bseat-word-[0-9]+\b'}}))

    def git(self, *args, **overrides):
        return git(self.root, *args, **overrides)

    def track(self, name, data):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        self.git('add', '--', name)
        return path

    def commit(self):
        self.git('commit', '-qam', 'fixture')

    def scan(self, **overrides):
        if overrides:
            return cli('leak_scan.py', self.root, **overrides)
        return invoke(leak_scan, '--root', self.root)

    def export(self, **overrides):
        if overrides:
            return cli('export_release.py', self.root, self.out, **overrides)
        return invoke(export_release, '--root', self.root, self.out)


def invoke(module, *args):
    """Exercise the real CLI parser, exit status and streams without a Python startup."""
    import contextlib
    import io
    from unittest.mock import patch

    argv = [module.__file__, *map(str, args)]
    stdout, stderr = io.StringIO(), io.StringIO()
    with (patch.object(sys, 'argv', argv), contextlib.redirect_stdout(stdout),
          contextlib.redirect_stderr(stderr)):
        status = module.main()
    return subprocess.CompletedProcess(argv, status, stdout.getvalue(), stderr.getvalue())
