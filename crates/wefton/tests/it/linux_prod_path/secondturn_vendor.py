#!/usr/bin/python3
"""Record the vendor boundary before acting on the synthetic tasks."""
import json
from itertools import islice
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import uuid

FRAMES = MUSE_FRAMES
VERSION = VERSION_LINE
ARGS = sys.argv[1:]


def checked(*args, **kwargs):
    return subprocess.run(args, check=True, capture_output=True, text=True,
                          timeout=30, **kwargs).stdout.strip()


def git(*args):
    return checked("git", "-c", "commit.gpgsign=false", *args)


def flag(name):
    return ARGS[ARGS.index(name) + 1] if name in ARGS else None


def read(path):
    with open(path, encoding="utf-8") as file:
        text = file.read(128 * 1024 + 1)
    assert len(text) <= 128 * 1024, path
    return text


def record(prompt, conversation, opened, received, model=None, effort=None):
    home = Path.home()
    skills = {}
    for directory in (home / ".agents/skills", Path("/opt/wefton/skills")):
        skills[str(directory)] = sorted(p.name for p in islice(directory.iterdir(), 9)) if directory.is_dir() else []
    value = dict(argv=sys.argv, env=sorted(os.environ), cwd=os.getcwd(),
                 prompt=prompt, conversation=conversation, opened=opened,
                 received=received, model=model, effort=effort, skills=skills)
    instructions = home / "AGENTS.md"
    if VERSION.startswith("codex") and instructions.is_file():
        value["native_role_instructions"] = read(instructions)
    for key in ("worktree", "copy"):
        label = key + ": "
        paths = [line[len(label):] for line in prompt.splitlines() if line.startswith(label)]
        if paths:
            value[key] = {"path": paths[0], "directory": Path(paths[0]).is_dir()}
    if Path("rules.md").is_file():
        value["dispatch_files"] = {
            name: read(name)
            for name in ("pack.md", "brief.md", "rules.md")
            if Path(name).is_file()
        }
    # These are the vendors' session directories, retained across opens.
    sessions = (home / ".local/share/muse/sessions" if VERSION.startswith("Muse")
                else home / "sessions")
    sessions.mkdir(mode=0o700, parents=True, exist_ok=True)
    stamp = "%020d-%s" % (time.monotonic_ns(), uuid.uuid4().hex)
    staging = sessions / ("secondturn-" + stamp + ".part")
    staging.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")
    staging.rename(staging.with_suffix(".json"))


def answer(prompt):
    if Path("rules.md").is_file() or "Role L1 active (dispatcher)" in prompt:
        checked("wefton", "dispatch", "decide", "--seat", "eng", "--tier", "T2",
                "--review", "full", "--reviewer", "rev")
        return "DONE: brief checked."
    if VERSION.startswith("Muse"):
        if Path("textkit/size.py").is_file():
            text = read("textkit/size.py")
            if "UNFINISHED" in text:
                return ("VERDICT FAIL: secondturn-repair-reason\n"
                        "Finding: textkit/size.py:1 | must | secondturn-finding-albatross")
        return "VERDICT PASS: secondturn-review-accepted"

    task = re.search(r"^task: (task_[0-9a-f]{32})$", prompt, re.MULTILINE)
    assert task, prompt
    task = task[1]
    partial_file = Path("textkit/size.py")
    if "secondturn-committed-partial" in prompt or (partial_file.is_file() and "PARTIAL_MARKER" in read(partial_file)):
        if partial_file.is_file() and "PARTIAL_MARKER" in read(partial_file):
            partial_file.write_text("WIDTH = 7\n", encoding="utf-8")
            git("add", str(partial_file))
            git("commit", "-qm", "finish width")
            return report(task)
        partial_file.write_text("PARTIAL_MARKER = 7\n", encoding="utf-8")
        git("add", str(partial_file))
        git("commit", "-qm", "start width")
        return "TASK_REPORT %s: PARTIAL committed start; remaining: finish width" % task
    if "splitfix-finish" in prompt:
        Path("textkit/size.py").write_text("WIDTH = 7\n", encoding="utf-8")
        git("add", "textkit/size.py")
        git("commit", "-qm", "width conversion")
        return report(task)
    if "splitfix-" in prompt and "secondturn-answer-cobalt" not in prompt:
        if "splitfix-old" in prompt:
            return ("SPLIT: width :: convert seven\nSPLIT: labels :: document units\n"
                    "TASK_REPORT %s: PARTIAL BLOCKED too big" % task)
        checked("wefton", "task", "ask", "Too big. Should I convert seven and document units?")
        return "I asked about scope."
    unstructured = Path.home() / "sessions" / "secondturn-unstructured"
    held = Path.home() / "sessions" / "secondturn-held"
    if "Do not redo the task:" in prompt and unstructured.is_file():
        if held.is_file():
            end = time.monotonic() + 60
            while not (Path.home() / "sessions" / "secondturn-release").is_file():
                assert time.monotonic() < end, "fixture release timed out"
                time.sleep(.05)
        if (Path.home() / "sessions" / "secondturn-dirty").is_file():
            Path("textkit/size.py").write_text("WIDTH = 8\n", encoding="utf-8")
        return "The default width is 7."
    if "secondturn-answer-unstructured" in prompt or "secondturn-answer-held" in prompt or "secondturn-answer-dirty" in prompt:
        unstructured.write_text("1", encoding="utf-8")
        if "secondturn-answer-held" in prompt:
            held.write_text("1", encoding="utf-8")
        if "secondturn-answer-dirty" in prompt:
            (Path.home() / "sessions" / "secondturn-dirty").write_text("1", encoding="utf-8")
        return "The default width is 7.\nTASK_REPORT %s: COMPLETE" % task
    if "secondturn-answer-only" in prompt:
        return "The default width is 7.\nNothing to commit\nTASK_REPORT %s: COMPLETE answer-only-ok" % task
    if "secondturn-answer-reask" in prompt or "Do not redo the task:" in prompt:
        if "Do not redo the task:" in prompt:
            return "The default width is 7.\n`Nothing to commit`\n`TASK_REPORT %s: COMPLETE answer-after-reask`" % task
        return "The default width is 7.\nTASK_REPORT %s: COMPLETE answer-no-marker" % task
    first = Path("textkit/size.py")
    second = Path("textkit/size_two.py")
    third = Path("textkit/labels.md")
    if not first.exists() and "secondturn-answer-cobalt" not in prompt:
        checked("wefton", "task", "ask", "Which width should I use? secondturn-question")
        return "I asked for the width."
    if not first.exists():
        changed, content = first, "UNFINISHED = 7\n"
    elif "UNFINISHED" in read(first):
        changed, content = first, "WIDTH = 7\n"
    elif not second.exists():
        changed, content = second, "WIDTH = 8\n"
    elif not third.exists():
        if "secondturn-answer-violet" not in prompt:
            checked("wefton", "task", "ask", "Which label should I write? secondturn-label-question")
            return "I asked for the label."
        changed, content = third, "secondturn-durable-label\n"
    else:
        return report(task)
    changed.write_text(content, encoding="utf-8")
    git("add", str(changed))
    git("commit", "-qm", "secondturn " + str(changed))
    if changed == third or "secondturn-exit-after-commit" in prompt:
        # The vendor, which this fixture starts, exits mid-turn after the
        # commit reached Git and before it sends any completion or report.
        if "secondturn-garble" in prompt:
            send({"method": "turn/completed", "params": 7})
            time.sleep(20)
        os._exit(42)
    return report(task)


