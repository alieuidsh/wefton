"""Section D replay. Use only worker commands to operate the applications."""
import json
import re
import struct
import subprocess
import time
import zipfile
import zlib
from pathlib import Path


def cmd(*args, stdin=None, code=0):
    began = time.monotonic()
    p = subprocess.run(["wefton", "desktop", *args], capture_output=True, text=True, input=stdin, timeout=40)
    elapsed = round(1000*(time.monotonic()-began))
    wait = json.loads(p.stdout).get("wait_ms", 0) if p.stdout.startswith("{") else 0
    print(args[0], elapsed, wait, flush=True)
    assert p.returncode == code, (args, p.stdout, p.stderr)
    return p.stdout


def act(*args):
    reply = json.loads(cmd("act", *args, "--json"))
    assert reply["done"] and reply["change"], reply
    assert Path(reply["path"]).read_bytes()[:8] == b"\x89PNG\r\n\x1a\n", reply
    return reply["change"]


def key(name):
    return act("press", name)


def ref(label, index=0):
    for _ in range(12):
        lines = cmd("find", label).splitlines()
        hits = [s.split()[0] for s in lines if re.match(r"e\d+", s)]
        if len(hits) > index:
            return hits[index]
        time.sleep(.1)
    raise AssertionError((label, lines, cmd("tree")))


def check(path, expected):
    for _ in range(25):
        if Path(path).exists() and Path(path).read_text().strip() == expected:
            return
        time.sleep(.08)
    raise AssertionError((path, expected, cmd("tree")))


def start(*args):
    reply = json.loads(cmd("start", "--json", "--app", *args))
    assert Path(reply["path"]).is_file() and "tree" in reply, reply
    return reply["tree"]


def batch(lines):
    result = json.loads(cmd("batch", "-", "--json", stdin=lines))
    assert result["ok"] and all(s["status"] == "done" for s in result["steps"]), result
    assert Path(result["path"]).is_file(), result
    return result


def png(name, w, h):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    Path(name).write_bytes(b"\x89PNG\r\n\x1a\n" +
        chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) +
        chunk(b"IDAT", zlib.compress((b"\0" + b"\x10\x80\x30" * w) * h)) + chunk(b"IEND", b""))


def script(name, text):
    f = Path(name + ".sh")
    f.write_text("#!/bin/sh\n" + text + "\n")
    f.chmod(0o755)
    return "./" + str(f)


def floor_start(*args):
    return floor_command("start", "--json", "--app", "env", "NO_AT_BRIDGE=1", "GTK_A11Y=none", *args)


def floor_command(*args):
    # Drive only the pixels. In particular, never use a ref, find or tree.
    import ctypes as c
    r = json.loads(cmd(*args))
    assert r["ok"] and r.get("done", True), r
    png = c.CDLL("libgdk_pixbuf-2.0.so.0")
    png.gdk_pixbuf_new_from_file.restype = c.c_void_p
    png.gdk_pixbuf_get_pixels.restype = c.c_void_p
    image = c.c_void_p(png.gdk_pixbuf_new_from_file(r["path"].encode(), None))
    assert image and png.gdk_pixbuf_get_width(image) == 1280 and png.gdk_pixbuf_get_height(image) == 800
    assert png.gdk_pixbuf_get_n_channels(image) == 3
    pixels = c.string_at(png.gdk_pixbuf_get_pixels(image), 1280 * 800 * 3)
    png.g_object_unref(image)
    assert pixels.count(0) < len(pixels), args
    return r.get("change", "")


def floor_act(*args):
    return floor_command("act", *args, "--json")


def floor_key(name):
    return floor_act("key", name)


def floor_check(path, expected):
    for _ in range(25):
        if Path(path).exists() and Path(path).read_text().strip() == expected:
            return
        time.sleep(.08)
    raise AssertionError((path, expected, Path(path).read_bytes()[:256] if Path(path).is_file() else None))


