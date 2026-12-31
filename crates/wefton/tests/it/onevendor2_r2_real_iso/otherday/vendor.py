#!/usr/bin/python3
"""One synthetic Codex installation, with a separate session folder at each seat."""
from itertools import islice
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile
import time
import uuid

HOME = Path.home()
SESSIONS = HOME / "sessions"
TURN = "otherday-turn"
CODEX_SCHEMAS = {}


def read(path):
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(descriptor, encoding="utf-8") as file:
        assert stat.S_ISREG(os.fstat(file.fileno()).st_mode), path
        return read_limit(file)


def read_limit(file):
    value = file.read(256 * 1024 + 1)
    assert len(value) <= 256 * 1024, "fixture's read exceeded its limit"
    return value


def run_command(*args, cwd=None):
    with tempfile.TemporaryFile(dir=SESSIONS, mode="w+t", encoding="utf-8") as stdout, \
         tempfile.TemporaryFile(dir=SESSIONS, mode="w+t", encoding="utf-8") as stderr:
        result = subprocess.run(args, stdout=stdout, stderr=stderr, cwd=cwd, timeout=8)
        stdout.seek(0)
        stderr.seek(0)
        result.stdout, result.stderr = read_limit(stdout), read_limit(stderr)
        return result


def sh(*args):
    result = run_command(*args)
    result.check_returncode()
    return result.stdout.strip()


def git(*args):
    return sh("git", "-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid",
              "-c", "commit.gpgsign=false", *args)


def publish(path, value):
    stage = path.with_suffix(".part")
    stage.write_text(json.dumps(value), encoding="utf-8")
    stage.rename(path)


def provider(message):
    print(json.dumps(message, separators=(",", ":")), flush=True)


def event(method, thread, **params):
    provider({"method": method, "params": dict(params, threadId=thread)})


def once(name):
    try:
        with (SESSIONS / name).open("x", encoding="utf-8"):
            return True
    except FileExistsError:
        return False


def join_target(prompt):
    return re.search(r"Join task (task_[0-9a-f]{32}) with the project's main ([0-9a-f]{40})", prompt)


def resolve_join(target):
    try:
        git("merge", "--no-edit", target)
    except subprocess.CalledProcessError as error:
        assert error.returncode == 1, error.stderr
        assert git("diff", "--name-only", "--diff-filter=U") == "value.txt"
        Path("value.txt").write_text("otherday-alpha and otherday-bravo\n", encoding="utf-8")
        git("add", "value.txt")
        git("commit", "--no-edit")
    sh("sh", "check.sh")


def quota(thread, reset):
    event("account/rateLimits/updated", thread, rateLimits={
        "primary": {"usedPercent": 100, "resetsAt": reset, "windowDurationMins": 5}})
    error = {"message": "limit reached, again at %d" % reset,
             "codexErrorInfo": "usageLimitExceeded"}
    event("turn/completed", thread, turn={"id": TURN, "status": "failed",
                                        "items": [], "error": error})


def marker(prompt):
    case = re.search(r"Deliver otherday-([a-z-]+)\.", prompt)
    if case is None:
        case = re.search(r"COMPLETE otherday-([a-z-]+) tip=", prompt)
    return case[1] if case else "unidentified"


def act(role, case, prompt, task):
    if role == "dispatcher":
        return sh("wefton", "dispatch", "decide", "--seat", "dispatch-target", "--tier", "T0",
                  "--review", "none", "--reviewer", "any")
    if role == "reviewer":
        path = Path("work/files/value.txt")
        if not path.is_file():
            path = Path("value.txt")
        if case == "repair" and once("repair-proposed"):
            path.write_text("BAD_REVIEWER_REPAIR\n", encoding="utf-8")
            result = run_command("sh", "check.sh", cwd=path.parent)
            return ("VERDICT PASS: otherday repair submitted; check exit=%s %s\n"
                    "CHECK otherday: exit %s") % (
                result.returncode, result.stderr.strip(), result.returncode)
        if case == "three-fails":
            return ("VERDICT FAIL: otherday repeated failure\n"
                    "Finding: three-fails.txt:1 | must | IMPACT: wrong-result | "
                    "what: fixture value is temporary | why: this case needs rework | "
                    "fix: replace the temporary value | "
                    "REPRO: cat three-fails.txt | RESULT: temporary fixture value is still present")
        return "VERDICT PASS: otherday review accepted"

    assert task, prompt
    if case == "repair" and not once("repair-worker-report"):
        return "BLOCKER: fixture is waiting after the required check rejected the reviewer's repair."
    join = join_target(prompt)
    if case == "bravo" and join:
        resolve_join(join[2])
        return "TASK_REPORT %s: COMPLETE otherday-bravo join tip=%s" % (
            task, git("rev-parse", "HEAD"))
    path = Path("value.txt" if case in ("alpha", "bravo", "repair") else case + ".txt")
    content = "otherday-" + case + "\n"
    if case in ("alpha", "bravo"):
        limit = time.monotonic() + 10
        while not (SESSIONS / "let-overlap-finish").is_file():
            assert time.monotonic() < limit, "the other worker did not reach its turn"
            time.sleep(.05)
    if case == "three-fails":
        content = "otherday-" + case + " " + uuid.uuid4().hex[:8] + "\n"
    if not path.is_file() or read(path) != content:
        path.write_text(content, encoding="utf-8")
        git("add", str(path))
        git("commit", "-qm", "otherday " + case)
    if case == "interrupted" and once("interrupted-at-commit"):
        # A durable commit with no result sent to the host.
        (SESSIONS / "committed-before-power-loss").write_text(git("rev-parse", "HEAD"))
        time.sleep(25)
    return "TASK_REPORT %s: COMPLETE otherday-%s tip=%s" % (
        task, case, git("rev-parse", "HEAD"))