def report(task):
    return "TASK_REPORT %s: COMPLETE secondturn-report tip=%s" % (task, git("rev-parse", "HEAD"))


def send(value):
    print(json.dumps(value, separators=(",", ":")), flush=True)


def muse():
    prompt = read(flag("--prompt-file"))
    session = flag("--session-id") or str(uuid.uuid4())
    record(prompt, session, {"resume": flag("--resume")}, None,
           flag("--model"), flag("--reasoning-effort") or flag("--effort"))
    text = answer(prompt)
    said = False
    for frame in FRAMES:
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
    thread = "secondturn-" + uuid.uuid4().hex
    opened = {}
    for line in sys.stdin:
        request = json.loads(line)
        method = request.get("method")
        params = request.get("params") or {}
        result = {}
        if method == "initialize":
            result = {"codexHome": "/fixture", "platformFamily": "unix",
                      "platformOs": "linux", "userAgent": "secondturn-fixture"}
        elif method == "account/read":
            result = {"account": {"type": "chatgpt"}}
        elif method in ("thread/start", "thread/resume"):
            thread = params.get("threadId", thread)
            opened = {"method": method, "params": params}
            result = {"thread": {"id": thread}}
        elif method == "turn/start":
            result = {"turn": {"id": "runtime-turn"}}
        if "id" in request:
            send({"jsonrpc": "2.0", "id": request["id"], "result": result})
        if method != "turn/start":
            continue
        prompt = "\n".join(part.get("text", "") for part in params["input"])
        model = params.get("model") or opened.get("params", {}).get("model")
        effort = params.get("effort") or opened.get("params", {}).get("config", {}).get("model_reasoning_effort")
        record(prompt, thread, opened, {k: v for k, v in params.items() if k != "input"}, model, effort)
        send({"method": "turn/started", "params": {"threadId": thread,
              "turn": {"id": "runtime-turn", "status": "inProgress", "items": []}}})
        if ("secondturn-explicit-failure" in prompt
                and Path("textkit/size.py").is_file()
                and "UNFINISHED" in read("textkit/size.py")):
            send({"method": "turn/completed", "params": {"threadId": thread,
                  "turn": {"id": "runtime-turn", "status": "failed", "items": [],
                           "error": {"message": "secondturn explicit failure"}}}})
            continue
        reply = answer(prompt)
        item = {"type": "agentMessage", "id": "answer", "text": reply}
        for name, body in (
            ("item/agentMessage/delta", {"turnId": "runtime-turn", "itemId": "answer", "delta": reply}),
            ("item/completed", {"turnId": "runtime-turn", "item": item}),
            ("turn/completed", {"turn": {"id": "runtime-turn", "status": "completed", "items": [item]}}),
        ):
            body["threadId"] = thread
            send({"method": name, "params": body})


if ARGS == ["--version"]:
    print(VERSION)
elif ARGS[:1] == ["usage"]:
    print("{}")
elif "exec" in ARGS:
    muse()
else:
    app_server()
