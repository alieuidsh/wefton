"""Small bounded process, file and journal operations for the controller."""
import hashlib
import json
import os
from pathlib import Path
import re
import resource
import selectors
import signal
import stat
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
LIMIT = 2 << 20
SAFE = {"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "HOME": "/nonexistent",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_TERMINAL_PROMPT": "0", "GIT_OPTIONAL_LOCKS": "0"}
BUS = dict(SAFE, XDG_RUNTIME_DIR=f"/run/user/{os.getuid()}")
END = float("inf")


def remaining(seconds):
    left = min(seconds, END - time.monotonic())
    if left <= 0:
        raise TimeoutError
    return left


def read(path, limit=LIMIT):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as f:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError("not a regular file")
        data = f.read(limit+1)
    if len(data) > limit:
        raise ValueError("oversize")
    return data.decode()


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def save(path, value):
    """Publish one file atomically. The enclosing run has one locked writer."""
    path = Path(path)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        try:
            f.write(value.encode())
            f.flush()
            os.fsync(f.fileno())
            os.replace(f.name, path)
            fd = os.open(path.parent, os.O_DIRECTORY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        finally:
            Path(f.name).unlink(missing_ok=True)


def limits():
    resource.setrlimit(resource.RLIMIT_AS, (256 << 20,)*2)
    resource.setrlimit(resource.RLIMIT_FSIZE, (128 << 10,)*2)
    resource.setrlimit(resource.RLIMIT_CPU, (3, 3))


def run(args, *, stdin="", seconds=25, env=SAFE, cwd=None, isolated=False):
    """Bound time and output while reading. No vendor stdout goes to the terminal."""
    end = time.monotonic()+remaining(seconds)
    with tempfile.TemporaryFile() as source, selectors.DefaultSelector() as poll:
        source.write(stdin.encode())
        source.seek(0)
        p = subprocess.Popen(args, stdin=source, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                             cwd=cwd, env=env, preexec_fn=limits if isolated else None)
        try:
            poll.register(p.stdout, selectors.EVENT_READ)
            data = bytearray()
            while True:
                if not poll.select(remaining(end-time.monotonic())):
                    raise TimeoutError
                chunk = os.read(p.stdout.fileno(), 65536)
                if not chunk:
                    break
                data.extend(chunk)
                if len(data) > LIMIT:
                    raise ValueError("output cap")
            try:
                rc = p.wait(timeout=remaining(end-time.monotonic()))
            except subprocess.TimeoutExpired:
                raise TimeoutError from None
            return rc, data.decode(errors="replace")
        finally:
            p.stdout.close()
            if p.pid > 1 and p.poll() is None:
                p.kill()  # unreaped, direct child only
                p.wait(timeout=5)


def checked(args, **kw):
    code, text = run(args, **kw)
    if code:
        raise RuntimeError(f"{Path(args[0]).name} exited {code}")
    return text.strip()


def git(repo, *args):
    return checked(["git", "-C", repo, "-c", "core.hooksPath=/dev/null",
                    "-c", "user.name=Toolroom", "-c", "user.email=test@example.invalid",
                    *args], seconds=10)


def commit(repo):
    git(repo, "add", "-A")
    git(repo, "commit", "-qm", "Toolroom")
    return git(repo, "rev-parse", "HEAD")


def manager(*args):
    return checked(["systemctl", "--user", *args], env=BUS, seconds=20)


def main_pid(unit):
    return int(manager("show", "--value", "--property=MainPID", unit))


def runner_unit(data, project):
    slug = re.sub("[^a-z0-9]+", "-", project.lower())[:32].rstrip("-")
    key = digest(str(data.resolve()) + "\0" + project)
    return f"wefton-runner-{slug}-{key[:12]}.service"


def pin(pid):
    if pid <= 1 or pid == os.getpid():
        raise ValueError("unsafe pid")
    fd = os.pidfd_open(pid)
    try:
        if os.stat(f"/proc/{pid}").st_uid != os.getuid():
            raise ValueError("foreign pid")
        return fd
    except BaseException:
        os.close(fd)
        raise


def interrupt(unit, marker, matches, crash, stop, sample):
    """Pin service and active CLI before either signal. Refuse an ambiguous target."""
    parent = main_pid(unit)
    if parent <= 1:
        return False
    try:
        leader = pin(parent)
    except ProcessLookupError:
        return False
    try:
        cmd = read(f"/proc/{parent}/cmdline", 65536).split("\0")
        if any(str(value) not in cmd for value in marker) or main_pid(unit) != parent:
            raise ValueError("unit identity")
        pid = matches(parent)
        if not pid or pid <= 1 or pid == parent:
            return False
        child = pin(pid)
        try:
            if matches(parent) != pid or main_pid(unit) != parent:
                return False
            sample()
            if crash:
                signal.pidfd_send_signal(child, signal.SIGKILL)
                signal.pidfd_send_signal(leader, signal.SIGKILL)
            else:
                stop()
            return [parent, pid]
        finally:
            os.close(child)
    finally:
        os.close(leader)