def floor_replay(job):
    if job == "Rthunar":
        folder = Path("files")
        (folder / "backup").mkdir(parents=True)
        (folder / "plan.txt").write_text("the plan\n")
        floor_start("thunar", "/work/files")
        floor_act("370,110", "click")
        floor_key("ctrl+c")
        floor_act("235,110", "double-click")
        floor_key("ctrl+v")
        floor_check("files/backup/plan.txt", "the plan")
        floor_check("files/plan.txt", "the plan")
        return
    if job == "Rxedit":
        path = Path("server.ini")
        path.write_text("[server]\nport=8000\n")
        floor_start("xedit", path.name)
        floor_act("95,132", "click")
        floor_key("ctrl+e")
        for _ in range(4):
            floor_key("BackSpace")
        floor_act("type", "9090")
        floor_act("48,10", "click")
        floor_check(path, "[server]\nport=9090")
        return
    if job == "Rbitmap":
        path = Path("icon.xbm")
        path.write_text("#define icon_width 8\n#define icon_height 8\nstatic unsigned char icon_bits[] = {\n  0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07 };\n")
        floor_start("bitmap", path.name)
        floor_act("62,421", "click")
        floor_act("155,181", "drag", "to", "396,420")
        floor_key("ctrl+s")
        assert path.read_text().lower().count("0xff") == 8, path.read_text()
        return
    if job == "Rgnumeric":
        src = "Item,Amount\nChairs,120\nDesks,340\nLamps,75\n"
        Path("sales.csv").write_text(src)
        floor_start("gnumeric", "sales.csv")
        floor_act("86,273", "click")
        floor_act("type", "Total")
        floor_key("Tab")
        floor_act("type", "=SUM(B2:B4)")
        floor_key("Return")
        floor_act("391,12", "click")
        floor_act("465,289", "click")
        # A highlighted submenu item can still be awaiting activation.
        if floor_act("666,314", "click") == "picture changed":
            floor_key("Return")
        floor_key("ctrl+a")
        floor_act("type", "/work/total.csv")
        floor_key("Return")
        floor_check("total.csv", src + "Total,535")
        floor_check("sales.csv", src.strip())
        return
    if job == "Rdrawing":
        # Opposite colors at the two edges distinguish a real flip from an unchanged save.
        import ctypes as c
        pix = c.CDLL("libgdk_pixbuf-2.0.so.0")
        ptr = c.c_void_p
        pix.gdk_pixbuf_new.restype = pix.gdk_pixbuf_new_from_file.restype = ptr
        pix.gdk_pixbuf_get_pixels.restype = c.POINTER(c.c_ubyte)
        image = ptr(pix.gdk_pixbuf_new(0, 0, 8, 320, 160))
        data = pix.gdk_pixbuf_get_pixels(image)
        blue, red = bytes([40, 90, 200]), bytes([220, 60, 40])
        raw = (blue * 160 + red * 160) * 160
        c.memmove(data, raw, len(raw))
        assert pix.gdk_pixbuf_save(image, b"banner.png", b"png", None, None)
        floor_start("drawing", "/work/banner.png")
        floor_act("290,318", "click")
        floor_act("61,72", "click")
        floor_act("477,526", "click")
        floor_act("881,531", "click")
        floor_key("ctrl+s")
        saved = ptr(pix.gdk_pixbuf_new_from_file(b"banner.png", None))
        assert saved and pix.gdk_pixbuf_get_width(saved) == 320 and pix.gdk_pixbuf_get_height(saved) == 160
        data = pix.gdk_pixbuf_get_pixels(saved)
        n = pix.gdk_pixbuf_get_n_channels(saved)
        assert bytes(data[:3]) == red and bytes(data[319*n:319*n+3]) == blue
        return

    if job == "Rplainpad":
        floor_start("mousepad")
        floor_act("50,114", "click")
        floor_act("type", "fruit")
        floor_key("ctrl+s")
        floor_key("ctrl+a")
        floor_act("type", "/work/fruit.txt")
        floor_key("Return")
        floor_check("fruit.txt", "fruit")
        return
    if job == "Rplainterm":
        floor_start("xterm")
        floor_act("50,50", "click")
        floor_act("type", "echo hello > hello.txt")
        floor_key("Return")
        floor_check("hello.txt", "hello")
        return
    if job == "Rplainzen":
        floor_start("zenity", "--entry")
        assert "popup" in floor_act("120,93", "right-click")
        floor_key("Escape")
        assert "picture changed" in floor_act("type", "works")
        return
    raise AssertionError(job)


