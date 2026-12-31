# Every way to ask the kernel for a key, tried by this program and by one it
# starts. Prints one line: `KEYS refused`, or what was not refused.
import ctypes, errno, mmap, os, platform, signal, sys
libc = ctypes.CDLL(None, use_errno=True)
x86 = platform.machine() == "x86_64"
ADD, REQUEST, KEYCTL = (248, 249, 250) if x86 else (217, 218, 219)
user = ctypes.c_long(-4)


def call(number, *args):
    made = libc.syscall(ctypes.c_long(number), *args)
    if number == ADD and made >= 0:
        # Not refused, which is what the test is about: the key still goes.
        libc.syscall(ctypes.c_long(KEYCTL), 9, ctypes.c_long(made), user)
    return "OK" if made >= 0 else errno.errorcode[ctypes.get_errno()]


def tries():
    seen = [
        ("add_key", call(ADD, b"user", b"wefton-probe", b"x", 1, user)),
        ("request_key", call(REQUEST, b"user", b"wefton-probe", None, 0)),
        ("search", call(KEYCTL, 10, user, b"user", b"wefton-probe", 0)),
        ("link", call(KEYCTL, 8, user, ctypes.c_long(-1))),
    ]
    try:
        with open("/proc/keys", encoding="utf-8") as listed:
            for line in listed:
                if " wefton:" in line:
                    serial = int(line.split()[0], 16)
                    # Without a buffer the kernel tells the length and copies nothing.
                    seen.append(("read", call(KEYCTL, 11, serial, None, 0, 0)))
    except OSError:
        pass
    return [f"{what}={made}" for what, made in seen if made != "EPERM"]


def ended(work):
    pid = os.fork()
    if pid == 0:
        try:
            work()
        finally:
            os._exit(0)
    status = os.waitpid(pid, 0)[1]
    return os.WTERMSIG(status) if os.WIFSIGNALED(status) else 0


def old_entry():
    # mov eax, 288 (keyctl of 32-bit programs); int 0x80; ret
    code = mmap.mmap(-1, 4096, prot=mmap.PROT_READ | mmap.PROT_WRITE | mmap.PROT_EXEC)
    code.write(b"\xb8\x20\x01\x00\x00\xcd\x80\xc3")
    at = ctypes.addressof(ctypes.c_char.from_buffer(code))
    ctypes.CFUNCTYPE(ctypes.c_long)(at)()


open_ways = tries()
if x86:
    if ended(lambda: call(0x40000000 + KEYCTL, 0, 0)) != signal.SIGSYS:
        open_ways.append("x32 entry")
    if ended(old_entry) != signal.SIGSYS:
        open_ways.append("32-bit entry")
if len(sys.argv) < 2:
    reader, writer = os.pipe()
    pid = os.fork()
    if pid == 0:
        os.dup2(writer, 1)
        os.execv(sys.executable, [sys.executable, "-I", "-c", SOURCE, "started"])
    os.close(writer)
    with os.fdopen(reader) as said:
        text = said.read().strip()
    os.waitpid(pid, 0)
    if text != "KEYS refused":
        open_ways.append(f"started: {text}")
print("KEYS " + (", ".join(open_ways) or "refused"), flush=True)
