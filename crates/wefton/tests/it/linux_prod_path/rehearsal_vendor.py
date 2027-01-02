#!/usr/bin/python3 -S
# Stands in for the vendor programs in the rehearsal: the Codex app-server and
# `muse exec`. It reads the turn it is given and answers as the seat would.
import sys

if sys.argv[1:] == ["--version"]:
    print(VERSION_LINE)
    sys.exit(0)

import json
import os
import re
import time


def git(*args):
    import subprocess
    who = ["-c", "user.name=seat", "-c", "user.email=seat@example.invalid"]
    return subprocess.check_output(["git", *who, *args], text=True, timeout=30).strip()


def worker(turn, task):
    import subprocess
    if "report again" in turn and "no longer the reviewed one" in turn:
        # The leader returned the task because this seat's commit moved
        # past the reviewed one: report the same seat HEAD again.
        return "DONE: COMPLETE\n  CHECK unittest: exit 0\nTASK_REPORT %s: COMPLETE done tip=%s" % (task, git("rev-parse", "HEAD"))
    if "FIRSTTASK-CACHE-WORK" in turn or os.path.exists("__pycache__/new.py"):
        # Real work in cache-shaped places: change the two tracked files,
        # add an untracked source and two unproven bytecode files, and
        # commit only the ordinary task files. None of the five may be
        # left out of the report.
        with open("slug.py", "w", encoding="utf-8") as out:
            out.write("VALUE = 1\n")
        with open("test_slug.py", "w", encoding="utf-8") as out:
            out.write("import unittest\n\nclass T(unittest.TestCase):\n    def test_it(self):\n        self.assertTrue(True)\n")
        with open("tracked.pyc", "ab") as out:
            out.write(b"changed")
        with open("__pycache__/tracked.py", "a", encoding="utf-8") as out:
            out.write("CHANGED = 1\n")
        os.makedirs("__pycache__", exist_ok=True)
        with open("__pycache__/new.py", "w", encoding="utf-8") as out:
            out.write("NEW = 1\n")
        with open("new.pyc", "wb") as out:
            out.write(b"new")
        with open("__pycache__/leftover.pyc", "wb") as out:
            out.write(b"leftover")
        git("add", "slug.py", "test_slug.py")
        try:
            git("commit", "-qm", "work")
        except Exception:
            pass  # a re-ask finds the same commit already made
        return "DONE: COMPLETE\n  CHECK unittest: exit 0\nTASK_REPORT %s: COMPLETE done tip=%s" % (task, git("rev-parse", "HEAD"))
    if "FIRSTTASK-SLUG" in turn:
        # A Python task in a project without .gitignore: the test run
        # itself leaves bytecode caches in the worktree. Only the two
        # named files are committed; the caches stay as leftovers and
        # must not stop the report.
        with open("slug.py", "w", encoding="utf-8") as out:
            out.write("import re\n\n\ndef slugify(title):\n    return re.sub(r'-+', '-', re.sub(r'[^a-z0-9]+', '-', title.lower())).strip('-')\n")
        with open("test_slug.py", "w", encoding="utf-8") as out:
            out.write("import unittest\nfrom slug import slugify\n\nclass T(unittest.TestCase):\n    def test_it(self):\n        self.assertEqual(slugify(' Hello, WORLD!! '), 'hello-world')\n\nif __name__ == '__main__':\n    unittest.main()\n")
        subprocess.run([sys.executable, "-m", "unittest", "-q"], check=False,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
        os.makedirs("__pycache__", exist_ok=True)
        with open("__pycache__/slug.cpython-312.pyc", "wb") as out:
            out.write(b"cache of slug.py, written by the test run")
        git("add", "slug.py", "test_slug.py")
        if "FIRSTTASK-SLUG-PRECHECK" in turn:
            # The staged work must block precheck, but after the commit
            # the only remainder is the Python cache.
            dirty, refusal = wefton("task", "precheck", task)
            git("commit", "-qm", "work")
            clean, _ = wefton("task", "precheck", task)
            rejected = dirty != 0 and "dirty_worktree" in refusal
            return "DONE: COMPLETE\nTASK_REPORT %s: COMPLETE staged_refused=%s precheck_rc=%d tip=%s" % (
                task, rejected, clean, git("rev-parse", "HEAD"))
        git("commit", "-qm", "work")
        if "FIRSTTASK-SLUG-UNICODE" in turn:
            # Git quotes this cache path in line-oriented porcelain. Leave
            # the commit id to the host so this exercises the seat probe.
            import py_compile
            py_compile.compile("測試.py", doraise=True)
            return "DONE: COMPLETE\n  CHECK unittest: exit 0\nTASK_REPORT %s: COMPLETE done" % task
        return "DONE: COMPLETE\n  CHECK unittest: exit 0\nTASK_REPORT %s: COMPLETE done tip=%s" % (task, git("rev-parse", "HEAD"))
    if "ASK-AND-HANG" in turn:
        return ask_and_hang()
    if "ASK-BY-COMMAND" in turn:
        must(True, "recorded: BLOCKER: which size", "task", "ask", "which size does %s mean?" % task)
        return "TASK_REPORT %s: COMPLETE done tip=%s" % (task, git("rev-parse", "HEAD"))
    name = re.findall(r"textkit/(\w+)\.py", turn)
    asked_again = "without a report the host can register" in turn
    if not asked_again:
        if "PARTSFIT-BIG" in turn:
            check_packet = "PARTSFIT-PACKET" in turn
            for area, leaf in (("crates", "part.txt"), ("xtask", "part.txt"), ("docs", "part.txt")):
                os.makedirs(area, exist_ok=True)
                with open(os.path.join(area, leaf), "w", encoding="utf-8") as out:
                    for n in range(1000):
                        line = "check multipart packet" if check_packet and area == "docs" and n == 0 else "line %d" % n
                        out.write(line + "\n")
            if check_packet:
                # The copy shows base instructions. The submitted addition
                # belongs in the patch and the review request's omission note.
                with open("docs/AGENTS.md", "w", encoding="utf-8") as out:
                    out.write("Fixture instructions proposed by the worker.\n")
        else:
            path = "textkit_%s.py" % (name[-1] if name else "work")
            with open(path, "a", encoding="utf-8") as out:
                out.write("VALUE = 1\n")
        if "PARTSFIT-HOLD" in turn:
            marker = "crates/partsfit-armed" if "PARTSFIT-BIG" in turn else "partsfit-armed"
            with open(marker, "w", encoding="utf-8") as out:
                out.write("fail\n" if "PARTSFIT-FAIL" in turn else "pass\n")
        if "rework" in turn.lower() and os.path.exists("needs-rework"):
            os.remove("needs-rework")
        elif "REHEARSE-REWORK" in turn:
            with open("needs-rework", "w", encoding="utf-8") as out:
                out.write("first round\n")
        git("add", "-A")
        git("commit", "-qm", "work")
    report = "TASK_REPORT %s: COMPLETE done tip=%s" % (task, git("rev-parse", "HEAD"))
    if "REHEARSE-MISPLACED" in turn and not asked_again:
        # A real turn often takes longer than one heartbeat. The test sets
        # heartbeat_s=1, so 1.5 seconds still spans more than one heartbeat.
        time.sleep(1.5)
        # And may leave a program that goes on writing after the answer; the
        # test looks that it is gone when the run is over.
        common = git("rev-parse", "--absolute-git-dir")
        writer = subprocess.Popen(
            [sys.executable, "-c", '''
import fcntl, os, sys, time
root, task = sys.argv[1:]
with open(os.path.join(root, "late-lock-" + task), "w") as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    with open(os.path.join(root, "late-writes-" + task), "a", buffering=1) as out:
        out.write("ready\\n")
        for _ in range(300):
            time.sleep(1)
            out.write(".\\n")
''', common, task],
            start_new_session=True, stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        ready = os.path.join(common, "late-writes-" + task)
        deadline = time.monotonic() + 60
        while not os.path.exists(ready) or os.stat(ready).st_size < 6:
            assert writer.poll() is None, "late writer exited before readiness"
            assert time.monotonic() < deadline, "late writer did not start"
            time.sleep(0.05)
        return "DONE: COMPLETE\n```\n%s\n```" % report
    bare = "TASK_REPORT %s: COMPLETE Added it." % task
    if "REHEARSE-REWORK" in turn:
        # The form real models use: the commit on a later line.
        tip = git("rev-parse", "HEAD")
        return "DONE: COMPLETE\n\n%s\n  CHECK unittest: exit 0\ntip=%s\nChanged: one file." % (bare, tip)
    if "one more file" in turn:
        # No commit named at all: wefton reads it from the folder.
        return "DONE: COMPLETE\n\n%s\n  CHECK unittest: exit 0" % bare
    return "DONE: COMPLETE\n  CHECK unittest: exit 0\n%s" % report


def dispatcher(task, turn=""):
    if os.path.isfile("brief.md"):
        with open("brief.md", encoding="utf-8") as source:
            brief = source.read(8192)
    else:
        brief = turn
    if "BY-COMMAND" in brief:
        seat, reviewer = re.findall(
            r"the worker is seat (\w+), review full, reviewer (\w+)", brief
        )[-1]
        return by_command_dispatcher(task, seat, reviewer)
    entry = re.findall(r"textkit/(\w+)\.py", brief)[-1]
    seat, reviewer = {
        "size": ("eng", "rev"),
        "duration": ("meng", "crev"),
        "extra": ("eng", "crev"),
    }[entry]
    return (
        "BRIEF: PASS\nDONE: checked\n"
        "DISPATCH %s: seat %s; tier T1; review full; reviewer %s\n"
        "TASK_REPORT %s: COMPLETE; BRIEF PASS; route worker, any, any, high, T1; ok"
    ) % (task, seat, reviewer, task)


def reviewer(conversation="", turn=""):
    if "BY-COMMAND" in turn or "BY-COMMAND" in conversation:
        return by_command_reviewer()
    if os.path.isfile("docs/part.txt"):
        with open("docs/part.txt", encoding="utf-8") as doc:
            check_packet = doc.readline(64) == "check multipart packet\n"
        if check_packet:
            assert "wefton review verdict pass|fail --reason" in turn, "missing verdict command"
            assert "Not in your copy as committed" in turn and "docs/AGENTS.md" in turn, "missing omission notice"
            assert not os.path.lexists("docs/AGENTS.md"), "the proposed instructions reached the copy"
            part = re.search(r"Part (p[12]) area ", turn)
            assert part is not None, "missing part scope"
            reason = part[1] + " reviewed by command"
            must(True, "recorded: VERDICT PASS: " + reason,
                 "review", "verdict", "pass", "--reason", reason)
            return "VERDICT FAIL: the text says otherwise\n  CHECK marker: exit 0"
    # A real reviewer once asked for something instead of judging.
    if ("REHEARSE-ASKS" in turn and "VERDICT line" not in turn
            and "has no verdict. Run wefton review verdict" not in turn):
        return "QUESTION: Please provide the missing review reference."
    marker = next((path for path in ("crates/partsfit-armed", "partsfit-armed")
                   if os.path.exists(path)), None)
    if marker:
        # The copy is read-only. This turn's own scratch is mounted as /tmp.
        with open("/tmp/partsfit-ready", "w", encoding="utf-8") as out:
            out.write("ready\n")
        deadline = time.monotonic() + 180
        while not os.path.exists("/tmp/partsfit-go") and time.monotonic() < deadline:
            time.sleep(0.2)
        if not os.path.exists("/tmp/partsfit-go"):
            return "BLOCKER: the review hold was not released"
        with open(marker, encoding="utf-8") as content:
            if content.read(8) == "fail\n" and "Part p1 area" in turn:
                return (
                    "VERDICT FAIL: a defect in part one\n"
                    "Finding: crates/part.txt:1 | must | fix the first line\n"
                    "  CHECK marker: exit 1"
                )
    if os.path.exists("needs-rework"):
        return (
            "VERDICT FAIL: the marker file is still there\n"
            "Finding: needs-rework:1 | must | the first round is not finished\n"
            "  CHECK marker: exit 1"
        )
    return "VERDICT PASS: as the brief says\n  CHECK marker: exit 0"


def wefton(*words, **more):
    import subprocess
    done = subprocess.run(["wefton", *words], capture_output=True, text=True, timeout=60, **more)
    return done.returncode, done.stdout + done.stderr


def must(want, says, *words, **more):
    code, out = wefton(*words, **more)
    assert (code == 0) == want and says in out, "%r: %d %s" % (words, code, out)


def only_the_channel():
    """What a dispatcher's sandbox shows: its pack, and of the host the socket
    and the helper of its turn."""
    assert sorted(os.listdir("/run/wefton-worker")) == ["bin", "cli.sock"]
    assert os.listdir("/run/wefton-worker/bin") == ["wefton"]
    work = sorted(os.listdir("/work"))
    assert "rules.md" in work and set(work).issubset({"brief.md", "pack.md", "rules.md"}), work
    run = sorted(os.listdir("/run"))
    assert run == ["wefton-sandbox", "wefton-turn", "wefton-worker"], run
    found = False
    with open("/proc/mounts", encoding="utf-8") as mounts:
        for _ in range(4096):
            line = mounts.readline(8192)
            if not line:
                break
            assert line.endswith("\n"), "mount row exceeds the read bound"
            if line.split()[1:3] == ["/run/wefton-turn", "tmpfs"]:
                found = True
                break
    assert found, "the turn folder is not a private tmpfs mount"
    for path in ("/host", "/run/wefton-index", "/review", "/references"):
        assert not os.path.exists(path), path


def by_command_dispatcher(task, seat, reviewer):
    only_the_channel()
    for words in (["task", "show", task], ["task", "report", task, "--summary", "x"],
                  ["project", "memory", "list"], ["search", "size", "--source", "code"],
                  ["review", "verdict", "pass", "--reason", "x"]):
        must(False, "", *words)
    order = ["dispatch", "decide", "--seat", seat, "--review", "full", "--reviewer", reviewer]
    must(False, "T0, T1, T2 or T3", *order, "--tier", "T9")
    must(False, "no such seat; there are: ", "dispatch", "decide", "--seat", "nobody",
         "--tier", "T1", "--review", "full", "--reviewer", reviewer)
    must(True, "recorded: DISPATCH: seat " + seat, *order, "--tier", "T1")
    must(True, "already recorded", *order, "--tier", "T1")
    must(False, "already decided: DISPATCH: seat " + seat, "dispatch", "decide", "--return", "no")
    return "DONE: checked\nRETURN: the text says otherwise\nTASK_REPORT %s: COMPLETE; ok" % task


def by_command_reviewer():
    must(False, "`pass` or `fail`", "review", "verdict", "perhaps", "--reason", "x")
    must(False, "", "dispatch", "decide", "--return", "x")
    must(True, "recorded no verdict", "review", "verdict", "--probe")
    must(True, "recorded: VERDICT PASS: test", "review", "verdict", "pass", "--reason", "test")
    say = ["review", "verdict", "pass", "--reason", "said by command"]
    must(True, "recorded: VERDICT PASS: said by command", *say, "--findings", "-",
         input="Finding: a.py:1 | nice | a finding from stdin\n")
    must(False, "already decided", "review", "verdict", "fail", "--reason", "flip",
         "--findings", "-", input="Finding: a.py:1 | must | IMPACT: crash | REPRO: run test | RESULT: exits 1\n")
    must(False, "is empty", "review", "verdict", "pass", "--reason", " ")
    must(False, "already decided", "task", "ask", "may I?")
    return "VERDICT FAIL: the text says otherwise\n  CHECK marker: exit 0"


def ask_and_hang():
    again = os.path.exists(".asked-1")
    name, which = (".asked-2", "second") if again else (".asked-1", "first")
    code, out = wefton("task", "ask", "the %s question" % which)
    with open(name + ".new", "w", encoding="utf-8") as answer:
        answer.write("%d %s" % (code, out))
    os.rename(name + ".new", name)
    if not again:
        time.sleep(300)
    return "DONE: nothing"


def on_seat_branch():
    try:
        return git("branch", "--show-current").startswith("wefton/")
    except Exception:
        return False


def answer(conversation, turn):
    tasks = re.findall(r"task_[0-9a-f]{32}", turn) or re.findall(r"task_[0-9a-f]{32}", conversation)
    task = tasks[-1] if tasks else "task_unknown"
    try:
        if os.path.isfile("rules.md") or "Role L1 active (dispatcher)" in turn:
            return dispatcher(task, turn)
        # Only a worker sits on a seat branch; a reviewer has a disposable
        # copy of the change. The vendor gets role texts in its own way, so the
        # stand-in does not read them.
        if not on_seat_branch():
            return reviewer(conversation, turn)
        return worker(turn, task)
    except Exception as error:  # shown in the test's dump
        return "BLOCKER: the stand-in failed: %r on %s" % (error, turn[:600])


def send(value):
    # Compact, as the real programs write it: the usage probe ends its read
    # early on `"id":2`, which spaced JSON never holds (it would time out).
    print(json.dumps(value, separators=(",", ":")), flush=True)


def quotahold_f11_line(reset_epoch):
    stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(reset_epoch))
    return (
        "run ended with Failed: API error 429 "
        "[request_id=dccb9503-1a54-4e36-809d-4ffa13e19824]: "
        "Subscription quota exhausted. Your usage window resets at %s. (rate_limit_error)"
        % stamp
    )


# Baked by the quotahold codex tests through string replacement (the usage
# probe carries no turn text). False disables the codex quota script
# entirely: probes keep answering `{}` (unknown) and marked turns run
# normally, so other tests' lead and review turns never fail here.
QUOTAHOLD_CODEX = False
# Baked by the hang/kill tests: the probe sleeps this long before it
# answers, so the reader times it out (or the runner dies mid-probe).
QUOTAHOLD_CODEX_PROBE_HANG = 0
# Baked by the exit-after-refusal test: after the quota refusal the
# vendor really goes away (no turn/completed), so the turn ends on a
# closed queue and the quota answer wins over the exit.
QUOTAHOLD_CODEX_EXIT_AFTER_REFUSAL = 0
# Baked by the little-room test: the probe reports this usedPercent
# (default 10 = 90% room; 97 = 3% room keeps the hold and notifies).
QUOTAHOLD_CODEX_PROBE_USED = 10


def quotahold_codex_probe():
    if not QUOTAHOLD_CODEX:
        return {}
    if QUOTAHOLD_CODEX_PROBE_HANG > 0:
        time.sleep(QUOTAHOLD_CODEX_PROBE_HANG)
    # The vendor gave the plan back early (or only a little room).
    return {"rateLimits": {"primary": {
        "usedPercent": QUOTAHOLD_CODEX_PROBE_USED, "resetsAt": int(time.time()) + 3600,
        "windowDurationMins": 300}}}


def quotahold_codex_check(turn):
    found = re.search(r"QUOTAHOLD-FAIL-RESET:(\d+)", turn)
    if not found:
        return None
    if not QUOTAHOLD_CODEX:
        # No baked script (any test but the quotahold codex ones): the
        # marker is another vendor's vocabulary — run the turn normally.
        return None
    # The kept half work is the record: no half yet → fail and keep it;
    # half kept → resume on it. Causal, never a clock race with a slow
    # setup, and no extra file to dirty the worktree.
    return "resumed" if os.path.isfile("textkit/half.py") else "fail"


def quota_reset(seconds, worker):
    # Workers keep half their work. The other roles have read-only work
    # folders, so keep the refusal in their own persistent Muse session.
    if worker:
        path = "textkit/half.py"
    else:
        path = os.path.join(os.environ["XDG_DATA_HOME"], "muse/sessions/quota-refusal")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    # Opening for append preserves the original timestamp on a retry.
    with open(path, "a", encoding="utf-8") as out:
        if worker and not os.fstat(out.fileno()).st_size:
            out.write("HALF = True\n")
            out.flush()
        return os.fstat(out.fileno()).st_mtime_ns // 1_000_000_000 + seconds


def quotahold_check(turn):
    if "QUOTAHOLD-FAIL-RESET:" not in turn:
        return None
    # The prompt can include other tasks. Only this role's marker applies.
    if os.path.isfile("rules.md") or "Role L1 active (dispatcher)" in turn:
        role = "dispatcher"
    else:
        role = "worker" if on_seat_branch() else "reviewer"
    found = re.search(rf"QUOTAHOLD-FAIL-RESET:{role}:(\d+)", turn)
    if not found:
        return None
    reset_epoch = quota_reset(int(found.group(1)), role == "worker")
    if time.time() < reset_epoch:
        sys.stderr.write(
            "needs access to create user namespaces\n"
            "SSH configuration projection omitted\n"
            + quotahold_f11_line(reset_epoch)
            + "\n"
        )
        sys.stderr.flush()
        sys.exit(1)
    return role


def muse():
    import uuid
    frames = MUSE_FRAMES
    with open(sys.argv[sys.argv.index("--prompt-file") + 1], encoding="utf-8") as prompt:
        turn = prompt.read()
    resumed = quotahold_check(turn)
    if resumed is not None:
        tasks = re.findall(r"task_[0-9a-f]{32}", turn)
        task = tasks[-1] if tasks else "task_unknown"
        if resumed == "dispatcher":
            text = "DONE: resumed\nRETURN: resumed dispatcher ok\nTASK_REPORT %s: COMPLETE; resumed" % task
        elif resumed == "worker":
            assert os.path.isfile("textkit/half.py"), "half work lost across quota hold"
            with open("textkit/done.py", "w", encoding="utf-8") as out:
                out.write("DONE = True\n")
            git("add", "textkit/half.py", "textkit/done.py")
            git("commit", "-m", "quotahold resumed")
            text = "TASK_REPORT %s: COMPLETE half=present tip=%s" % (task, git("rev-parse", "HEAD"))
        else:
            text = "VERDICT PASS: resumed reviewer ok\n  CHECK marker: exit 0"
    elif "QUOTAHOLD-ANSWER-QUOTE" in turn:
        tasks = re.findall(r"task_[0-9a-f]{32}", turn)
        task = tasks[-1] if tasks else "task_unknown"
        os.makedirs("textkit", exist_ok=True)
        with open("textkit/quote.py", "w", encoding="utf-8") as out:
            out.write("QUOTE = True\n")
        git("add", "textkit/quote.py")
        git("commit", "-m", "quotahold quote")
        quote = quotahold_f11_line(int(time.time()) + 3600)
        text = "TASK_REPORT %s: COMPLETE %s tip=%s" % (task, quote, git("rev-parse", "HEAD"))
    else:
        text = answer(turn, turn)
    session = str(uuid.uuid4())
    said = False
    for frame in frames:
        kind = frame.get("payload", {}).get("kind")
        if kind == "run_output_delta":
            if said:
                continue
            said = True
            frame["payload"]["text"] = text
        if kind == "run_terminal":
            frame["payload"]["text"] = text
        if frame.get("stream", {}).get("kind") == "session":
            frame["stream"]["id"] = session
        send(frame)


def app_server():
    thread = None
    conversation = ""
    for line in sys.stdin:
        request = json.loads(line)
        method = request.get("method")
        params = request.get("params") or {}
        if method == "initialize":
            result = {"codexHome": "/fixture", "platformFamily": "unix",
                      "platformOs": "linux", "userAgent": "fixture"}
        elif method == "account/rateLimits/read":
            result = quotahold_codex_probe()
        elif method == "account/read":
            result = {"account": {"type": "chatgpt"}}
        elif method in ("thread/start", "thread/resume"):
            if thread is None:
                import uuid
                thread = "runtime-" + uuid.uuid4().hex
            thread = params.get("threadId", thread)
            conversation += json.dumps(params, ensure_ascii=False)
            result = {"thread": {"id": thread}}
        elif method == "turn/start":
            result = {"turn": {"id": "runtime-turn"}}
        else:
            result = {}
        if "id" in request:
            send({"jsonrpc": "2.0", "id": request["id"], "result": result})
        if method == "turn/start":
            turn = "\n".join(str(part.get("text", "")) for part in params.get("input", []))
            conversation += turn
            quota = quotahold_codex_check(turn)
            if quota == "fail" and on_seat_branch():
                seconds = int(re.search(r"QUOTAHOLD-FAIL-RESET:(\d+)", turn).group(1))
                reset_epoch = quota_reset(seconds, worker=True)
                failed = {"id": "runtime-turn", "status": "failed", "items": [],
                          "error": {"message": "limit hit",
                                    "codexErrorInfo": "usageLimitExceeded"}}
                notes = [
                    ("turn/started", {"turn": {"id": "runtime-turn", "status": "inProgress", "items": []}}),
                    ("account/rateLimits/updated",
                     {"rateLimits": {"limitId": "codex", "primary": {
                         "usedPercent": 100, "resetsAt": reset_epoch,
                         "windowDurationMins": 300}}}),
                ]
                if QUOTAHOLD_CODEX_EXIT_AFTER_REFUSAL <= 0:
                    notes.append(("turn/completed", {"turn": failed}))
                for name, body in notes:
                    body["threadId"] = thread
                    send({"method": name, "params": body})
                if QUOTAHOLD_CODEX_EXIT_AFTER_REFUSAL > 0:
                    sys.stdout.flush()
                    sys.exit(1)
                continue
            if quota == "resumed":
                tasks = re.findall(r"task_[0-9a-f]{32}", turn)
                task = tasks[-1] if tasks else "task_unknown"
                if os.path.isfile("pack.md") and os.path.isfile("brief.md"):
                    text = "DONE: resumed\nRETURN: resumed dispatcher ok\nTASK_REPORT %s: COMPLETE; resumed" % task
                elif on_seat_branch():
                    assert os.path.isfile("textkit/half.py"), "half work lost across quota hold"
                    with open("textkit/done.py", "w", encoding="utf-8") as out:
                        out.write("DONE = True\n")
                    git("add", "textkit/half.py", "textkit/done.py")
                    git("commit", "-m", "quotahold resumed")
                    text = "TASK_REPORT %s: COMPLETE half=present tip=%s" % (task, git("rev-parse", "HEAD"))
                else:
                    text = "VERDICT PASS: resumed reviewer ok\n  CHECK marker: exit 0"
            else:
                text = answer(conversation, turn)
            item = {"type": "agentMessage", "id": "answer", "text": text}
            done = {"id": "runtime-turn", "status": "completed", "items": [item]}
            for name, body in (
                ("turn/started", {"turn": {"id": "runtime-turn", "status": "inProgress", "items": []}}),
                ("item/agentMessage/delta", {"turnId": "runtime-turn", "itemId": "answer", "delta": text}),
                ("item/completed", {"turnId": "runtime-turn", "item": item}),
                ("turn/completed", {"turn": done}),
            ):
                body["threadId"] = thread
                send({"method": name, "params": body})


if sys.argv[1:2] == ["usage"]:
    with open("/tmp/.config/muse/auth.json", encoding="utf-8") as login:
        print("Not logged in" if "signed-out" in login.read() else "{}")
elif "exec" in sys.argv[1:]:
    muse()
else:
    app_server()
