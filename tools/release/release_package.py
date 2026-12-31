"""Write and verify the Linux release archive's member layout."""
import contextlib
import gzip
import hashlib
import os
import pathlib
import re
import stat
import sys
import tarfile
import zlib

PROGRAM = 'bin/wefton'
# Directory keys end in a slash. The empty key is the archive root.
MEMBERS = {
    '': 0o755,
    'LICENSE': 0o644,
    'NOTICE': 0o644,
    'THIRD-PARTY/': 0o755,
    'THIRD-PARTY/crates-LICENSES.txt': 0o644,
    'THIRD-PARTY/oxllm-LICENSE': 0o644,
    'THIRD-PARTY/oxllm-NOTICE': 0o644,
    'bin/': 0o755,
    PROGRAM: 0o755,
}
ARCHIVE_LIMIT = 2 * 1024**3
PROGRAM_LIMIT = 512 * 1024**2
BLOCK = tarfile.BLOCKSIZE
ARCHIVE_ERRORS = (OSError, EOFError, ValueError, tarfile.TarError, zlib.error)


def member_layout(top):
    return {
        top + ('/' + name.rstrip('/') if name else ''):
        (tarfile.DIRTYPE if not name or name.endswith('/') else tarfile.REGTYPE, mode)
        for name, mode in MEMBERS.items()
    }


def archive_top(filename):
    name = pathlib.Path(filename).name
    if not re.fullmatch(r'wefton-[0-9][A-Za-z0-9._-]*\.tar\.gz', name):
        raise ValueError('invalid release archive name')
    return name.removesuffix('.tar.gz')


def write_archive(stage, top, destination, mtime):
    with tarfile.open(destination, 'w', format=tarfile.USTAR_FORMAT) as archive:
        for path, (kind, mode) in member_layout(top).items():
            info = archive.gettarinfo(str(stage / path), path)
            if info is None or info.type != kind:
                raise ValueError(f'invalid staged package member: {path}')
            info.mode, info.mtime = mode, mtime
            info.uid = info.gid = 0
            info.uname = info.gname = ''
            if kind == tarfile.REGTYPE:
                with (stage / path).open('rb') as source:
                    archive.addfile(info, source)
            else:
                archive.addfile(info)


def copy_archive(archive, destination):
    """Stage a private copy before validating or running a package."""
    with pathlib.Path(archive).open('rb') as source, destination.open('wb') as copied:
        check_archive_file(source)
        remaining = ARCHIVE_LIMIT
        for block in iter(lambda: source.read(1024 * 1024), b''):
            remaining -= len(block)
            if remaining < 0:
                raise ValueError('release archive exceeds size limit')
            copied.write(block)


def check_archive_file(source):
    info = os.fstat(source.fileno())
    if not stat.S_ISREG(info.st_mode) or info.st_size > ARCHIVE_LIMIT:
        raise ValueError('release archive is not a regular file within the size limit')


def archive_program_sha(archive, copy_to=None):
    """Validate all physical tar entries and hash the program from that stream."""
    context = (contextlib.nullcontext(archive) if hasattr(archive, 'read')
               else pathlib.Path(archive).open('rb'))
    with context as source, gzip.GzipFile(fileobj=source) as packed:
        check_archive_file(source)
        top = archive_top(source.name)
        expected = member_layout(top)
        program = f'{top}/{PROGRAM}'
        seen = set()
        total = 0
        digest = hashlib.sha256()
        # Read physical headers. TarFile iteration resolves PAX and GNU
        # metadata records and stops at the first terminator.
        for _ in range(len(expected) + 1):
            header = packed.read(BLOCK)
            if header == bytes(BLOCK):
                break
            if header[257:265] != tarfile.POSIX_MAGIC:
                raise ValueError('invalid release archive header')
            member = tarfile.TarInfo.frombuf(header, 'utf-8', 'strict')
            name = member.name
            if name in seen:
                raise ValueError(f'duplicate archive member: {name}')
            if name not in expected:
                raise ValueError(f'unexpected archive member: {name}')
            kind, mode = expected[name]
            if member.type != kind or member.mode != mode or member.linkname:
                raise ValueError(f'wrong type or mode for archive member: {name}')
            if member.size < 0 or (kind == tarfile.DIRTYPE and member.size):
                raise ValueError(f'invalid size for archive member: {name}')
            total += member.size
            if total > ARCHIVE_LIMIT or (name == program and member.size > PROGRAM_LIMIT):
                raise ValueError('release archive exceeds size limit')
            seen.add(name)
            remaining = member.size
            while remaining:
                block = packed.read(min(remaining, 1024 * 1024))
                if not block:
                    raise ValueError(f'truncated archive member: {name}')
                remaining -= len(block)
                if name == program:
                    digest.update(block)
                    if copy_to is not None:
                        copy_to.write(block)
            padding = -member.size % BLOCK
            if packed.read(padding) != bytes(padding):
                raise ValueError(f'invalid archive padding: {name}')
        missing = expected.keys() - seen
        if missing:
            raise ValueError(f'missing archive members: {", ".join(sorted(missing))}')
        # The second end marker and up to one record of zero padding.
        trailing = packed.read(tarfile.RECORDSIZE + 1)
        if len(trailing) < BLOCK or len(trailing) > tarfile.RECORDSIZE or any(trailing):
            raise ValueError('invalid release archive terminator or trailing members')
        return digest.hexdigest()


if __name__ == '__main__':
    stage, top, destination, mtime = sys.argv[1:]
    write_archive(pathlib.Path(stage), top, destination, int(mtime))
