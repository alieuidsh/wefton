"""Read a Git path without following links in the working tree."""
from contextlib import ExitStack
import os
import stat


def read_tracked(root, name, mode):
    parts = name.split('/')
    if any(part in ('', '.', '..') for part in parts):
        raise OSError('invalid tracked path')
    if mode not in (b'100644', b'100755', b'120000'):
        raise OSError('unsupported tracked entry')
    if os.name == 'nt':
        return _read_windows(root, parts, mode == b'120000')
    directory = os.O_DIRECTORY | os.O_NOFOLLOW
    parent = os.open(root, directory)
    try:
        for part in parts[:-1]:
            child = os.open(part, directory, dir_fd=parent)
            os.close(parent)
            parent = child
        leaf = parts[-1]
        info = os.stat(leaf, dir_fd=parent, follow_symlinks=False)
        if mode == b'120000' and stat.S_ISLNK(info.st_mode):
            return os.fsencode(os.readlink(leaf, dir_fd=parent))
        if not stat.S_ISREG(info.st_mode):
            raise OSError('expected a regular file')
        # The leaf can change after stat, even into a FIFO with no writer.
        fd = os.open(leaf, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=parent)
        with os.fdopen(fd, 'rb') as stream:
            opened = os.fstat(fd)
            if not stat.S_ISREG(opened.st_mode) or not os.path.samestat(info, opened):
                raise OSError('tracked file replaced')
            return stream.read()
    finally:
        os.close(parent)


def _read_windows(root, parts, link):
    # Windows lacks dir_fd. Hold each directory without write/delete sharing
    # until the leaf has been read, and open reparse points themselves.
    import ctypes
    from ctypes import wintypes
    import msvcrt

    if any('\\' in part or ':' in part for part in parts):
        raise OSError('invalid tracked path')
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    create = kernel.CreateFileW
    create.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
                       wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
    create.restype = wintypes.HANDLE
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    open_reparse = 0x00200000
    backup_semantics = 0x02000000
    with ExitStack() as handles:
        path = root
        for i, part in enumerate(['', *parts]):
            path = path / part
            leaf = i == len(parts)
            handle = create(str(path), 0x80000000 if leaf else 0, 1, None, 3,
                            open_reparse | backup_semantics, None)
            if handle == wintypes.HANDLE(-1).value:
                raise ctypes.WinError(ctypes.get_last_error())
            if not leaf:
                handles.callback(kernel.CloseHandle, handle)
            else:
                # The CRT takes ownership of the leaf handle.
                try:
                    fd = msvcrt.open_osfhandle(handle, os.O_RDONLY | os.O_BINARY)
                except OSError:
                    kernel.CloseHandle(handle)
                    raise
                stream = handles.enter_context(os.fdopen(fd, 'rb'))
            info = path.lstat()
            if info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                if leaf and link and stat.S_ISLNK(info.st_mode):
                    return os.fsencode(os.readlink(path))
                raise OSError('unexpected reparse point')
            if not leaf and not stat.S_ISDIR(info.st_mode):
                raise OSError('expected directory')
        if not stat.S_ISREG(info.st_mode):
            raise OSError('expected regular file')
        return stream.read()