def replay(job):
    if job == "Woperands":
        start("python3", "panel.py", "Save")
        field = ref("type")
        act(field, "type", "Original")
        for bad in [f"{field} type --append", f"{field} type --replace",
                    f"{field} type --replace --append", 'click ""', 'act "" type lost']:
            cmd("batch", "-", stdin=f"{field} type WRONG\n{bad}\n", code=2)
            assert 'value="Original"' in cmd("tree"), bad
        cmd("act", "click", "", code=2)
        return
    if job in ("Wscope", "Wmenu"):
        for name in ("list.py", "spins.py"):
            Path(name).write_bytes(Path("windows.py").read_bytes())
            start("python3", name)
        box, write = ref("list box"), ref("Write")
        if job == "Wscope":
            cmd("act", box, "select", write, code=1)
            cmd("act", box, "select", "75,85", code=1)
            cmd("act", "1270,790", "select", "Write", code=2)
            act(box, "select", "quince")
            act("menu", "Actions > Choose")
            check("chosen.txt", "quince")
        else:
            cmd("act", box, "menu", "Actions > Write", code=1)
            cmd("act", "menu", "Write > Pending", code=1)
            assert not Path("sizes.txt").exists(), "activated a button as a menu"
            cmd("act", "menu", "Actions > Choose > Wrong", code=1)
            assert not Path("chosen.txt").exists(), "activated a leaf as a submenu"
            key("Escape")
            result = json.loads(cmd("batch", "-", "--json", code=1,
                stdin='menu "Actions > Write"\nclick Write'))
            assert [s["status"] for s in result["steps"]] == ["stopped", "skipped"], result
        assert not Path("sizes.txt").exists(), "clicked Write in the other application"
        return
    if job == "Wmiss":
        start("python3", "panel.py", "Save")
        act("20,15", "type", "Original")
        cmd("act", "1270,790", "type", "WRONG", code=1)
        cmd("act", "1270,790", "key", "BackSpace", code=1)
        assert 'value="Original"' in cmd("tree")
        return
    if job == "Wpoint":
        panel = Path("panel.py").read_text().replace("for child in (entry,button)",
            'other = P(call("entry_new", P))\nfor child in (entry,other,button)')
        Path("pair.py").write_text(panel)
        start("python3", "pair.py", "Save")
        first, second = ref("type"), ref("type", 1)
        act("20,15", "click")
        key("Tab")
        act("20,15", "type", "chosen")
        key("Tab")
        act("20,15", "key", "ctrl+a")
        act("20,15", "type", "replaced")
        view = cmd("tree")
        assert f'{first} text value="replaced"' in view and f'{second} text value=""' in view, view
        return
    if job == "Wtitle":
        panel = Path("panel.py").read_text().replace('call("widget_show_all"',
            'call("window_set_title", None, win, S(sys.argv[1].encode()))\ncall("widget_show_all"')
        Path("titled.py").write_text(panel)
        for name in ("記帳", "報表,會計@台北"):
            tree = start("python3", "titled.py", name)
            assert tree["windows"][0].startswith(f'window "{name}"'), tree
            if name == "記帳":
                first = ref("type")
        act("window 記帳", "type", "第一")
        act("window 報表,會計@台北", "type", "第二")
        view = cmd("tree")
        assert f'{first} text value="第一"' in view and 'value="第二"' in view, view
        return
    if job == "Winsert":
        start("python3", "panel.py", "Save")
        act("20,15", "type", "中文")
        key("Left")
        result = batch("type 中文\nkey End")
        step = result["steps"][0]
        assert step["value"] == "中中文文" and "otherwise" not in step["change"], step
        assert 'value="中中文文"' in cmd("tree")
        return
    if job in ("Wpopup", "Rpopup"):
        if job == "Wpopup":
            start("python3", "panel.py", "Test")
            act("43,15", "right-click")
        else:
            start("zenity", "--entry")
            act("120,93", "right-click")
        view = json.loads(cmd("tree", "--json"))
        assert any(w.startswith("popup ") for w in view["windows"]), view
        assert Path(view["path"]).is_file()
        act("key", "Escape")
        closed = json.loads(cmd("tree", "--json"))
        assert not any(w.startswith("popup ") for w in closed["windows"]), closed
        assert Path(view["path"]).read_bytes() != Path(closed["path"]).read_bytes()
        return
    if job == "Wx11":
        # A late override-redirect client. Repaint on the next expose
        # after mapping and record keys independently of the picture.
        Path("plain.py").write_text("""
import ctypes as c, time
x = c.CDLL("libX11.so.6")
x.XOpenDisplay.restype = c.c_void_p
d = c.c_void_p(x.XOpenDisplay(None))
root = x.XDefaultRootWindow(d)
w = x.XCreateSimpleWindow(d, root, 70, 80, 260, 140, 0, 0, 0)
x.XStoreName(d, w, b"Late surface")
attrs = (c.c_long * 24)()
attrs[11] = 1  # override_redirect
x.XChangeWindowAttributes(d, w, 1 << 9, attrs)
x.XSelectInput(d, w, 1 | (1 << 15))
x.XSync(d, 0)
time.sleep(.35)
x.XMapWindow(d, w)
event = (c.c_int * 48)()
exposed = False
while True:
    x.XNextEvent(d, event)
    if event[0] == 12:
        if exposed:
            x.XSetWindowBackground(d, w, 0x40a0ff)
            x.XClearWindow(d, w)
        exposed = True
    if event[0] == 2:
        with open("keys.txt", "a") as out:
            out.write("k")
""")
        view = start("python3", "plain.py")
        assert view["windows"] == ['popup "Late surface" at 70,80 260x140'], view
        assert json.loads(cmd("shot", "--json"))["nonblank"]
        result = batch("click 100,100\nkey Left\ntype a")
        assert "nothing visible changed" in result["steps"][1]["change"], result
        check("keys.txt", "kk")
        return
    if job == "Wstack":
        code = Path("panel.py").read_text().replace('call("widget_show_all"', '''
call("window_set_title", None, win, S(sys.argv[1].encode()))
@c.CFUNCTYPE(None, P, P)
def changed(*args):
    open(sys.argv[1] + ".txt", "w").close()
gtk.g_signal_connect_data(entry, S(b"changed"), changed, P(), P(), 0)
call("window_move", None, win, c.c_int(int(sys.argv[2])), c.c_int(0))
call("widget_show_all"''')
        Path("pair.py").write_text(code)
        start("python3", "pair.py", "Left", "0")
        start("python3", "pair.py", "Right", "90")
        act("20,15", "click")
        act("type", "chosen")
        assert Path("Left.txt").exists() and not Path("Right.txt").exists()
        act("window Right", "key", "shift+a")
        assert Path("Right.txt").exists()
        return
    if job in ("Rgnumeric", "Rthunar", "Rbitmap", "Rxedit", "Rdrawing", "Rplainpad", "Rplainterm", "Rplainzen"):
        return floor_replay(job)
    if job == "Rinsert":
        path = Path("notes.txt")
        path.write_text("one\ntwo\n  three")
        start(script("indent", "set -e\nexport GSETTINGS_BACKEND=keyfile\n"
                     "gsettings set org.xfce.mousepad.preferences.view auto-indent true\n"
                     "exec mousepad notes.txt"))
        key("ctrl+End")
        delta = act("type", "!")
        assert "15 characters -> 16 characters" in delta, delta
        delta = act("type", "\nfour")
        assert "typed; the field changed otherwise too" in delta and "16 characters -> 23 characters" in delta, delta
        key("ctrl+Home")
        key("Down")
        key("Right")
        delta = act("type", "X")
        assert "23 characters -> 24 characters" in delta, delta
        batch("key Return\ntype Y\nkey Tab\ntype Z")
        key("ctrl+s")
        check(path, "one\ntX\nY\tZwo\n  three!\n  four")
        return
    if job == "Rcaret":
        path = Path("notes.txt")
        path.write_text("one\ntwo\nthree")
        start("mousepad", path.name)
        field = ref("three")
        key("ctrl+End")
        act(field, "click")
        delta = act(field, "type", "\nfour")
        key("ctrl+s")
        check(path, "one\ntwo\nthree\nfour")
        assert "3 lines -> 4 lines" in delta and "13 characters -> 18 characters" in delta, delta
        key("ctrl+Home")
        key("Down")
        key("Right")
        act(field, "type", "文")
        act(field, "type", "!")
        key("ctrl+s")
        check(path, "one\nt文!wo\nthree\nfour")
        act(field, "set", "reset")
        act(field, "type", "final", "--replace")
        key("ctrl+s")
        check(path, "final")
        return
    if job == "Wpartial":
        Path("partial.py").write_bytes(Path("windows.py").read_bytes())
        start("python3", "partial.py")
        act(ref("two"), "set", "two")
        key("End")
        key("shift+Left")
        key("shift+Left")
        delta = act("type", "X")
        assert "3 characters -> 2 characters" in delta and "changed otherwise too" in delta, delta
        assert 'value="tX"' in cmd("tree")
        delta = act("type", "X")
        assert "2 characters -> 3 characters" in delta and "otherwise" not in delta, delta

        def rejected():
            reply = json.loads(cmd("act", "type", "X", "--json", code=1))
            assert not reply["done"] and "failed" in reply["change"], reply
            return reply["value"]

        key("ctrl+a")
        assert rejected() == "X"  # Changed, but fewer occurrences.
        key("ctrl+Tab")
        assert rejected() == "locked"
        act(ref("Block"), "click")
        ref("Dismiss")
        rejected()
        return
    if job == "Wloss":
        Path("loss.py").write_bytes(Path("windows.py").read_bytes())
        start("python3", "loss.py")
        reply = cmd("act", ref("first"), "type", "!", code=1)
        assert reply.startswith("WARNING:") and "key ctrl+z" in reply.splitlines()[0], reply
        assert "2 lines -> 1 lines" in reply and "12 characters -> 6 characters" in reply, reply
        reply = act(ref("second"), "type", "--append", "!")
        assert "changed otherwise too" in reply and "6 characters -> 8 characters" in reply, reply
        assert 'value="second!+"' in cmd("tree")
        return
    if job == "Wspins":
        Path("spins.py").write_bytes(Path("windows.py").read_bytes())
        start("python3", "spins.py")
        tree = cmd("tree")
        for name, value in [("Width", "31"), ("Height", "52")]:
            field = ref(name)
            assert f'spin button "{name}"' in tree, tree
            act(field, "set", value)
        act(ref("Write"), "click")
        check("sizes.txt", "31,52")
        return
    if job == "RnoTree":
        # Keep the real GTK dialog and X input, but withhold AT-SPI refs.
        view = start("env", "NO_AT_BRIDGE=1", "mousepad")
        assert not view["items"] and "wefton desktop act type" in view["hint"], view
        act("type", "milk\nrice\ntea")
        dialog = cmd("act", "key", "ctrl+s")
        assert "Save As" in dialog and ".png" in dialog and "wefton desktop act type" in dialog, dialog
        reply = cmd("tree")
        path = Path(reply.splitlines()[0])
        with path.open("rb") as picture:
            assert picture.read(8) == b"\x89PNG\r\n\x1a\n", reply
        assert "desktop shot" in reply and "Use the picture" not in reply, reply
        for args in [("type", "/work/name.txt"), ("key", "Return")]:
            reply = cmd("act", *args)
            assert "Use the picture" not in reply, reply
        check("name.txt", "milk\nrice\ntea")
        return
    if job == "Wstall":
        # Skip exactly one reply from the GTK app's own accessibility bridge.
        import textwrap
        hook = textwrap.dedent("""
        from pathlib import Path
        atspi = c.CDLL("libatspi.so.0")
        dbus = c.CDLL("libdbus-1.so.3")
        atspi.atspi_get_a11y_bus.restype = P
        dbus.dbus_message_is_method_call.argtypes = [P, S, S]
        @c.CFUNCTYPE(c.c_int, P, P, P)
        def drop_one(bus, msg, data):
            if (dbus.dbus_message_is_method_call(msg, b"org.a11y.atspi.Accessible", b"GetChildren")
                    and Path("armed").exists()):
                Path("armed").rename("dropped")
                return 0
            return 1
        bus = P(atspi.atspi_get_a11y_bus())
        assert bus and dbus.dbus_connection_add_filter(bus, drop_one, P(), P())
        """)
        Path("stall.py").write_text(Path("panel.py").read_text().replace('call("main",None)',hook+'call("main",None)'))
        start("python3", "stall.py", "AfterStall")
        ref("AfterStall")
        Path("armed").touch()
        reply = cmd("tree")
        assert Path("dropped").exists() and "AfterStall" in reply, reply
        return
    if job == "Wretry":
        cmd("start")
        # One tree command spans a late registration. No polling by the worker.
        Path("late.py").write_text("import time; time.sleep(.3)\n" + Path("panel.py").read_text())
        child = subprocess.Popen(["python3", "late.py", "LateRegistration"])
        reply = cmd("tree")
        assert child.poll() is None and "LateRegistration" in reply, reply
        return
    if job == "Wfront":
        Path("slow.py").write_text("import time; time.sleep(1.1)\n" + Path("panel.py").read_text())
        reply = json.loads(cmd("start", "--json", "--app", "python3", "slow.py", "Late"))
        assert "Late" in str(reply["tree"]["items"]), reply
        assert json.loads(cmd("shot", "--json"))["nonblank"]
        cmd("click", "24,17")
        act("front", "type", "First")
        assert "First" in cmd("tree")
        act("front window", "key", "ctrl+a")
        text = "0123456789abcdefGHIJ" * 10
        cmd("type", text)
        assert text in Path(json.loads(cmd("tree", "--json"))["full_path"]).read_text() or text[:159] in cmd("tree")
        cmd("key", "ctrl+a")
        act("type", "Second")
        assert 'value="Second"' in cmd("tree")
        act("66,15", "key", "ctrl+a")
        act("66,15", "type", "432187654321")
        assert 'value="432187654321"' in cmd("tree")
        cmd("scroll", "down", "1")
        return
    if job == "Rtext":
        Path("notes.txt").write_text("initial")
        start("mousepad", "notes.txt")
        for n in range(10):
            text = (str(n) + "abcdefghIJ123456789") * 10
            assert len(text) == 200
            cmd("key", "ctrl+a")
            cmd("type", text)
            cmd("key", "ctrl+s")
            check("notes.txt", text)
        return
    if job == "Rsnap":
        for verb in ("tree", "snap", "snapshot"):
            reply = cmd(verb)
            assert "No window is open" in reply and "wefton desktop start --app <command>" in reply, reply
            assert "/work/name.txt" not in reply
        start("galculator")
        for verb in ("snap", "snapshot"):
            assert 'toggle button "sqrt"' in cmd(verb)
        return
    if job == "Rpress":
        tree = start("galculator")
        assert "act press" in str(tree["hint"]), tree
        bad = subprocess.run(["wefton", "desktop", "act", "press", "4321?"], capture_output=True, text=True, timeout=10)
        assert bad.returncode and "?" in bad.stdout + bad.stderr, bad
        assert 'text value="0"' in cmd("tree")
        reply = json.loads(cmd("act", "press", "4321*8765=", "--json"))
        assert reply["pressed"] == list("4321*8765=") and reply["value"] == "37873565", reply
        print(reply["change"], flush=True)
        reply = cmd("act", "press", "AC", "4", "9", "sqrt", "=")
        assert 'value="7"' in reply and '"sqrt"' in reply, reply
        print(reply, flush=True)
        # A real foreground window with a checkable first control and
        # two identical names. A calculator button behind it cannot match.
        extras = """
call("window_set_title", None, win, S(b"Duplicates"))
for label in (b"First", b"Same", b"Same"):
    button = P(call("toggle_button_new_with_label", P, S(label)))
    call("container_add", None, box, button)
"""
        source = Path("panel.py").read_text()
        Path("duplicates.py").write_text(source.replace('call("widget_show_all"', extras + 'call("widget_show_all"'))
        start("python3", "duplicates.py", "Other")
        before = cmd("tree")
        ids = re.findall(r'(e[0-9]+)@.*?button "Same"', before)
        assert len(ids) == 2, before
        for name in ("Same", "4"):
            bad = subprocess.run(["wefton", "desktop", "act", "press", "First", name], capture_output=True, text=True, timeout=10)
            error = bad.stdout + bad.stderr
            assert bad.returncode and name in error, bad
            if name == "Same":
                assert all(i in error for i in ids), error
            first = next(line for line in cmd("tree").splitlines() if 'button "First"' in line)
            assert "checked" not in first, first
        return
    if job == "Rbuttons":
        tree = start("galculator")
        assert not any("type]" in item for item in tree["items"]), tree
        buttons = {label: target for item in tree["items"]
                   if (hit := re.match(r'(e\d+)@\d+ toggle button "([^"]+)"', item))
                   for target, label in [hit.groups()]}
        result = batch("\n".join(buttons[ch] + " click" for ch in "4321*8765="))
        assert 'clicked "2"' in result["steps"][2]["change"], result
        assert 'value="37873565"' in cmd("tree")
        act("click", "Paper Mode")
        field = ref("type")
        assert 'value="4321*8765"' in cmd("act", field, "type", "4321*8765")
        key("Return")
        assert 'table cell "37873565"' in cmd("tree")
        return
    if job == "Rproduct":
        start("galculator")
        for n in range(20):
            if n:
                key("Escape")
            if n % 2:
                act("50,50", "type", "4321*8765=")
            else:
                batch("type 4321*8765\nkey Return")
            assert 'value="37873565"' in cmd("tree").replace(",", ""), n
        return
    if job == "Rdigits":
        start("galculator")
        samples = ["43218765432" + str(n) for n in range(10)]
        for digits in [*samples, "222222", "121212"]:
            cmd("key", "Escape")
            cmd("type", digits)
            display = cmd("tree").replace(",", "").replace(" ", "")
            assert f'value="{digits}"' in display, (digits, display)
        return
    if job == "Wmodal":
        Path("chooser.py").write_bytes(Path("windows.py").read_bytes())
        start("python3", "chooser.py")
        # A standalone AT-SPI DoAction can leave GTK nested inside
        # gtk_dialog_run. No following wait step signals a dialog here.
        assert "Save as" in act("click", "Write")
        batch("type standalone.txt\nkey Return")
        check("standalone.txt", "1")
        return
    if job == "Wsave":
        Path("chooser.py").write_bytes(Path("windows.py").read_bytes())
        start("python3", "chooser.py")
        field = ref("spin button")
        result = json.loads(cmd("batch", "-", "--json",
            stdin=f'{field} set 17\nclick Write\nwait "Save as"\ntype "count.txt"\nkey Return\n'))
        assert result["ok"] and len(result["steps"]) == 5, result
        check("count.txt", "17")
        return
    if job == "Wlazy":
        # No worker CLI call until the bare program can prove its window
        # has opened. Check that even the private bus is off while idle.
        root = Path("/tmp/wefton-desktop")
        assert not (root/"session.json").exists()
        assert not (root/"run/bus.sock").exists()
        panel = Path("panel.py").read_text().replace('call("main",None)', 'open("ready","w").close();call("main",None)')
        Path("alone.py").write_text(panel)
        child = subprocess.Popen(["python3", "alone.py", "PlainFirst"])
        for _ in range(125):
            if Path("ready").exists() or child.poll() is not None:
                break
            time.sleep(.08)
        assert Path("ready").exists() and child.poll() is None
        ref("PlainFirst")
        return
    if job == "Wbatch":
        for args in [("tree",), ("find", "Name")]:
            empty = json.loads(cmd(*args, "--json"))
            assert Path(empty["path"]).is_file(), empty
            assert "wefton desktop start --app" in empty["hint"], empty
        shots = Path("/tmp/wefton-desktop/shots")
        saved = shots.rename(shots.with_name("original-shots"))
        shots.touch()
        for args in [("tree",), ("find", "Name")]:
            view = json.loads(cmd(*args, "--json"))
            assert view["ok"] and view["picture_error"] and not view.get("path"), view
        shots.unlink()
        saved.rename(shots)
        start("python3", "panel.py", "Confirm")
        field = ref("type")
        for invalid in ["key Bogus", "scroll down 99999", "click 1280,100", "key Return\n"*22 + "key Bogus"]:
            cmd("batch", "-", stdin=f"{field} type WRONG\n{invalid}\n", code=2)
            assert "WRONG" not in cmd("tree")
        result = batch("# steps\n" + "".join(f"{field} type V{i}\n" for i in range(1, 105)))
        assert len(result["steps"]) == 24 and result["steps"][-1]["value"] == "V24", result
        assert result["next_line"] == 26 and result["next_step"] == 25, result
        assert 'value="V24"' in cmd("tree")
        for step in ["e99999 click", f"{field} type Rex"]:
            act(field, "type", "")
            result = json.loads(cmd("batch", "-", "--json", code=1,
                stdin=f"act {field} type Rex\n{step}\ntype NEVER\n"))
            assert [s["status"] for s in result["steps"]] == ["done", "stopped", "skipped"], result
            assert Path(result["path"]).is_file()
            assert 'value="Rex"' in cmd("tree")
        return
    if job == "Wkeys":
        start("python3", "panel.py", "Confirm")
        field = ref("type")
        act(field, "type", "Original")
        assert 'value="Original!"' in cmd("act", field, "type", "--append", "!")
        r = batch(f"{field} type AB\n{field} type C --append")
        assert r["steps"][-1]["value"] == "ABC", r
        text = "ac" * 350
        assert text in cmd("type", field, text)
        act("20,20", "press", "ctrl+a")
        act("20,20", "type", "Cost: $70!")
        assert 'value="Cost: $70!"' in cmd("tree")
        r = json.loads(cmd("batch", "-", "--json", stdin='key ctrl+a\ntype "New York"\npress Tab\n'))
        assert r["ok"] and "New York" in r["change"] and Path(r["path"]).is_file(), r
        key("shift+Tab")
        key("ctrl+a")
        key("ctrl+c")
        start("python3", "panel.py", "Other")
        key("ctrl+v")
        assert cmd("tree").count('value="New York"') == 2
        return
    if job == "Wwindows":
        start("python3", "panel.py", "Apply")
        old = ref("Apply")
        start("python3", "panel.py", "Apply")
        result = json.loads(cmd("batch", "-", "--json", code=1, stdin="click Apply\ntype NEVER"))
        assert "ambiguous" in result["steps"][0]["change"], result
        cmd("stop")
        start("python3", "panel.py", "Other")
        result = json.loads(cmd("batch", "-", "--json", code=1, stdin=f"{old} click"))
        assert "Other" in result["steps"][0]["change"], result
        return
    if job == "Wvault":
        Path("vault.py").write_bytes(Path("windows.py").read_bytes())
        start("python3", "vault.py")
        field = ref("password text")
        reply = json.loads(cmd("act", field, "type", "s3cret-pw", "--json"))
        assert reply["done"] and reply["change"], reply
        assert reply["value"] is None, reply
        assert "s3cret" not in json.dumps(reply), reply
        act("click", "Save")
        check("vault.txt", "s3cret-pw")
        return
    if job == "Wcells":
        Path("cells.py").write_bytes(Path("windows.py").read_bytes())
        start("python3", "cells.py")
        assert '[ ] "Dark"' in cmd("tree")
        change = act(ref("Dark"), "click")
        assert '[x] "Dark"' in change, change
        check("row.txt", "1")
        start("python3", "panel.py", "Apply")
        dark = ref("Dark")
        failed = json.loads(cmd("batch", "-", "--json", code=1, stdin=f"{dark} click"))
        assert "needs a single window" in failed["steps"][0]["change"], failed
        check("row.txt", "1")
        return
    if job.startswith("W"):
        name = ["list", "options", "volume", "booking", "orders", "install", "panel", "export"][int(job[1:]) - 1]
        path = name + ".py"
        Path(path).write_bytes(Path("windows.py").read_bytes())
        if job == "W01":
            # Plain program is the very first command. It must get both buses.
            app = subprocess.Popen(["python3", path])
            assert app.pid > 1
        else:
            start("python3", path)
    if job == "W01":
        ref("list box")
        act("select", "quince")
        act("menu", "Actions > Choose")
        check("chosen.txt", "quince")
    elif job == "W02":
        act("select", "Options")
        targets = [ref(s) for s in ("backup", "encrypt", "notify", "Apply")]
        cmd("tree")
        batch("\n".join((item.split("@")[0] if i % 2 else item) + " click"
                        for i, item in enumerate(targets)))
        check("flags.txt", "backup,encrypt")
    elif job == "W03":
        assert "Sound settings" in act(ref("Sound"), "click")
        assert "73" in act(ref("slider"), "set", "73")
        act(ref("OK"), "click")
        check("volume.txt", "73")
    elif job == "W04":
        cmd("shot", "--area", "0,0,210,160")
        act("102,88", "click")
        act(ref("Book"), "click")
        check("date.txt", "2027-03-17")
    elif job == "W05":
        act(ref("Order 187"), "click")
        check("shipped.txt", "187")
    elif job == "W06":
        result = json.loads(cmd("batch", "-", "--json", stdin='wait "Data"\nclick Keep\n'))
        assert [s["status"] for s in result["steps"]] == ["done", "done"], result
        check("answer.txt", "keep")
    elif job == "W07":
        crop = json.loads(cmd("shot", "--area", "100,30,100,60", "--json"))
        assert crop["width"] > 100 and crop["nonblank"], crop
        act("135,59", "click")
        check("switches.txt", "pump")
    elif job == "W08":
        message = act(ref("Export"), "click")
        assert "E-4471: report writer crashed" in message, message
        assert "deprecated" not in message
        assert "deprecated" in Path("/tmp/wefton-desktop/app.log").read_text()
        Path("ANSWER.txt").write_text(message)
        check("crashed.txt", "yes")
    elif job == "R01":
        Path("notes.txt").write_text("Meeting Monday\nRoom seven\n")
        start("mousepad", "notes.txt")
        key("ctrl+a")
        act("type", "Meeting Friday\nRoom seven\n")
        key("ctrl+s")
        check("notes.txt", "Meeting Friday\nRoom seven")
        assert Path("notes.txt").read_bytes() == b"Meeting Friday\nRoom seven\n"
    elif job in ("R02", "R03"):
        if job == "R03":
            start("galculator")
            batch("type 4321*8765\nkey Return")
            display = cmd("tree").replace(",", "")
            assert 'value="37873565"' in display, display
            file, contents = "result.txt", re.search(r'value="(\d{8})"', display)[1]
        else:
            file, contents = "shopping.txt", "milk\nrice\ntea"
        start("mousepad")
        act("type", contents)
        dialog = act("click", "Save As") if job == "R02" else key("ctrl+s")
        assert "Save As" in dialog, dialog
        batch(f"type /work/{file}\nkey Return")
        check(file, contents)
    elif job in ("R04", "R05"):
        src = "old.txt" if job == "R04" else "report-final.txt"
        # Keep the view free of the sandbox's own scripts. In icon mode
        # the first row contains keep, source (archive comes first once made).
        folder = Path("files")
        folder.mkdir()
        (folder/src).write_text("data")
        (folder/"keep.txt").write_text("keep")
        view = start("pcmanfm", str(folder.resolve()))
        assert "drawn area" in str(view["items"]) or src in str(view["items"]), view
        if job == "R04":
            assert "Creating New Folder" in act("menu", "File > Create New > Folder")
            batch("type archive\nkey Return")
            assert (folder/"archive").is_dir()
            act("390,98", "click")
            key("ctrl+x")
            act("202,98", "double-click")
            key("ctrl+v")
            check(folder/"archive/old.txt", "data")
        else:
            found = json.loads(cmd("find", src, "--json"))
            if not found["matches"]:
                assert "drawn area" in found["hint"].lower() and Path(found["path"]).is_file()
            batch("click 296,98\nkey F2")
            # The text arrived over the selected stem. Inspect the doubled extension.
            result = json.loads(cmd("act", "type", "report-2026.txt", "--json"))
            assert result["done"] and "changed otherwise too" in result["change"], result
            assert result["value"] == "report-2026.txt.txt", result
            field = ref("report-2026.txt.txt")
            assert 'value="report-2026.txt"' in cmd("act", field, "type", "report-2026.txt")
            key("Return")
            check(folder/"report-2026.txt", "data")
        assert not (folder/src).exists()
        check(folder/"keep.txt", "keep")
    elif job == "R06":
        stamp = script("stamp", 'printf "%s" "$XTERM_VERSION" >stamp.txt')
        hint = start("xterm")["hint"]
        assert "Use the picture" in hint and "/work/name.txt" not in hint, hint
        for args in [("50,50", "type", stamp), ("key", "Return")]:
            reply = json.loads(cmd("act", *args, "--json"))
            short = reply["hint"]
            assert reply["done"] and "Use the picture" not in short and len(short) < 100, reply
        assert "Use the picture" not in cmd("tree")
        assert "Use the picture" not in cmd("find", "missing")
        assert "Use the picture" not in cmd("act", "e99999", "click", code=1)
        assert "XTerm" in Path("stamp.txt").read_text()
    elif job in ("R07", "R08"):
        if job == "R07":
            name, size = "photo.png", (40, 80)
            png(name, 80, 40)
            start("gpicview", name)
            act("key", "r")
        else:
            name, size = "pic.png", (50, 30)
            png(name, 100, 60)
            start("mtpaint", name)
            key("Page_Up")
            key("ctrl+a")
            reply = json.loads(cmd("act", "type", "50", "--json"))
            assert reply["done"] and reply["value"] == "50", reply
            key("Return")
        key("ctrl+s")
        if job == "R07":
            act("455,280", "click")  # overwrite, default is No
        assert struct.unpack(">II", Path(name).read_bytes()[16:24]) == size
    elif job == "R09":
        Path("out").mkdir()
        with zipfile.ZipFile("data.zip", "w") as f:
            for stem in ("alpha", "beta"):
                f.writestr(stem + ".txt", stem)
        start("xarchiver", "data.zip")
        act("click", "button Extract")
        act("type", "/work/out")
        act("click", "Ensure a containing directory")
        act("723,645", "click")
        for stem in ("alpha", "beta"):
            check("out/" + stem + ".txt", stem)
    elif job == "R10":
        start(script("signup", "zenity --forms --add-entry=Name --add-entry=City >form.txt"))
        batch("type Rex\nkey Tab\ntype Taipei\nclick OK")
        check("form.txt", "Rex|Taipei")
    elif job == "R11":
        start(script("settings", "zenity --list --column=Theme Light Dark >theme.txt"))
        batch("select Dark\nclick OK")
        check("theme.txt", "Dark")
    elif job in ("Rradio", "Rcheck"):
        radio = job == "Rradio"
        mode = "--radiolist" if radio else "--checklist"
        on, off = ("(•)", "( )") if radio else ("[x]", "[ ]")
        start(script("settings", f"zenity --list {mode} --column=Pick --column=Theme TRUE Light FALSE Dark >theme.txt"))
        tree = cmd("tree")
        assert f'{on} "Light"' in tree and f'{off} "Dark"' in tree, tree
        dark = ref("Dark")
        change = act(dark, "click")
        assert f'{on} "Dark"' in change, change
        tree = cmd("tree")
        assert f'{off if radio else on} "Light"' in tree and f'{on} "Dark"' in tree, tree
        if not radio:
            change = act(ref("Light"), "click")
            assert f'{off} "Light"' in change, change
        act(ref("OK"), "click")
        check("theme.txt", "Dark")
    elif job == "R12":
        Path("a.txt").write_text("One\nGood\n")
        Path("b.txt").write_text("One\nBad\n")
        start("meld", "a.txt", "b.txt")
        # Wait for the actual comparison gutter to paint and settle.
        previous = None
        for _ in range(12):
            gutter = json.loads(cmd("shot", "--area", "310,112,22,22", "--json"))
            with Path(gutter["path"]).open("rb") as picture:
                pixels = picture.read(65536)
            if gutter["nonblank"] and pixels == previous:
                break
            previous = pixels
            time.sleep(.1)
        else:
            raise AssertionError("Meld comparison not ready")
        # The right-facing change arrow, then Save on the right pane.
        act("321,123", "click")
        act("426,74", "click")
        check("a.txt", "One\nGood")
        check("b.txt", "One\nGood")
        assert Path("a.txt").read_bytes() == Path("b.txt").read_bytes()
    else:
        raise ValueError(job)
