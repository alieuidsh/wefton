# Part of the sandbox probe: where to look for host sockets. The whole disk
# is never walked; a socket somewhere else is known from the host's own list
# of listening sockets (/proc/net/unix).
import os, stat, subprocess, sys

SOCKET_PLACES = ("/run", "/var/run", "/tmp", "/var/tmp", "/var/lib", "/dev/shm")


def host_sockets(trees, folders, view, listed):
    found = set()
    for start, depth in [(tree, []) for tree in trees] + [(f, ["-maxdepth", "1"]) for f in folders]:
        if not os.path.isdir(start):
            continue
        walk = subprocess.run(["find", start] + depth + ["-type", "s", "-print"],
                              capture_output=True, text=True)
        found.update(line for line in walk.stdout.split("\n") if line)
    for line in listed:
        for path in (line, view + line):
            try:
                if stat.S_ISSOCK(os.stat(path).st_mode):
                    found.add(path)
            except OSError:
                pass
    return sorted(found)