def run(thread, opened, params):
    prompt = "\n".join(part.get("text", "") for part in params["input"])
    role = ("dispatcher" if "Role L1 active (dispatcher)" in prompt
            or (Path("pack.md").is_file() and Path("brief.md").is_file())
            else "reviewer" if "Role L1 active (reviewer)" in prompt
            or "Role profile: reviewer" in prompt or Path("work/files").is_dir()
            else "worker")
    brief = read("brief.md") if role == "dispatcher" and Path("brief.md").is_file() else ""
    # Read the current task brief before historical tasks in the pack.
    SESSIONS.mkdir(mode=0o700, parents=True, exist_ok=True)
    case = marker(brief or prompt)
    task_match = re.search(r"^task: (task_[0-9a-f]{32})$", prompt, re.MULTILINE)
    task = task_match[1] if task_match else None
    join = join_target(prompt)
    if role == "worker" and join:
        case, task = "bravo", join[1]
    assert re.fullmatch(r"otherday-[0-9a-f]{32}", thread), thread
    context = SESSIONS / (thread + ".context")
    if context.is_file():
        prior = json.loads(read(context))
        if case == "unidentified":
            case = prior["case"]
        if task is None and case == prior["case"]:
            task = prior["task"]
    if case != "unidentified":
        publish(context, dict(case=case, task=task))
    reset = int(time.time()) + 8 if case == role + "-quota" and once(case) else None
    path = SESSIONS / ("otherday-%020d-%s.json" % (time.monotonic_ns(), uuid.uuid4().hex))
    skills = {}
    for directory in (HOME / ".agents/skills", Path("/opt/wefton/skills")):
        if directory.is_dir():
            skills[str(directory)] = sorted(p.name for p in islice(directory.iterdir(), 32))
    value = dict(case=case, role=role, prompt=prompt, argv=sys.argv,
                 env=sorted(os.environ), cwd=os.getcwd(), conversation=thread,
                 opened=opened, received={k: v for k, v in params.items() if k != "input"},
                 started=time.monotonic_ns(), started_at=int(time.time()), reset=reset, skills=skills)
    if (HOME / "AGENTS.md").is_file():
        value["native_role"] = read(HOME / "AGENTS.md")
    if brief:
        value["dispatch_files"] = {name: read(name) for name in ("brief.md", "pack.md", "rules.md")}
    publish(path, value)
    event("turn/started", thread, turn={"id": TURN, "status": "inProgress", "items": []})
    if reset:
        quota(thread, reset)
        return
    try:
        assert case != "unidentified", "no current fixture task in the prompt"
        reply = act(role, case, prompt, task)
    except (AssertionError, OSError, subprocess.SubprocessError) as error:
        value["fixture_error"] = str(error)
        if isinstance(error, subprocess.CalledProcessError):
            value["fixture_stdout"] = error.stdout
            value["fixture_stderr"] = error.stderr
        publish(path, value)
        raise
    value.update(ended=time.monotonic_ns(), reply=reply)
    publish(path, value)
    item = {"type": "agentMessage", "id": "answer", "text": reply}
    event("item/agentMessage/delta", thread, turnId=TURN, itemId="answer", delta=reply)
    event("item/completed", thread, turnId=TURN, item=item)
    event("turn/completed", thread, turn={"id": TURN, "status": "completed", "items": [item]})


def app_server():
    thread = "otherday-" + uuid.uuid4().hex
    opened = {}
    for _ in range(128):
        line = sys.stdin.readline(256 * 1024 + 1)
        if not line:
            return
        assert len(line) <= 256 * 1024, "fixture request exceeded the input bound"
        request = json.loads(line)
        method = request.get("method")
        params = request.get("params") or {}
        result = {}
        if method == "initialize":
            result = {"codexHome": "/fixture", "platformFamily": "unix",
                      "platformOs": "linux", "userAgent": "otherday"}
        elif method == "account/read":
            result = {"account": {"type": "chatgpt"}}
        elif method in ("thread/start", "thread/resume"):
            thread = params.get("threadId", thread)
            opened = {"method": method, "params": params}
            result = {"thread": {"id": thread}}
        elif method == "turn/start":
            result = {"turn": {"id": TURN}}
        if "id" in request:
            provider({"jsonrpc": "2.0", "id": request["id"], "result": result})
        if method == "turn/start":
            run(thread, opened, params)


def write_schemas():
    output = Path(sys.argv[sys.argv.index("--out") + 1])
    for relative, body in CODEX_SCHEMAS.items():
        file = output / relative
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(body, encoding="utf-8")


if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.171.0")
elif sys.argv[1:3] == ["app-server", "generate-json-schema"]:
    write_schemas()
elif sys.argv[1:3] == ["login", "status"]:
    print("Logged in")
elif sys.argv[1:3] == ["debug", "models"]:
    levels = [{"effort": effort} for effort in ("low", "medium", "high")]
    print(json.dumps({"models": [
        {"slug": "gpt-6.1-terra", "display_name": "gpt 6.1 terra",
         "supported_reasoning_levels": levels},
        {"slug": "gpt-6-luna", "display_name": "gpt 6 luna",
         "supported_reasoning_levels": levels},
    ]}))
elif sys.argv[1:2] == ["usage"]:
    print("{}")
else:
    app_server()
