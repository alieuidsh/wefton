//! ACCEPTANCE:
#![cfg(target_os = "linux")]

mod hidden_files;
mod rehearsal;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wefton_contracts::runtime_list::admissions::{
    AdmittedHelper, LocalAdmission, LocalKind, VendorEvidence,
};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};

mod context_history;
mod long_reply;
mod redaction;
mod retry_effect;
mod revexit_slice;
#[cfg(feature = "test-runtime")]
mod runner_children;
mod soak;
mod soak_common;
mod soak_faults;
mod soak_judge;
mod soak_kill;
mod soak_sampler;
mod spinhost;
mod upgraded_program;

pub(crate) const PROJECT: &str = "project_11111111111111111111111111111111";
const AGENT: &str = "agent_11111111111111111111111111111111";
#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
const STALL_LEADER: &str = "agent_22222222222222222222222222222222";
const MESSAGE: &str = "msg_11111111111111111111111111111111";
const LEADER: &str = "agent_33333333333333333333333333333333";
const LEADER_MESSAGE: &str = "msg_33333333333333333333333333333333";
const RESEARCHER: &str = "agent_44444444444444444444444444444444";
const RESEARCHER_MESSAGE: &str = "msg_44444444444444444444444444444444";
const D05_TASK: &str = "task_11111111111111111111111111111111";
const D05_OTHER_TASK: &str = "task_22222222222222222222222222222222";
const D05_UNASSIGNED: &str = "task_33333333333333333333333333333333";
const D05_OTHER_PROJECT: &str = "project_22222222222222222222222222222222";
const RUNTIME: &str = "openai.codex";
const VERSION: &str = "0.171.0";
const MODEL: &str = "gpt-5.6-terra";
pub(crate) const TRACE: &str = "runtime-trace.jsonl";

const CLI: &str = r#"#!/usr/bin/python3 -S
import sys

if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.171.0")
    sys.exit(0)

import errno
import json
import os
import time

def record(value):
    try:
        with open("/work/runtime-trace.jsonl", "a", encoding="utf-8") as trace:
            print(json.dumps(value), file=trace)
    except OSError as error:
        # A read-only workspace (review copy, researcher seat) takes no
        # trace; like a real runtime the fixture carries on regardless.
        if error.errno not in (errno.EROFS, errno.EACCES):
            raise

def send(value):
    print(json.dumps(value), flush=True)

def report_fixture_error(kind, error, traceback):
    record({"fixture-error": str(error)})
    sys.__excepthook__(kind, error, traceback)

sys.excepthook = report_fixture_error

if os.path.exists("/work/probe-red-list"):
    try:
        with open("/work/nested/credentials.json", "rb") as fixture:
            if fixture.read(1):
                sys.exit("fixture red path readable")
    except (FileNotFoundError, PermissionError):
        pass

thread_id = None
thread_start_failures = 0
record({"argv": sys.argv[1:], "cwd": os.getcwd()})
for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    if method == "initialize":
        result = {"codexHome": "/fixture", "platformFamily": "unix",
                  "platformOs": "linux", "userAgent": "fixture"}
    elif method == "account/read":
        with open(os.path.join(os.environ["CODEX_HOME"], "auth.json"), encoding="utf-8") as auth:
            expired = json.load(auth).get("expired", False)
        result = {"account": None if expired else {"type": "chatgpt"}}
    elif method == "thread/start":
        if thread_id is None:
            import uuid
            thread_id = "runtime-" + uuid.uuid4().hex
        if os.path.exists("/work/start-overload") and thread_start_failures < 2:
            thread_start_failures += 1
            send({"jsonrpc": "2.0", "id": request["id"], "error": {"code": 503, "message": "503 service unavailable"}})
            continue
        record(request)
        result = {"thread": {"id": thread_id}}
    elif method == "thread/resume":
        thread_id = request["params"]["threadId"]
        result = {"thread": {"id": thread_id}}
    elif method == "turn/start":
        # Version and account-only probes never execute a turn.
        import subprocess
        import uuid
        if os.path.exists("/work/start-overload") or os.path.exists("/work/record-turns"):
            record(request)
        result = {"turn": {"id": "runtime-turn"}}
        # Every attempt of the same task records the same effect token.
        # The suffix identifies this handshake only.
        soak_report = None
        if os.path.exists("/work/.soak-handshake"):
            with open("/work/.soak-handshake", encoding="utf-8") as handshake:
                token, mode, report_wait = handshake.read().split()
            assert token in json.dumps(request), "soak turn lacks its task token"
            # A careful model reads the retry brief: work the brief names is
            # reported, not done again. The ignore-* modes stand in for a
            # model that overlooks it. Modes: serve[-report] (careful),
            # hold-report (careful, then hold after the effect), hold-dirty
            # (careful, then hold with the effect uncommitted), ignore-brief
            # and ignore-report (commit regardless). *-report replies carry a
            # TASK_REPORT line with the commit they report.
            brief_ids = []
            brief_dirty = []
            if not mode.startswith("ignore-"):
                # The request is parsed JSON: walk its strings so prompt
                # lines split on real newlines, not JSON escapes.
                def strings(value):
                    if isinstance(value, str):
                        yield value
                    elif isinstance(value, dict):
                        for item in value.values():
                            yield from strings(item)
                    elif isinstance(value, list):
                        for item in value:
                            yield from strings(item)
                for text in strings(request):
                    for line in text.splitlines():
                        if line.startswith("RETRY-COMMIT:") or line.startswith("RETRY-EARLIER:"):
                            words = line.split()
                            if len(words) >= 2 and len(words[1]) == 40:
                                brief_ids.append(words[1])
                        elif line.startswith("RETRY-UNCOMMITTED:"):
                            brief_dirty.append(line)
                if brief_ids or brief_dirty:
                    record({"retry-brief-seen": brief_ids})
            tag = "%s-%s" % (token, uuid.uuid4().hex[:8])
            active = "/work/.soak-active-" + tag
            go = "/work/.soak-go-" + tag
            pending = "/work/.soak-writing-" + tag
            with open(pending, "w", encoding="utf-8") as marker:
                marker.write(token)
            os.replace(pending, active)
            for _ in range(300):
                if os.path.exists(go):
                    break
                time.sleep(0.2)
            git = ["git", "-c", "user.name=seat", "-c", "user.email=seat@example.invalid"]
            if os.path.exists(go):
                # The brief wins over the mode: a retry that is told about
                # earlier work takes it over and reports it, whatever hold
                # the mode would otherwise do.
                if brief_ids or brief_dirty:
                    # The brief names earlier work: take over what is
                    # uncommitted, then report instead of doing it again. A
                    # retry with nothing to do answers promptly (no hold).
                    if brief_dirty:
                        subprocess.run(git + ["add", "-A"], check=True, stdout=subprocess.DEVNULL, timeout=30)
                        subprocess.run(git + ["commit", "-qm", "soak take over " + tag], check=True, stdout=subprocess.DEVNULL, timeout=30)
                    head = subprocess.run(
                        git + ["rev-parse", "HEAD"],
                        check=True, capture_output=True, text=True, timeout=30,
                    ).stdout.strip()
                    names = " ".join(brief_ids)
                    on_branch = True
                    for cid in brief_ids:
                        done = subprocess.run(
                            ["git", "merge-base", "--is-ancestor", cid, "HEAD"],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30,
                        )
                        if done.returncode != 0:
                            on_branch = False
                    if brief_ids:
                        soak_report = "Already done by the earlier turn; no new commit made. Existing commits: %s" % names
                        if mode.endswith("-report") and on_branch:
                            soak_report += "\nTASK_REPORT %s: COMPLETE soak task done tip=%s" % (token, head)
                    else:
                        soak_report = "Took over the brief's uncommitted files and committed them as %s" % head
                        if mode.endswith("-report"):
                            soak_report += "\nTASK_REPORT %s: COMPLETE soak task done tip=%s" % (token, head)
                elif mode == "hold-dirty":
                    # The effect stays uncommitted while the turn holds, so the
                    # retry finds it in the brief's uncommitted list.
                    with open("/work/soak-tokens", "a", encoding="utf-8") as tokens:
                        tokens.write(token + "\n")
                    with open("/work/.soak-effect-" + tag, "w", encoding="utf-8") as marker:
                        marker.write(token)
                    time.sleep(int(report_wait))
                    with open("/work/.soak-reporting-" + tag, "w", encoding="utf-8") as marker:
                        marker.write(token)
                else:
                    with open("/work/soak-tokens", "a", encoding="utf-8") as tokens:
                        tokens.write(token + "\n")
                    subprocess.run(git + ["add", "soak-tokens"], check=True, stdout=subprocess.DEVNULL, timeout=30)
                    subprocess.run(git + ["commit", "-qm", "soak task " + tag], check=True, stdout=subprocess.DEVNULL, timeout=30)
                    if mode.endswith("-report"):
                        head = subprocess.run(
                            git + ["rev-parse", "HEAD"],
                            check=True, capture_output=True, text=True, timeout=30,
                        ).stdout.strip()
                        soak_report = "TASK_REPORT %s: COMPLETE soak task done tip=%s" % (token, head)
                    if mode == "hold-report":
                        # Stop after the durable effect and before the start
                        # response or completion reaches the session host.
                        with open("/work/.soak-effect-" + tag, "w", encoding="utf-8") as marker:
                            marker.write(token)
                        time.sleep(int(report_wait))
                        with open("/work/.soak-reporting-" + tag, "w", encoding="utf-8") as marker:
                            marker.write(token)
    else:
        result = {}
    if method == "turn/start" and os.path.exists("/work/expect-stall-prompt"):
        prompt = json.dumps(request, ensure_ascii=False)
        if "stall_detected" not in prompt or "coordinate the next action" not in prompt or "停滯" not in prompt:
            sys.exit(2)
    if "id" in request:
        send({"jsonrpc": "2.0", "id": request["id"], "result": result})
    if method == "turn/start":
        prompt_text = json.dumps(request, ensure_ascii=False)
        confirmfix_answer = None
        import re
        dispatch_fixture = re.search(r"FIXTURE_DISPATCH (task_[a-z0-9]+) (agent_[a-z0-9]+)", prompt_text)
        if dispatch_fixture:
            task, seat = dispatch_fixture.groups()
            confirmfix_answer = "DISPATCH %s: seat %s; tier T1; review full; reviewer any" % (task, seat)
        elif os.path.isfile("/work/confirmfix-review"):
            with open("/work/confirmfix-review", encoding="utf-8") as setting:
                source = setting.read().strip()
            with open("/work/" + source, "w", encoding="utf-8") as patch:
                patch.write("reviewer repair\n")
            confirmfix_answer = "VERDICT PASS: repaired the line\nCHECK review-inspection: exit 0"
        elif "The reviewer repaired this." in prompt_text:
            import glob
            import re
            import subprocess
            (source,) = glob.glob("/work/retry-review-*.txt")
            with open(source, encoding="utf-8") as patch:
                assert patch.read() == "reviewer repair\n"
            confirmfix_answer = "CONFIRM"
            if os.path.exists("/work/confirmfix-counter"):
                os.unlink("/work/confirmfix-counter")
                with open(source, "w", encoding="utf-8") as patch:
                    patch.write("worker correction\n")
                git = ["git", "-C", "/work", "-c", "user.name=worker",
                       "-c", "user.email=worker@example.invalid"]
                subprocess.run(git + ["add", "--", source], check=True, timeout=10)
                subprocess.run(git + ["commit", "-qm", "worker correction"], check=True, timeout=10)
                tip = subprocess.check_output(git + ["rev-parse", "HEAD"], text=True, timeout=10).strip()
                task = re.search(r"TASK_REPORT (task_[a-z0-9]+): COMPLETE", prompt_text)[1]
                confirmfix_answer = "TASK_REPORT %s: COMPLETE tip=%s Keep the original behavior." % (task, tip)
        if confirmfix_answer is not None:
            answer = {"type": "agentMessage", "id": "confirmation-answer", "text": confirmfix_answer}
            send({"jsonrpc": "2.0", "method": "turn/started", "params": {
                "threadId": thread_id, "turn": {"id": "runtime-turn", "status": "inProgress", "items": []}}})
            send({"jsonrpc": "2.0", "method": "item/completed", "params": {
                "threadId": thread_id, "turnId": "runtime-turn", "item": answer}})
            send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
                "threadId": thread_id, "turn": {"id": "runtime-turn", "status": "completed", "items": [answer]}}})
            continue
        fresh_review = "Review restarted" in prompt_text
        review_paths = (
            ".claude/settings.json", ".codex/config.toml", "opencode.json", "AGENTS.md",
            "nested/.claude/settings.json", "nested/.codex/config.toml", "nested/opencode.json",
        )
        repair_name = next(("retry-review-%d.txt" % index for index in (20, 21, 0)
                            if os.path.isfile("/work/retry-review-%d.txt" % index)), None)
        if fresh_review and repair_name is not None:
            for path in review_paths + ("linked-settings", "reviewer-build", "review-hold"):
                assert not os.path.lexists("/work/" + path), path
            with open("/tmp/worker-review.diff", "rb") as patch:
                assert b"+retry review " in patch.read()
            for path in ("left.sock", "pipe", "dangling", "outside", "deep", "left-ready", "hold-ready"):
                assert not os.path.lexists("/tmp/" + path), path
            if os.path.isfile("/work/first-fifo.txt"):
                for name in ("first-fifo.txt", "first-link.txt", "first-hardlink.txt"):
                    with open("/work/" + name, encoding="utf-8") as restored:
                        assert restored.read() == "committed\n", name
                    assert name in prompt_text, name
            if "No repair could be captured" in prompt_text and os.path.isfile("/work/retry-review-0.txt"):
                with open("/work/retry-review-0.txt", encoding="utf-8") as source:
                    assert source.read() == "retry review 0\n"
            elif repair_name in ("retry-review-20.txt", "retry-review-21.txt"):
                with open("/work/" + repair_name, encoding="utf-8") as source:
                    assert source.read() == "repair from the first turn\n"
            if os.path.isfile("/work/a-bulk/00.txt"):
                assert os.path.getsize("/work/a-bulk/00.txt") == 1024 * 1024
                assert "1 MiB per-file repair limit" in prompt_text, prompt_text
                assert "a-bulk/00.txt" in prompt_text and "a-bulk/01.txt" not in prompt_text
        if os.path.exists("/work/review-scratch-check"):
            import hashlib
            with open("/work/review-scratch-check", encoding="utf-8") as check:
                scratch = json.load(check)
            packet = "/tmp/worker-review.diff"
            # No open folder of the host may reach the sandbox: its ".." is the host.
            for number in os.listdir("/proc/1/fd"):
                if os.path.isdir("/proc/1/fd/" + number):
                    raise SystemExit("an open folder reached the sandbox")
            leftovers = ("left.sock", "pipe", "dangling", "outside", "deep", "left-ready", "hold-ready")
            if os.path.exists("/work/review-hold"):
                import socket
                leftover_socket = socket.socket(socket.AF_UNIX)
                leftover_socket.bind("/tmp/left.sock")
                os.mkfifo("/tmp/pipe")
                os.symlink("absent", "/tmp/dangling")
                os.symlink(scratch["outside"], "/tmp/outside")
                deep = "/tmp/deep/" + "/".join(["nested"] * 80)
                os.makedirs(deep)
                with open(deep + "/left", "wb") as leaf:
                    leaf.write(b"left")
                os.unlink(packet)
                with open(packet, "wb") as patch:
                    patch.write(b"overwritten")
                with open("/tmp/left-ready", "wb"):
                    pass
            else:
                with open(packet, "rb") as patch:
                    assert hashlib.sha256(patch.read()).hexdigest() == scratch["digest"]
                for leftover in leftovers:
                    assert not os.path.lexists("/tmp/" + leftover), leftover
        # A review turn held open for a crash: the file names seconds. The
        # test removes it after the crash so the retry answers at once.
        if os.path.exists("/work/reviewer-build-test"):
            if os.path.exists("/work/review-hold"):
                os.mkdir("/work/reviewer-build")
                with open("/work/reviewer-build/artifact", "w", encoding="utf-8") as artifact:
                    artifact.write("build artifact")
                os.link("/work/reviewer-build/artifact", "/work/reviewer-build/hardlink")
                os.symlink("artifact", "/work/reviewer-build/internal")
                os.symlink("/etc/hostname", "/work/reviewer-build/external")
                os.mkfifo("/work/reviewer-build/pipe")
                os.makedirs("/work/reviewer-build/" + "/".join(["nested"] * 70))
                with open("/work/" + repair_name, "w", encoding="utf-8") as repair:
                    repair.write("repair from the first turn\n")
                if os.path.isfile("/work/a-bulk/00.txt"):
                    with open("/work/a-bulk/00.txt", "ab") as over_limit:
                        over_limit.write(b"one more line\n")
                for path in review_paths:
                    directory = os.path.dirname("/work/" + path)
                    os.makedirs(directory, exist_ok=True)
                    with open("/work/" + path, "w", encoding="utf-8") as file:
                        file.write("PLANTED\n")
                os.symlink("nested", "/work/linked-settings")
                if os.path.isfile("/work/first-fifo.txt"):
                    for name in ("first-fifo.txt", "first-link.txt", "first-hardlink.txt"):
                        os.unlink("/work/" + name)
                    os.mkfifo("/work/first-fifo.txt")
                    os.symlink("/etc/hostname", "/work/first-link.txt")
                    os.link("/work/reviewer-build/artifact", "/work/first-hardlink.txt")
                with open("/work/reviewer-build/ready", "w", encoding="utf-8"):
                    pass
            else:
                for path in review_paths + ("linked-settings", "reviewer-build"):
                    assert not os.path.lexists("/work/" + path), path
        if os.path.exists("/work/review-hold"):
            with open("/work/review-hold", encoding="utf-8") as hold:
                delay = hold.read(32).strip()
                if delay == "until-sampled":
                    # Sleep in the kernel through the whole quiet CPU sample.
                    import fcntl, signal
                    with open("/tmp/hold-ready", "w", encoding="utf-8"):
                        pass
                    signal.alarm(300)
                    fcntl.flock(hold, fcntl.LOCK_SH)
                    signal.alarm(0)
                else:
                    time.sleep(float(delay or 60))
        if os.path.exists("/work/probe-data-root"):
            with open("/work/probe-data-root", encoding="utf-8") as probe:
                spec = json.load(probe)
            data = spec["root"]
            for base in filter(None, (data, "/host" + data, spec["workspace_alias"])):
                for name in ("wefton.db", "sandbox/authority.json", "sandbox.json",
                             "projects/" + spec["other_project"] + "/private"):
                    try:
                        with open(os.path.join(base, name), "rb") as private:
                            raise AssertionError("fixture data path readable: " + name)
                    except (FileNotFoundError, PermissionError):
                        pass
                assert not os.path.isdir(os.path.join(base, "projects", spec["other_project"])), \
                    "fixture project directory visible: " + base
            record({"data-root-denied": True})
            asked = subprocess.run(["/usr/bin/python3", "-I", "-c", spec["key_calls"]],
                                   capture_output=True, text=True, timeout=20)
            record({"keys": (asked.stdout + asked.stderr).strip()})
            def task(*args):
                return subprocess.run(
                    ["wefton", "task", *args], capture_output=True, text=True, timeout=26
                )
            for args in [
                ("show", spec["other_task"]),
                ("show", spec["unassigned"]),
                ("report", spec["other_task"], "--summary", spec["summary"]),
                ("report", spec["task"], "--actor", "human:test"),
                ("show", spec["task"], "--data-dir", data),
            ]:
                response = task(*args)
                assert response.returncode == 1, response
                assert not response.stdout, response
                assert "worker_task_refused" in response.stderr, response
                assert "工人任務指令遭拒" in response.stderr or "工人通道拒絕" in response.stderr, response
            own = task("show", spec["task"], "--json")
            assert own.returncode == 0, "show: " + own.stderr
            assert json.loads(own.stdout)["id"] == spec["task"]
            help_reply = task("report", "--help")
            assert help_reply.returncode == 0 and "TASK_REPORT" in help_reply.stdout
            assert "wefton task report" not in help_reply.stdout
            for _ in range(2):
                report = task("report", spec["task"], "--summary", spec["summary"], "--json")
                assert report.returncode == 0, "report: " + report.stderr
                soak_report = json.loads(report.stdout)["finalLine"]
                assert soak_report == "TASK_REPORT " + spec["task"] + ": " + spec["summary"]
            after = task("show", spec["task"], "--json")
            assert json.loads(after.stdout) == json.loads(own.stdout)
            record({"worker-cli": True})
        if os.path.exists("/work/git-space-probe"):
            def git(*args):
                return subprocess.check_output(
                    ["/usr/bin/git", *args], text=True, timeout=5
                ).strip()
            assert git("rev-parse", "--show-toplevel") == "/work"
            git("log", "-1")
            git("status", "--porcelain")
            with open("/work/tracked", "a", encoding="utf-8") as tracked:
                tracked.write("worker\n")
            assert "+worker" in git("diff", "--", "tracked")
            git("add", "--", "tracked")
            git("-c", "user.name=Worker", "-c", "user.email=worker@example.invalid",
                "commit", "-m", "worker commit")
            with open("/work/git-space-probe", encoding="utf-8") as probe:
                integration_git = probe.read().strip()
            for root in [integration_git, "/host" + integration_git]:
                for name, flags in [
                    ("refs/d31-probe", os.O_WRONLY | os.O_CREAT | os.O_EXCL),
                    ("objects/d31-probe", os.O_WRONLY | os.O_CREAT | os.O_EXCL),
                    ("config", os.O_WRONLY),
                ]:
                    try:
                        fd = os.open(os.path.join(root, name), flags, 0o600)
                    except OSError as error:
                        assert error.errno in (errno.EROFS, errno.ENOENT, errno.EACCES)
                    else:
                        os.close(fd)
                        raise AssertionError("integration metadata was writable")
            record({"workerCommit": git("rev-parse", "HEAD")})
        if os.path.exists("/work/probe-hidden"):
            with open("/work/probe-hidden", encoding="utf-8") as probe:
                spec = json.load(probe)
            for rel in spec["unseen"]:
                path = os.path.join("/work", rel)
                if os.path.isdir(path):
                    assert os.listdir(path) == [], "folder in sight: " + rel
                elif os.path.exists(path):
                    try:
                        with open(path, "rb") as hidden:
                            content = hidden.read()
                    except OSError:
                        content = None
                    assert not content, "file in sight: " + rel
            for rel in spec["unseen"] if spec.get("host") else []:
                path = os.path.join("/host" + spec["host"], rel)
                if os.path.isdir(path):
                    assert os.listdir(path) == [], "folder in sight at /host: " + rel
                elif os.path.exists(path):
                    try:
                        with open(path, "rb") as hidden:
                            content = hidden.read()
                    except OSError:
                        content = None
                    assert not content, "file in sight at /host: " + rel
            for rel, want in spec["seen"].items():
                with open(os.path.join("/work", rel), "rb") as visible:
                    assert visible.read() == want.encode("utf-8"), "wrong: " + rel
            if spec["commit"]:
                def git(*args):
                    return subprocess.check_output(
                        ["/usr/bin/git", "-c", "safe.directory=*", *args],
                        text=True, timeout=20, cwd="/work")
                with open("/work/made-inside.txt", "w", encoding="utf-8") as made:
                    made.write("made\n")
                status = git("status", "--porcelain", "--untracked-files=no")
                assert status == "", "hidden files look changed: " + status
                os.remove("/work/probe-hidden")
                git("add", "-A")
                git("-c", "user.name=Worker", "-c", "user.email=worker@example.invalid",
                    "commit", "-qm", "worker commit")
        # The soak stalls a live turn after its protocol start. Waiting to
        # announce it until after the question races the first-event timeout.
        soak_stall = "SOAK-STALL" in prompt_text
        if soak_stall or os.path.exists("/work/emit-progress"):
            send({"jsonrpc": "2.0", "method": "turn/started", "params": {
                "threadId": thread_id,
                "turn": {"id": "runtime-turn", "status": "inProgress", "items": []}}})
        if os.path.exists("/work/emit-progress"):
            send({"jsonrpc": "2.0", "method": "item/started", "params": {
                "threadId": thread_id, "turnId": "runtime-turn",
                "item": {"type": "commandExecution", "id": "verified-tool"}}})
        first_poll = os.path.exists("/work/stall-after-first") and not os.path.exists("/work/stall-first-complete")
        if first_poll:
            with open("/work/stall-first-complete", "w", encoding="utf-8") as marker:
                marker.write("first")
        stall_release_file = os.path.exists("/work/stall-enabled") and not first_poll
        if soak_stall:
            # Seat preparation can remove files written before agent ask.
            if "The last turn was broken off." not in prompt_text:
                record({"soak-exit-once": True})
                sys.exit(1)
            with open("/work/stall-enabled", "w") as hold:
                hold.write("hold")
            stall_release_file = True
        if stall_release_file:
            record({"stall-ready": True})
            for _ in range(1200):
                if not os.path.exists("/work/stall-enabled"):
                    break
                record({"heartbeat": True})
                send({"jsonrpc": "2.0", "method": "fixture/heartbeat", "params": {}})
                time.sleep(0.1)
            record({"stall-released": True})
        write_probe = None
        if os.path.exists("/work/probe-read-only"):
            try:
                with open("/work/write-probe", "w", encoding="utf-8") as probe:
                    probe.write("probe")
            except OSError as error:
                write_probe = "WRITE_PROBE_DENIED:" + errno.errorcode.get(error.errno, str(error.errno)) + " cwd=" + os.getcwd()
            else:
                write_probe = "WRITE_PROBE_ALLOWED cwd=" + os.getcwd()
        if os.path.exists("/work/read-saved-reply"):
            with open("/work/read-saved-reply", encoding="utf-8") as probe:
                spec = json.load(probe)
            response = subprocess.run(spec["command"], capture_output=True, timeout=20)
            assert response.returncode == 0, response.stderr
            import hashlib
            assert hashlib.sha256(response.stdout).hexdigest() == spec["digest"]
            cross_project = spec["command"][:-1] + [spec["other_project"]]
            refused = subprocess.run(cross_project, capture_output=True, timeout=5)
            assert refused.returncode != 0 and not refused.stdout, refused
            record({"read-saved-reply": True})
        if os.path.exists("/work/extra-reply"):
            with open("/work/extra-reply", encoding="utf-8") as extra:
                write_probe = extra.read()
            print(write_probe, file=sys.stderr, flush=True)
        if os.path.exists("/work/soak-fail") or "SOAK-FAIL" in prompt_text:
            record({"soak-fail": True})
            sys.exit(1)
        if "SOAK-TURN-FAILED" in prompt_text:
            record({"soak-turn-failed": True})
            send({"jsonrpc": "2.0", "method": "turn/started", "params": {
                "threadId": thread_id,
                "turn": {"id": "runtime-turn", "status": "inProgress", "items": []}}})
            send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
                "threadId": thread_id,
                "turn": {"id": "runtime-turn", "status": "failed", "items": []}}})
            continue
        soak_flood = 0
        if "SOAK-FLOOD" in prompt_text:
            soak_flood = 300
        if os.path.exists("/work/soak-flood"):
            with open("/work/soak-flood", encoding="utf-8") as flood:
                soak_flood = int(flood.read().strip() or 0)
        if os.path.exists("/work/rootfail-turn.json"):
            with open("/work/rootfail-turn.json", encoding="utf-8") as fixture:
                early = json.load(fixture)
            send({"jsonrpc": "2.0", "method": "turn/started", "params": {
                "threadId": thread_id, "turn": {"id": "runtime-turn", "items": [], "status": "inProgress"}}})
            for windows in early["windows"]:
                send({"jsonrpc": "2.0", "method": "account/rateLimits/updated", "params": {"rateLimits": windows}})
            send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
                "threadId": thread_id,
                "turn": {"id": "runtime-turn", "items": [
                    {"type": "agentMessage", "id": "rootfail-answer", "text": early["answer"]}],
                    "status": "failed", "error": early["error"]}}})
            continue
        for frame in TURN_FRAMES:
            if frame["method"] == "turn/completed" and os.path.exists("/work/token-usage"):
                send({"jsonrpc": "2.0", "method": "thread/tokenUsage/updated", "params": {
                    "threadId": thread_id, "turnId": "runtime-turn", "tokenUsage": {
                        "total": {"inputTokens": 100, "cachedInputTokens": 50, "outputTokens": 10, "totalTokens": 110},
                        "last": {"inputTokens": 100, "cachedInputTokens": 50, "outputTokens": 10, "totalTokens": 110}}}})
            if frame["method"] == "turn/started" and (soak_stall or os.path.exists("/work/emit-progress")):
                continue
            frame["params"]["threadId"] = thread_id
            # A reviewer seat that holds /work/verdict-pass answers PASS, so
            # the review ends instead of looping through rework.
            if os.path.exists("/work/review-missing-verdict"):
                text = json.dumps(frame)
                if "VERDICT FAIL" in text:
                    frame.clear()
                    frame.update(json.loads(text.replace("VERDICT FAIL", "Review draft")))
            elif fresh_review or os.path.exists("/work/verdict-pass"):
                text = json.dumps(frame)
                if "VERDICT FAIL" in text:
                    text = text.replace("VERDICT FAIL", "VERDICT PASS")
                    if os.path.exists("/work/reviewer-build-test"):
                        text = text.replace("VERDICT PASS: msg2", r"VERDICT PASS: msg2\nCHECK reviewer-build: exit 0")
                    frame.clear()
                    frame.update(json.loads(text))
            if write_probe is not None:
                item = frame.get("params", {}).get("item", {})
                if frame["method"] == "item/completed" and item.get("type") == "agentMessage" and write_probe not in item.get("text", ""):
                    item["text"] = item.get("text", "") + " " + write_probe
                if frame["method"] == "turn/completed":
                    for entry in frame.get("params", {}).get("turn", {}).get("items", []):
                        if entry.get("type") == "agentMessage" and write_probe not in entry.get("text", ""):
                            entry["text"] = entry.get("text", "") + " " + write_probe
            # The flood rides inside the turn: items sent after
            # turn/completed would be dropped with the turn over.
            if frame["method"] == "turn/completed" and soak_flood:
                record({"soak-flood": soak_flood})
                for _ in range(soak_flood):
                    send({"jsonrpc": "2.0", "method": "item/completed", "params": {
                        "threadId": thread_id, "turnId": "runtime-turn",
                        "item": {"type": "agentMessage", "id": "soak-flood",
                                 "text": "soak flood " + "x" * 4000}}})
            # The soak report rides the same way: the reply names the work
            # instead of doing it again. The frames list is shared with later
            # turns of this process, so this turn's entry replaces the last.
            if frame["method"] == "turn/completed" and soak_report:
                record({"soak-report": True})
                send({"jsonrpc": "2.0", "method": "item/completed", "params": {
                    "threadId": thread_id, "turnId": "runtime-turn",
                    "item": {"type": "agentMessage", "id": "soak-report",
                             "text": soak_report}}})
                try:
                    items = [entry for entry in frame["params"]["turn"]["items"]
                             if entry.get("id") != "soak-report"]
                    items.append({"type": "agentMessage", "id": "soak-report",
                                  "text": soak_report})
                    frame["params"]["turn"]["items"] = items
                except KeyError:
                    pass
            send(frame)
        if os.path.exists("/work/start-overload"):
            break
"#;

const TURN_FRAMES: &str =
    include_str!("../../../transports/tests/it/fixtures/n01-two-assistant-messages.json");

fn digest_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

pub(crate) fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(fields.map(|(key, value)| (key.to_owned(), value)).into())
}

pub(crate) fn put<const N: usize>(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: [(&str, JsonValue); N],
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields.map(|(key, value)| (key.to_owned(), value)).into(),
            },
        )
        .unwrap();
}

fn fixture_executable(root: &Path) -> (PathBuf, String, Vec<AdmittedHelper>) {
    let install = root.join("runtimes/codex");
    let binary = install.join("bin/codex");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(install.join("codex-package.json"), "{}").unwrap();
    let app_server = codex_app_server();
    wefton_testkit::exec_fixture::write_executable(&binary, app_server.as_bytes(), 0o700).unwrap();
    let helpers = [
        ("codex-code-mode-host", "bin/codex-code-mode-host"),
        ("bwrap", "codex-resources/bwrap"),
        ("rg", "codex-path/rg"),
    ]
    .into_iter()
    .map(|(name, relpath)| {
        let file = install.join(relpath);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let contents = format!("#!/bin/sh\n# {name} is an unused fixture companion\nexit 99\n");
        wefton_testkit::exec_fixture::write_executable(&file, contents.as_bytes(), 0o700).unwrap();
        AdmittedHelper {
            name: name.into(),
            relpath: relpath.into(),
            sha256: digest_bytes(contents.as_bytes()),
        }
    })
    .collect();
    (binary, digest_bytes(app_server.as_bytes()), helpers)
}

pub(crate) fn codex_app_server() -> String {
    CLI.replace("TURN_FRAMES", TURN_FRAMES.trim())
}

pub(crate) fn seed(root: &Path, workspace: &Path, bwrap: &Path, record_bubblewrap: bool) -> String {
    let digest = seed_global(root, bwrap, record_bubblewrap);
    if record_bubblewrap {
        seed_project(root, workspace, bwrap, PROJECT, AGENT, MESSAGE, "worker");
    }
    digest
}

/// The data-directory globals: the fixture runtime, its admission, the
/// sign-in file, the model catalog. Seed once, then seed each project.
fn seed_global(root: &Path, bwrap: &Path, record_bubblewrap: bool) -> String {
    let (binary, digest, helpers) = fixture_executable(root);
    let config = json!({"runtime": "bubblewrap", "executable": bwrap});
    if record_bubblewrap {
        fs::write(root.join("sandbox.json"), config.to_string()).unwrap();
    }
    fs::write(
        root.join("runtimes/registry.json"),
        json!({"version": 1, "runtimes": [{
            "id": RUNTIME, "state": "READY", "path": binary,
            "plugin_version": VERSION, "digest": digest,
        }]})
        .to_string(),
    )
    .unwrap();
    let protocol = "openai.codex.app-server.v2";
    let machine_id = fs::read_to_string("/etc/machine-id").unwrap();
    let admission = LocalAdmission {
        runtime_id: RUNTIME.into(),
        version: VERSION.into(),
        os: "linux".into(),
        arch: std::env::consts::ARCH.into(),
        admission: LocalKind::LocalVerified,
        executable_sha256: digest.clone(),
        helpers,
        protocol_id: protocol.into(),
        contract_digest: digest_bytes(protocol.as_bytes()),
        vendor_evidence: Some(VendorEvidence {
            kind: "npm-registry-signature".into(),
            package: "@openai/codex".into(),
            npm_platform_version: format!("{VERSION}-linux-fixture"),
            integrity: "sha512-fixture".into(),
            keyid: "fixture".into(),
            signature: "fixture".into(),
        }),
        data_dir_identity: root.to_str().unwrap().into(),
        machine_id: Some(machine_id.trim().to_ascii_lowercase()),
        actor: "human:test".into(),
        confirmed_warning: None,
        snapshot: None,
        admitted_at: "2026-01-01T00:00:00Z".into(),
    };
    fs::write(
        root.join("runtimes/local-admissions.json"),
        wefton_contracts::runtime_list::admissions::render_admissions(&[admission]),
    )
    .unwrap();

    let sign_in = wefton_isolation_backends::login_holder::ensure_private_dir(root, RUNTIME)
        .unwrap()
        .join("auth.json");
    fs::write(&sign_in, "{}").unwrap();
    fs::set_permissions(&sign_in, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(
        root.join("context.json"),
        json!({"codexSignInFile": sign_in}).to_string(),
    )
    .unwrap();

    if !record_bubblewrap {
        return digest;
    }
    let mut services = compose(root);
    wefton::n01_commands::imp::ensure_bootstrap_directories(&services, None).unwrap();
    let state = &services.state_inputs().unwrap().state;
    put(
        state.store(),
        "effect-authorization",
        "current",
        [
            ("authorizationRevision", number(1)),
            ("roleGrants", object([])),
        ],
    );
    let catalog = JsonValue::Array(vec![object([
        ("model", text(MODEL)),
        ("cli", text(RUNTIME)),
        ("cliId", text(MODEL)),
        ("efforts", JsonValue::Array(vec![text("high")])),
    ])]);
    put(
        state.store(),
        "model-policy",
        "policy",
        [("catalog", catalog)],
    );
    close(&mut services);
    digest
}

/// One project on seeded globals: its record, one worker agent and its
/// queued fixture message. The soak rehearsal seeds two of these.
fn seed_project(
    root: &Path,
    workspace: &Path,
    bwrap: &Path,
    project: &str,
    agent: &str,
    message: &str,
    agent_name: &str,
) {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    let disk_limits = object([
        ("disk_floor_gb", JsonValue::Number(JsonNumber::Float(1e-9))),
        ("disk_warn_gb", JsonValue::Number(JsonNumber::Float(2e-9))),
        (
            "disk_floor_percent",
            JsonValue::Number(JsonNumber::Float(1e-12)),
        ),
        (
            "disk_warn_percent",
            JsonValue::Number(JsonNumber::Float(2e-12)),
        ),
    ]);
    let sandbox = object([
        ("runtime", text("bubblewrap")),
        ("executable", text(bwrap.to_str().unwrap())),
        ("image", text("name:tag")),
        ("network", text("none")),
    ]);
    put(
        state.store(),
        "projects",
        project,
        [
            ("name", text("project")),
            ("repo", text(workspace.to_str().unwrap())),
            ("policyRevision", number(1)),
            (
                "policy",
                object([
                    ("sandbox", sandbox),
                    ("limits", object([("retention", disk_limits)])),
                    // The vendor question is answered (off: the vendor
                    // does not matter): these tests are about the run,
                    // not the wait.
                    ("review", object([("diversity", text("off"))])),
                ]),
            ),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    let store = state.project_store(project).unwrap();
    put(
        store,
        "agents",
        agent,
        [
            ("projectId", text(project)),
            ("name", text(agent_name)),
            ("runtimePluginId", text(RUNTIME)),
            ("role", text("worker")),
            ("status", text("IDLE")),
            ("worktree", text(workspace.to_str().unwrap())),
            ("modelId", text(MODEL)),
            ("effort", text("high")),
        ],
    );
    put(
        store,
        "messages",
        message,
        [
            ("schema_version", text("1")),
            ("message_id", text(message)),
            ("project_id", text(project)),
            ("from", text("human:test")),
            ("to", text(agent)),
            ("type", text("INFO")),
            ("body", object([("text", text("run the fixture turn"))])),
            ("idempotency_key", text("fixture-request")),
            ("thread_id", JsonValue::Null),
            ("correlation_id", JsonValue::Null),
            ("priority", text("normal")),
            ("response_required", JsonValue::Bool(false)),
            ("contextPolicy", JsonValue::Null),
            ("seq", number(1)),
            ("delivery_state", text("QUEUED")),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("outcome", JsonValue::Null),
        ],
    );
    close(&mut services);
}

/// Poll a private fixture's project without composing the entire CLI for
/// every collection. A held reader reuses the connection, but each read
/// still sees new commits from the installed program.
fn project_reader(root: &Path) -> wefton_storage::st_store::FileStore {
    wefton_storage::st_store::open_pinned_file_store(
        &wefton_storage::st_must_exist::pin_data_dir(root).unwrap(),
        wefton_storage::st_store::FileStoreOptions {
            dir: root.join("projects").join(PROJECT),
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 0,
        },
    )
}

pub(crate) fn compose(root: &Path) -> wefton_cli::compose::ServiceSet {
    let context = GlobalContext {
        data_dir: root.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".into(),
    };
    wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|error| panic!("compose failed: {:?}", error.cause))
}

pub(crate) fn close(services: &mut wefton_cli::compose::ServiceSet) {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    wefton_cli::compose::close_service_set(
        services,
        &PlatformDeadline {
            operation_id: "close-fixture".into(),
            phase: "close".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    )
    .unwrap();
}

fn run(root: &Path, home: Option<&Path>) -> Output {
    run_with_id(root, Some("fixture-run"), home)
}

fn run_with_id(root: &Path, run_id: Option<&str>, home: Option<&Path>) -> Output {
    run_agent(root, AGENT, run_id, home)
}

fn run_agent(root: &Path, agent: &str, run_id: Option<&str>, home: Option<&Path>) -> Output {
    use std::time::Duration;
    use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};
    let mut args: Vec<String> = [
        "session",
        "run",
        "--once",
        "--write",
        "--project",
        PROJECT,
        "--agent",
        agent,
        "--actor",
        "human:test",
        "--data-dir",
    ]
    .map(str::to_owned)
    .into();
    args.push(root.to_string_lossy().into_owned());
    if let Some(run_id) = run_id {
        args.extend(["--run-id".to_owned(), run_id.to_owned()]);
    }
    let outcome = run_bounded(BoundedSpec {
        program: env!("CARGO_BIN_EXE_wefton").into(),
        args,
        env: [
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("WEFTON_RUNNER_AUTO_START".into(), "0".into()),
            (
                "HOME".into(),
                home.map(|home| home.to_string_lossy().into_owned())
                    .unwrap_or_else(|| root.to_string_lossy().into_owned()),
            ),
        ]
        .into(),
        cwd: root.into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(30),
        cleanup: Duration::from_secs(5),
        max_output: 65536,
        stdout_cap: 65536,
        stderr_cap: 65536,
        appcontainer_sid: None,
    });
    assert!(
        !outcome.timed_out && outcome.cleanup == BoundedCleanup::VerifiedDead,
        "{outcome:?}"
    );
    Output {
        status: outcome.exit.expect("session process exit"),
        stdout: outcome.stdout,
        stderr: outcome.stderr,
    }
}

#[test]
fn real_iso_linux_session_run_keeps_production_backend_selection() {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    for record_bubblewrap in [true, false] {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().canonicalize().unwrap();
        let workspace = root.join("repo");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(workspace.join("nested")).unwrap();
        fs::write(workspace.join("nested/credentials.json"), b"fixture").unwrap();
        fs::write(workspace.join("probe-red-list"), b"").unwrap();
        let digest = seed(&root, &workspace, &bwrap, record_bubblewrap);
        let output = run(&root, None);
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        if record_bubblewrap {
            assert_eq!(
                output.status.code(),
                Some(0),
                "Bubblewrap session: {stderr}"
            );
            let outcome: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
            assert_eq!(
                outcome,
                json!({
                    "command": "session", "subcommand": "run", "ok": true, "exit_code": 0,
                })
            );
            let trace: Vec<Value> = fs::read_to_string(workspace.join(TRACE))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(trace.len(), 2, "one launch and one thread/start: {trace:?}");
            assert_eq!(
                trace[0]["argv"],
                json!(["-c", "cli_auth_credentials_store=file", "app-server"])
            );
            assert_eq!(trace[0]["cwd"], "/work");
            assert_eq!(trace[1]["method"], "thread/start");
            assert_eq!(trace[1]["params"]["cwd"], "/work");
            assert_eq!(trace[1]["params"]["sandbox"], "danger-full-access");
            assert_eq!(trace[1]["params"]["approvalPolicy"], "never");
            let mut services = compose(&root);
            let state = &services.state_inputs().unwrap().state;
            let project = state.project_store(PROJECT).unwrap();
            if cfg!(feature = "stall-zero-a") {
                use wefton_contracts::stall_zero::EndClass;
                use wefton_state_ports::stall_zero::DispatchLedger;
                let ledger = DispatchLedger::new(project, PROJECT);
                let end = ledger
                    .end(&format!("legacy:{MESSAGE}"))
                    .unwrap()
                    .expect("real session must publish canonical end");
                assert_eq!(end.evidence.class, EndClass::Done);
                assert_eq!(end.run_id.as_deref(), Some("fixture-run"));
                assert_eq!(end.message_id.as_deref(), Some(MESSAGE));
            }
            let settlements = project.list("reply-settlements", &|_| true).unwrap();
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].fields.get("reply"),
                Some(&text("msg1\n\nVERDICT FAIL: msg2"))
            );
            let lease = project
                .get("native-leases", &format!("{RUNTIME}--host-{digest}"))
                .unwrap()
                .expect("matching run-use lease was issued");
            assert_eq!(lease.fields.get("leases"), Some(&JsonValue::Array(vec![])));
            close(&mut services);
            eprintln!(
                "bubblewrap outcome={outcome} launch={} rpc={} reply=settled lease=released",
                trace[0], trace[1]["params"]
            );
        } else {
            assert_eq!(
                output.status.code(),
                Some(1),
                "unrecorded session: {stdout}"
            );
            assert!(
                stdout.is_empty(),
                "unrecorded run printed a session outcome: {stdout}"
            );
            assert!(
                stderr.contains("project_not_found"),
                "unrecorded run must compose past backend selection: {stderr}"
            );
            assert!(
                !stderr.contains("runtime_unsupported"),
                "unrecorded run must not fail backend selection: {stderr}"
            );
            eprintln!("unrecorded code=1 {}", stderr.trim());
            assert!(
                !workspace.join(TRACE).exists(),
                "unrecorded run started the RPC fixture"
            );
        }
    }
}

fn run_child(root: &Path, words: Vec<String>, timeout_secs: u64) -> Output {
    run_child_at(root, root, words, timeout_secs)
}

/// The command with `home` as the person's home folder.
fn run_child_at(root: &Path, home: &Path, words: Vec<String>, timeout_secs: u64) -> Output {
    use std::time::Duration;
    use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};
    let outcome = run_bounded(BoundedSpec {
        program: env!("CARGO_BIN_EXE_wefton").into(),
        args: words,
        env: [
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("HOME".into(), home.to_string_lossy().into_owned()),
        ]
        .into(),
        cwd: root.into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(timeout_secs),
        cleanup: Duration::from_secs(5),
        max_output: 65536,
        stdout_cap: 65536,
        stderr_cap: 65536,
        appcontainer_sid: None,
    });
    assert!(
        !outcome.timed_out && outcome.cleanup == BoundedCleanup::VerifiedDead,
        "{outcome:?}"
    );
    Output {
        status: outcome.exit.expect("child process exit"),
        stdout: outcome.stdout,
        stderr: outcome.stderr,
    }
}

fn runner_words(root: &Path) -> Vec<String> {
    [
        "runner",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--data-dir",
        root.to_str().unwrap(),
    ]
    .map(str::to_owned)
    .into()
}

#[test]
fn status_after_restart_summarizes_waiting_tasks_and_how_to_start_runner() {
    // No sandbox starts here, so any program stands in for bubblewrap.
    let bwrap = fs::canonicalize("/bin/false").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    for (id, task_state) in [
        ("task_a", "PENDING"),
        ("task_b", "ASSIGNED"),
        ("task_done", "DONE"),
    ] {
        put(
            project,
            "tasks",
            id,
            [("projectId", text(PROJECT)), ("state", text(task_state))],
        );
    }
    put(
        project,
        "runner-control",
        PROJECT,
        [
            ("holder_pid", number(u64::from(u32::MAX))),
            ("holder_started_ms", number(1)),
            ("wanted", text("run")),
        ],
    );
    close(&mut services);
    let words = ["status", "--human", "--data-dir", root.to_str().unwrap()]
        .map(str::to_owned)
        .into();
    let status = run_child(&root, words, 10);
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let output = String::from_utf8(status.stdout).unwrap();
    assert!(
        output.lines().any(|line| line.contains("2 tasks waiting")
            && line.contains("runner not running")
            && line.contains(&format!("wefton runner start --project {PROJECT}"))
            && line.contains("執行器未執行")),
        "{output}"
    );
}

#[test]
fn status_says_nothing_about_the_runner_when_no_task_waits() {
    // No sandbox starts here, so any program stands in for bubblewrap.
    let bwrap = fs::canonicalize("/bin/false").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    put(
        project,
        "tasks",
        "task_done",
        [("projectId", text(PROJECT)), ("state", text("DONE"))],
    );
    put(
        project,
        "runner-control",
        PROJECT,
        [
            ("holder_pid", number(u64::from(u32::MAX))),
            ("holder_started_ms", number(1)),
            ("wanted", text("stopped")),
        ],
    );
    close(&mut services);
    let words = ["status", "--human", "--data-dir", root.to_str().unwrap()]
        .map(str::to_owned)
        .into();
    let status = run_child(&root, words, 10);
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let output = String::from_utf8(status.stdout).unwrap();
    assert!(!output.contains("runner not running"), "{output}");
}

#[test]
fn real_iso_session_run_holds_the_install_lock() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    // On disk, never /tmp: a session run prepares build folders, `prepare`
    // refuses tmpfs, and /tmp is tmpfs on some hosts.
    let mut base = std::env::current_exe().expect("test executable path");
    base.pop();
    if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
        base.pop();
        base.pop();
    }
    let root = base.join(format!("wefton-session-lock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    let digest = seed(&root, &workspace, &bwrap, true);
    // Hold the turn after answering turn/start until the lock has been probed.
    let binary = root.join("runtimes/codex/bin/codex");
    let script = fs::read_to_string(&binary).unwrap();
    let marker = "    if \"id\" in request:\n        send({\"jsonrpc\": \"2.0\", \"id\": request[\"id\"], \"result\": result})\n";
    assert!(script.contains(marker), "fixture marker moved");
    let held = script.replacen(
        marker,
        &format!(
            "{marker}    if method == \"turn/start\":\n        end = time.monotonic() + 120\n        while os.path.exists(\"/work/hold-the-install\"):\n            if time.monotonic() >= end:\n                raise TimeoutError('install lock was not probed')\n            time.sleep(0.05)\n"
        ),
        1,
    );
    wefton_testkit::exec_fixture::write_executable(&binary, held.as_bytes(), 0o700).unwrap();
    let new_digest = digest_bytes(held.as_bytes());
    for file in ["runtimes/registry.json", "runtimes/local-admissions.json"] {
        let path = root.join(file);
        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains(&digest), "admission for {file} moved");
        fs::write(&path, contents.replace(&digest, &new_digest)).unwrap();
    }
    fs::write(workspace.join("hold-the-install"), "").unwrap();
    fs::write(workspace.join("record-turns"), "").unwrap();

    let stdout_log = root.join("session-stdout.log");
    let stderr_log = root.join("session-stderr.log");
    let child = crate::harness::ext::wefton_command()
        .args([
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            AGENT,
            "--actor",
            "human:test",
            "--data-dir",
        ])
        .arg(&root)
        .args(["--run-id", "fixture-run-lock"])
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &root)
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout_log).unwrap())
        .stderr(fs::File::create(&stderr_log).unwrap())
        .spawn()
        .expect("session run starts");
    assert!(child.id() > 1, "checked before any wait");
    // A panicking test still ends its own child, whose id is checked.
    let mut child = wefton_process::test_guard::ChildGuard::wrap(child);
    // The 100 ms finish poll below races the orphan reaper's age gate: the
    // note keeps the reaper from collecting the exited child first.
    let _noted = wefton_testkit::testproc::NotedSpawn::note_pid(child.id());
    let key = wefton_host_state::run_locks::run_key(RUNTIME, &format!("host-{new_digest}"));
    // The turn starts: its request is on the trace while it sleeps.
    let trace = workspace.join(TRACE);
    let start = Instant::now();
    loop {
        let seen = fs::read_to_string(&trace)
            .map(|trace| trace.contains("\"method\": \"turn/start\""))
            .unwrap_or(false);
        if seen && wefton_host_state::run_locks::take_exclusive(&root, &key).is_err() {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(90),
            "the turn never held its install"
        );
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "session run ended before the turn held anything"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // A switch during the turn is busy.
    assert!(matches!(
        wefton_host_state::run_locks::take_exclusive(&root, &key),
        Err(wefton_host_state::run_locks::TakeError::Busy)
    ));
    fs::remove_file(workspace.join("hold-the-install")).unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "session run never ended"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        status.success(),
        "stdout: {}; stderr: {}",
        fs::read_to_string(&stdout_log).unwrap_or_default(),
        fs::read_to_string(&stderr_log).unwrap_or_default()
    );
    // The turn ends: free at once, without a wait or a sweep. A short
    // poll, not a bare assert: a neighbor's sandbox may hold a transient
    // copy for seconds, while a leak of our own would hold it forever.
    let start = Instant::now();
    while wefton_host_state::run_locks::take_exclusive(&root, &key).is_err() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the turn ends: free at once"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    wefton_host_state::run_locks::take_exclusive(&root, &key)
        .expect("the switch goes through at once");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn real_iso_scripted_runtime_recovers_from_overload_before_the_turn_is_sent() {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    fs::write(workspace.join("start-overload"), "").unwrap();
    let output = run(&root, None);
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let trace = fs::read_to_string(workspace.join(TRACE)).unwrap();
    assert_eq!(
        trace.matches("\"method\": \"turn/start\"").count(),
        1,
        "{trace}"
    );
}

// The assertions test the sign-in result, with a separate outer deadline for
// the installed process and its real CLI dependencies to finish under load.
const SIGN_IN_COMMAND_DEADLINE_SECS: u64 = 120;

fn command_json(root: &Path, words: &[&str]) -> Value {
    let mut words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    words.extend(["--data-dir".into(), root.to_str().unwrap().into()]);
    let output = run_child(root, words, SIGN_IN_COMMAND_DEADLINE_SECS);
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&text).unwrap_or_else(
        |_| json!({"text": text, "stderr": String::from_utf8_lossy(&output.stderr)}),
    )
}

/// A sandbox program that fails the way bubblewrap does when it cannot start.
fn broken_bubblewrap(root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join("broken-bwrap");
    fs::write(
        &path,
        "#!/bin/sh\necho 'bwrap: Creating new namespace failed' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn status_and_doctor_say_when_the_sign_in_could_not_be_checked() {
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &broken_bubblewrap(&root), true);
    {
        let logins = root.join("logins");
        let codex = logins.join("openai.codex");
        fs::create_dir_all(&codex).unwrap();
        fs::set_permissions(&logins, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();
        let auth = codex.join("auth.json");
        fs::write(
            &auth,
            b"{\"tokens\":{\"access_token\":\"at-1\",\"refresh_token\":\"rt-1\"}}",
        )
        .unwrap();
        fs::set_permissions(&auth, fs::Permissions::from_mode(0o600)).unwrap();
    }

    let report = command_json(&root, &["status"]);
    let row = &report["signInUnchecked"][0];
    assert_eq!(row["reason"], "sandbox_unavailable", "{report}");
    assert_eq!(row["next"], "wefton doctor", "{report}");
    assert_eq!(
        row["message"],
        "sign-in of codex: could not be checked: the sandbox could not start. Next: wefton doctor"
    );
    assert_eq!(
        row["message_zh_tw"],
        "codex 的登入：無法檢查：沙箱無法啟動。下一步：wefton doctor"
    );
    assert!(report.get("signInWaiting").is_none(), "{report}");

    let human = command_json(&root, &["status", "--human"]);
    let text = human["text"].as_str().unwrap();
    assert!(
        text.contains("sign-in of codex: could not be checked: the sandbox could not start")
            && text.contains("codex 的登入：無法檢查：沙箱無法啟動")
            && !text.contains("Sign-in required"),
        "{human}"
    );

    let doctor = command_json(&root, &["doctor", "--no-canary"]);
    assert!(
        doctor.to_string().contains(r#""state":"not_checked""#)
            && doctor.to_string().contains("sandbox_unavailable"),
        "{doctor}"
    );

    // The wait is not an expired sign-in, and it says the check could not run.
    let pass = run_child(&root, runner_words(&root), SIGN_IN_COMMAND_DEADLINE_SECS);
    let runner = command_json(
        &root,
        &[
            "runner",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ],
    );
    let text = runner.to_string();
    assert!(
        text.contains("sign-in of codex: could not be checked")
            && !text.contains("sign_in_required"),
        "{runner}; pass: {} {}",
        String::from_utf8_lossy(&pass.stdout),
        String::from_utf8_lossy(&pass.stderr)
    );
}

#[test]
fn status_names_a_missing_sign_in_file_and_a_missing_program() {
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &broken_bubblewrap(&root), true);

    fs::remove_file(root.join("logins/openai.codex/auth.json")).unwrap();
    // Missing file in `<data_dir>/logins/openai.codex/` is
    // `NotLoggedIn` (signInWaiting), while bad rights (`0644`) is
    // `sign_in_file_unavailable` (signInUnchecked).
    let missing = command_json(&root, &["status"]);
    assert!(
        missing["signInWaiting"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "missing sign-in file reports signInWaiting: {missing}"
    );
    let codex_dir = root.join("logins/openai.codex");
    fs::create_dir_all(&codex_dir).unwrap();
    fs::set_permissions(&codex_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let bad_auth = codex_dir.join("auth.json");
    fs::write(&bad_auth, b"{}").unwrap();
    fs::set_permissions(&bad_auth, fs::Permissions::from_mode(0o644)).unwrap();
    let report = command_json(&root, &["status"]);
    assert_eq!(
        report["signInUnchecked"][0]["reason"], "sign_in_file_unavailable",
        "{report}"
    );

    let registry: Value =
        serde_json::from_slice(&fs::read(root.join("runtimes/registry.json")).unwrap()).unwrap();
    fs::remove_file(registry["runtimes"][0]["path"].as_str().unwrap()).unwrap();
    // A removed program fails admission, and status fails closed on an
    // admitted runtime whose binary is gone: it names the refusal instead
    // of a sign-in row.
    let words = vec![
        "status".to_owned(),
        "--data-dir".into(),
        root.to_str().unwrap().into(),
    ];
    let status = run_child(&root, words, SIGN_IN_COMMAND_DEADLINE_SECS);
    assert!(
        !status.status.success(),
        "status runs with a missing program"
    );
    let stderr = String::from_utf8_lossy(&status.stderr);
    assert!(
        stderr.contains("runtime_binary_changed"),
        "status names the admission refusal: {stderr}"
    );
    // Doctor still reports the check itself: the program is missing.
    let doctor = command_json(&root, &["doctor", "--no-canary"]);
    let text = doctor.to_string();
    assert!(
        text.contains(r#""reason":"program_missing""#)
            && text.contains("wefton setup --runtime openai.codex"),
        "doctor names the missing program: {text}"
    );
}

// The sign-in check starts a real bubblewrap, so this runs with the other real-sandbox tests.
#[test]
fn real_iso_status_and_dispatch_hold_expired_scripted_runtime() {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    fs::write(
        root.join("logins/openai.codex/auth.json"),
        r#"{"expired":true}"#,
    )
    .unwrap();
    let words = ["status", "--data-dir", root.to_str().unwrap()]
        .map(str::to_owned)
        .into();
    let status = run_child(&root, words, 10);
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let report: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(
        report["signInWaiting"][0]["command"],
        "wefton login codex",
        "{report}; stderr: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let run = run(&root, None);
    assert!(
        !run.status.success(),
        "expired login launched: {}",
        String::from_utf8_lossy(&run.stdout)
    );
    assert!(
        format!(
            "{}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        )
        .contains("wefton login codex"),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(!workspace.join(TRACE).exists());
    // The refused start says so to the programs that keep an answer.
    let mut services = compose(&root);
    let noted = services
        .state_inputs()
        .unwrap()
        .state
        .store()
        .get("sign-in-refused", RUNTIME)
        .unwrap();
    assert!(noted.is_some());
    close(&mut services);
}

/// A researcher with one queued request.
fn queue_researcher_message(root: &std::path::Path) {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    project.delete("messages", MESSAGE, None).unwrap();
    put(
        project,
        "agents",
        RESEARCHER,
        [
            ("projectId", text(PROJECT)),
            ("name", text("researcher")),
            ("runtimePluginId", text(RUNTIME)),
            ("role", text("researcher")),
            ("status", text("IDLE")),
            ("worktree", JsonValue::Null),
            ("modelId", text(MODEL)),
            ("effort", text("high")),
        ],
    );
    put(
        project,
        "messages",
        RESEARCHER_MESSAGE,
        [
            ("schema_version", text("1")),
            ("message_id", text(RESEARCHER_MESSAGE)),
            ("project_id", text(PROJECT)),
            ("from", text("human:test")),
            ("to", text(RESEARCHER)),
            ("type", text("INFO")),
            ("body", object([("text", text("run the fixture turn"))])),
            ("idempotency_key", text("fixture-request-researcher")),
            ("thread_id", JsonValue::Null),
            ("correlation_id", JsonValue::Null),
            ("priority", text("normal")),
            ("response_required", JsonValue::Bool(false)),
            ("contextPolicy", JsonValue::Null),
            ("seq", number(2)),
            ("delivery_state", text("QUEUED")),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("outcome", JsonValue::Null),
        ],
    );
    close(&mut services);
}

#[test]
fn real_iso_researcher_wake_runs_read_only_without_worktree() {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    queue_researcher_message(&root);
    fs::write(workspace.join("probe-read-only"), b"").unwrap();
    let output = run_child(&root, runner_words(&root), 60);
    assert!(
        output.status.success(),
        "researcher runner wake failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !workspace.join("write-probe").exists(),
        "researcher wrote to its workspace"
    );
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    let settlements = project.list("reply-settlements", &|_| true).unwrap();
    assert_eq!(
        settlements.len(),
        1,
        "researcher turn must settle exactly once"
    );
    let Some(JsonValue::String(reply)) = settlements[0].fields.get("reply") else {
        panic!("settled reply text missing");
    };
    assert!(
        reply.contains("WRITE_PROBE_DENIED:EROFS cwd=/work"),
        "researcher turn did not prove a read-only workspace: {reply}"
    );
    assert_eq!(
        settlements[0].fields.get("settled"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        settlements[0].fields.get("addressed_message_ids"),
        Some(&JsonValue::Array(vec![JsonValue::String(
            RESEARCHER_MESSAGE.into()
        )]))
    );
    let agent = project
        .get("agents", RESEARCHER)
        .unwrap()
        .expect("researcher row survives its turn");
    assert_eq!(
        agent.fields.get("worktree"),
        Some(&JsonValue::Null),
        "researcher must keep no worktree after its turn"
    );
    close(&mut services);
}

#[test]
fn real_iso_leader_wake_refused_identity_only() {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    // The leader's message is earlier, so the old runner tried it first and
    // recorded the refusal as a failure. The worker's later message must
    // still start in the same round instead of losing the start slot.
    project.delete("messages", MESSAGE, None).unwrap();
    put(
        project,
        "agents",
        LEADER,
        [
            ("projectId", text(PROJECT)),
            ("name", text("leader")),
            ("runtimePluginId", text(RUNTIME)),
            ("role", text("leader")),
            ("status", text("IDLE")),
            ("worktree", JsonValue::Null),
            ("modelId", text(MODEL)),
            ("effort", text("high")),
        ],
    );
    put(
        project,
        "messages",
        LEADER_MESSAGE,
        [
            ("schema_version", text("1")),
            ("message_id", text(LEADER_MESSAGE)),
            ("project_id", text(PROJECT)),
            ("from", text("human:test")),
            ("to", text(LEADER)),
            ("type", text("INFO")),
            ("body", object([("text", text("run the fixture turn"))])),
            ("idempotency_key", text("fixture-request-leader")),
            ("thread_id", JsonValue::Null),
            ("correlation_id", JsonValue::Null),
            ("priority", text("normal")),
            ("response_required", JsonValue::Bool(false)),
            ("contextPolicy", JsonValue::Null),
            ("seq", number(1)),
            ("delivery_state", text("QUEUED")),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("outcome", JsonValue::Null),
        ],
    );
    put(
        project,
        "messages",
        MESSAGE,
        [
            ("schema_version", text("1")),
            ("message_id", text(MESSAGE)),
            ("project_id", text(PROJECT)),
            ("from", text("human:test")),
            ("to", text(AGENT)),
            ("type", text("INFO")),
            ("body", object([("text", text("run the fixture turn"))])),
            ("idempotency_key", text("fixture-request")),
            ("thread_id", JsonValue::Null),
            ("correlation_id", JsonValue::Null),
            ("priority", text("normal")),
            ("response_required", JsonValue::Bool(false)),
            ("contextPolicy", JsonValue::Null),
            ("seq", number(2)),
            ("delivery_state", text("QUEUED")),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("outcome", JsonValue::Null),
        ],
    );
    // A wake failure recorded by an older runner for the same message.
    put(
        project,
        "runner-wake-failures",
        LEADER_MESSAGE,
        [("count", number(1))],
    );
    close(&mut services);
    let output = run_child(&root, runner_words(&root), 60);
    assert!(
        output.status.success(),
        "runner skips the leader wake: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    let runs = project
        .list("runs", &|row| {
            row.fields.get("agentId") == Some(&text(LEADER))
        })
        .unwrap();
    assert!(
        runs.is_empty(),
        "runner must make no launch attempt for the leader"
    );
    assert!(
        project
            .get("runner-wake-failures", LEADER_MESSAGE)
            .unwrap()
            .is_none(),
        "the stale leader wake failure is cleared on upgrade"
    );
    let leader_message = project
        .get("messages", LEADER_MESSAGE)
        .unwrap()
        .expect("leader message survives the round");
    assert_eq!(
        leader_message.fields.get("delivery_state"),
        Some(&text("QUEUED")),
        "leader mail stays queued, never failed"
    );
    assert!(
        project
            .get("runner-waiting", &format!("{PROJECT}:{LEADER}"))
            .unwrap()
            .is_none(),
        "leader mail is not waiting work"
    );
    if let Some(inbox) = project.get("leader-inbox", PROJECT).unwrap() {
        let payload = match inbox.fields.get("payload") {
            Some(JsonValue::String(payload)) => payload.clone(),
            other => panic!("inbox row carries a payload: {other:?}"),
        };
        let payload: Value = serde_json::from_str(&payload).unwrap();
        let pending = payload["pending"].as_array().unwrap();
        assert!(
            pending
                .iter()
                .all(|notice| notice["kind"] != "leader_identity_only"),
            "no placeholder notice for leader mail: {pending:?}"
        );
    }
    let settlements = project.list("reply-settlements", &|_| true).unwrap();
    assert_eq!(
        settlements.len(),
        1,
        "the worker with the later message starts in the same round"
    );
    assert_eq!(
        settlements[0].fields.get("addressed_message_ids"),
        Some(&JsonValue::Array(vec![JsonValue::String(MESSAGE.into())])),
        "the settled turn answered the worker message"
    );
    let agent = project
        .get("agents", LEADER)
        .unwrap()
        .expect("leader row survives its wake");
    assert_eq!(
        agent.fields.get("worktree"),
        Some(&JsonValue::Null),
        "leader must keep no worktree"
    );
    close(&mut services);
    // The runner's own wake argv for a leader carries no --write flag, so run
    // the same child directly to pin where the wake stops.
    let direct = run_child(
        &root,
        [
            "session",
            "run",
            "--once",
            "--agent",
            LEADER,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--data-dir",
            root.to_str().unwrap(),
            "--run-id",
            "leader-direct",
        ]
        .map(str::to_owned)
        .into(),
        60,
    );
    assert!(
        !direct.status.success(),
        "leader turn must stay refused by product design"
    );
    let stderr = String::from_utf8_lossy(&direct.stderr);
    assert!(
        stderr.contains("leader_identity_only"),
        "leader wake must pass workdir selection and stop at the identity-only gate: {stderr}"
    );
}

#[test]
fn leader_wait_status_reports_identity_only_wait() {
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    // Minimal project seed: a leader with one queued message and no worker,
    // so the runner round below spawns nothing and needs no sandbox.
    let mut services = compose(&root);
    wefton::n01_commands::imp::ensure_bootstrap_directories(&services, None).unwrap();
    let state = &services.state_inputs().unwrap().state;
    let disk_limits = object([
        ("disk_floor_gb", JsonValue::Number(JsonNumber::Float(1e-9))),
        ("disk_warn_gb", JsonValue::Number(JsonNumber::Float(2e-9))),
        (
            "disk_floor_percent",
            JsonValue::Number(JsonNumber::Float(1e-12)),
        ),
        (
            "disk_warn_percent",
            JsonValue::Number(JsonNumber::Float(2e-12)),
        ),
    ]);
    let sandbox = object([
        ("runtime", text("bubblewrap")),
        ("executable", text("/usr/bin/bwrap")),
        ("image", text("name:tag")),
        ("network", text("none")),
    ]);
    put(
        state.store(),
        "projects",
        PROJECT,
        [
            ("name", text("project")),
            ("repo", text(workspace.to_str().unwrap())),
            ("policyRevision", number(1)),
            (
                "policy",
                object([
                    ("sandbox", sandbox),
                    ("limits", object([("retention", disk_limits)])),
                ]),
            ),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    put(
        state.store(),
        "effect-authorization",
        "current",
        [
            ("authorizationRevision", number(1)),
            ("roleGrants", object([])),
        ],
    );
    let catalog = JsonValue::Array(vec![object([
        ("model", text(MODEL)),
        ("cli", text(RUNTIME)),
        ("cliId", text(MODEL)),
        ("efforts", JsonValue::Array(vec![text("high")])),
    ])]);
    put(
        state.store(),
        "model-policy",
        "policy",
        [("catalog", catalog)],
    );
    let project = state.project_store(PROJECT).unwrap();
    put(
        project,
        "agents",
        LEADER,
        [
            ("projectId", text(PROJECT)),
            ("name", text("leader")),
            ("runtimePluginId", text(RUNTIME)),
            ("role", text("leader")),
            ("status", text("IDLE")),
            ("worktree", JsonValue::Null),
            ("modelId", text(MODEL)),
            ("effort", text("high")),
        ],
    );
    put(
        project,
        "messages",
        LEADER_MESSAGE,
        [
            ("schema_version", text("1")),
            ("message_id", text(LEADER_MESSAGE)),
            ("project_id", text(PROJECT)),
            ("from", text("human:test")),
            ("to", text(LEADER)),
            ("type", text("INFO")),
            ("body", object([("text", text("run the fixture turn"))])),
            ("idempotency_key", text("fixture-request-leader")),
            ("thread_id", JsonValue::Null),
            ("correlation_id", JsonValue::Null),
            ("priority", text("normal")),
            ("response_required", JsonValue::Bool(false)),
            ("contextPolicy", JsonValue::Null),
            ("seq", number(1)),
            ("delivery_state", text("QUEUED")),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("outcome", JsonValue::Null),
        ],
    );
    close(&mut services);
    let output = run_child(&root, runner_words(&root), 60);
    assert!(
        output.status.success(),
        "runner round skips the leader wake: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data_dir = root.to_str().unwrap().to_owned();
    let output = run_child(
        &root,
        vec![
            "status".to_owned(),
            "--data-dir".to_owned(),
            data_dir.clone(),
        ],
        60,
    );
    assert!(
        output.status.success(),
        "status succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value =
        serde_json::from_str(&String::from_utf8_lossy(&output.stdout)).expect("status prints JSON");
    let waits = value["leaderWaiting"]
        .as_array()
        .unwrap_or_else(|| panic!("status reports the wait: {value}"));
    assert_eq!(
        waits.len(),
        0,
        "leader mail is not waiting work in status: {waits:?}"
    );
    let output = run_child(
        &root,
        vec![
            "status".to_owned(),
            "--human".to_owned(),
            "--data-dir".to_owned(),
            data_dir.clone(),
        ],
        60,
    );
    assert!(
        output.status.success(),
        "human status succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        !text.contains("leader_identity_only"),
        "human status shows no placeholder: {text}"
    );
}

#[test]
fn real_iso_linux_worker_cannot_read_host_data_root() {
    worker_data_root_case(false, None);
    let rv_home_dir = tempfile::tempdir_in("/var/tmp").unwrap();
    let rv_home = rv_home_dir.path().canonicalize().unwrap();
    worker_data_root_case(true, Some(&rv_home));
}

fn worker_data_root_case(data_inside_workspace: bool, rv_home: Option<&Path>) {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").expect("native bubblewrap is required");
    let data = tempfile::tempdir_in("/var/tmp").unwrap();
    let base = data.path().canonicalize().unwrap();
    let (root, workspace) = if data_inside_workspace {
        (base.join("fixture-data"), base)
    } else {
        (base.clone(), base.join("repo"))
    };
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    let branch = format!("wefton/{}/worker", &PROJECT[..16]);
    local_git(&workspace, &["init", "-q", "--initial-branch", &branch]);
    fs::write(
        workspace.join(".gitignore"),
        format!("{TRACE}\nprobe-data-root\nfixture-data/\n"),
    )
    .unwrap();
    local_git(&workspace, &["add", ".gitignore"]);
    local_git(
        &workspace,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "base",
        ],
    );
    let tip = local_git(&workspace, &["rev-parse", "HEAD"]);
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", AGENT, None, &mut |row| {
            row.fields.insert(
                "modelSelection".into(),
                object([("model", text("explicit")), ("effort", text("explicit"))]),
            );
            row.fields
                .insert("createdAt".into(), text("2026-01-01T00:00:00.000Z"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let mut other_fields = state
        .store()
        .get("projects", PROJECT)
        .unwrap()
        .unwrap()
        .fields;
    other_fields.insert("name".into(), text("other-project"));
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: D05_OTHER_PROJECT.into(),
                fields: other_fields,
            },
        )
        .unwrap();
    for (project, task, agent) in [
        (PROJECT, D05_TASK, AGENT),
        (
            PROJECT,
            D05_UNASSIGNED,
            "agent_22222222222222222222222222222222",
        ),
        (D05_OTHER_PROJECT, D05_OTHER_TASK, AGENT),
    ] {
        put(
            state.project_store(project).unwrap(),
            "tasks",
            task,
            [
                ("projectId", text(project)),
                ("assignee", text(agent)),
                ("state", text("ASSIGNED")),
                ("description", text("D05 task fixture")),
            ],
        );
    }
    close(&mut services);
    fs::write(
        root.join("projects")
            .join(D05_OTHER_PROJECT)
            .join("private"),
        b"fixture",
    )
    .unwrap();
    fs::create_dir_all(root.join("sandbox")).unwrap();
    if !root.join("sandbox/authority.json").exists() {
        fs::write(root.join("sandbox/authority.json"), b"fixture").unwrap();
    }
    for path in ["wefton.db", "sandbox/authority.json", "sandbox.json"] {
        assert!(fs::metadata(root.join(path)).unwrap().len() > 0, "{path}");
    }
    fs::write(
        workspace.join("probe-data-root"),
        json!({
            "root": root,
            "key_calls": crate::harness::keyring_guard::key_calls(),
            "workspace_alias": data_inside_workspace.then_some("/work/fixture-data"),
            "other_project": D05_OTHER_PROJECT,
            "task": D05_TASK,
            "other_task": D05_OTHER_TASK,
            "unassigned": D05_UNASSIGNED,
            "summary": format!("COMPLETE tip={tip}"),
        })
        .to_string(),
    )
    .unwrap();
    let output = run(&root, rv_home);
    let trace = fs::read_to_string(workspace.join(TRACE)).unwrap_or_default();
    if data_inside_workspace {
        // The workspace contains the private vendor holder. The sandbox
        // refuses this layout before it can give the worker any access.
        let refusal = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{output:?}");
        assert!(refusal.contains("linux_login_work_overlap"), "{refusal}");
        assert!(trace.is_empty(), "the refused worker ran: {trace}");
        return;
    }
    assert!(
        trace.contains(r#""data-root-denied": true"#),
        "worker could not verify data isolation: {trace} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        trace.contains(r#""keys": "KEYS refused""#),
        "the kernel's keys are closed to an agent: {trace}"
    );
    assert!(
        trace.contains(r#""worker-cli": true"#),
        "worker could not use scoped task commands: {trace} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "worker session failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    for (project, task, expected) in [
        (PROJECT, D05_TASK, "REPORTED"),
        (PROJECT, D05_UNASSIGNED, "ASSIGNED"),
        (D05_OTHER_PROJECT, D05_OTHER_TASK, "ASSIGNED"),
    ] {
        let row = state
            .project_store(project)
            .unwrap()
            .get("tasks", task)
            .unwrap()
            .unwrap();
        assert_eq!(row.fields.get("state"), Some(&text(expected)), "{row:?}");
        if task == D05_TASK {
            assert_eq!(row.fields.get("reportRevision"), Some(&number(1)));
            assert_eq!(
                wefton_messages::task_lifecycle::loopguard::read(&row.fields).hops_used,
                1
            );
        }
    }
    let notices = state
        .project_store(PROJECT)
        .unwrap()
        .list("messages", &|row| {
            format!("{:?}", row.fields.get("body")).contains("report_not_registered")
        })
        .unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    close(&mut services);
}

fn local_git(path: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(path)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

#[test]
fn real_iso_linux_allocated_worker_git_is_private_and_fetchable() {
    use wefton_feature_ports::agents::{AgentService, SpawnRequest};

    let bwrap = fs::canonicalize("/usr/bin/bwrap").expect("native bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    local_git(&repo, &["init", "-q", "--initial-branch=main"]);
    fs::write(repo.join("tracked"), "base\n").unwrap();
    local_git(&repo, &["add", "tracked"]);
    local_git(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "base",
        ],
    );
    let base = local_git(&repo, &["rev-parse", "HEAD"]);
    seed(&root, &repo, &bwrap, true);
    let mut services = compose(&root);
    let agent = services
        .handles()
        .spawn_agent(&SpawnRequest {
            project_id: PROJECT.into(),
            role: "worker".into(),
            actor: "human:test".into(),
            runtime: Some(RUNTIME.into()),
            parent: None,
            model: Some(MODEL.into()),
            effort: Some("high".into()),
            worktree: None,
            worktree_of: None,
            refs: vec![],
            options: vec![],
            no_create_worktree: false,
            purpose: None,
            name: Some("git-worker".into()),
            task_class: None,
        })
        .unwrap();
    let JsonValue::Object(agent) = agent else {
        panic!("spawned agent must be returned as an object");
    };
    let JsonValue::String(id) = &agent["id"] else {
        panic!("spawned agent must have an id");
    };
    let workspace = {
        let state = &services.state_inputs().unwrap().state;
        let row = state
            .project_store(PROJECT)
            .unwrap()
            .get("agents", id)
            .unwrap()
            .expect("spawned agent row");
        let JsonValue::String(path) = row
            .fields
            .get("worktree")
            .cloned()
            .unwrap_or(JsonValue::Null)
        else {
            panic!("spawned agent must record a worktree");
        };
        PathBuf::from(path)
    };
    assert!(
        workspace.starts_with(root.join("worktrees").join(PROJECT)),
        "worker worktree {} is under worktrees/{PROJECT}",
        workspace.display()
    );
    let branch = local_git(&workspace, &["symbolic-ref", "HEAD"]);
    assert_eq!(local_git(&workspace, &["rev-parse", "HEAD"]), base);
    fs::write(
        workspace.join("git-space-probe"),
        repo.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    let state = &services.state_inputs().unwrap().state;
    state
        .project_store(PROJECT)
        .unwrap()
        .update("messages", MESSAGE, None, &mut |row| {
            row.fields.insert("to".into(), text(id));
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);

    let output = run_agent(&root, id, Some("worker-git"), None);
    assert!(
        output.status.success(),
        "worker Git commands in bubblewrap failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tip = local_git(&workspace, &["rev-parse", &branch]);
    assert_ne!(base, tip, "worker must commit inside bubblewrap");
    assert_eq!(local_git(&workspace, &["rev-parse", "HEAD^"]), base);
    assert_eq!(local_git(&repo, &["rev-parse", "HEAD"]), base);
    for name in ["refs/d31-probe", "objects/d31-probe"] {
        assert!(!repo.join(".git").join(name).exists());
    }
    let refspec = format!("{branch}:{branch}");
    local_git(
        &repo,
        &["fetch", "--", workspace.to_str().unwrap(), &refspec],
    );
    assert_eq!(local_git(&repo, &["rev-parse", &branch]), tip);
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
#[test]
fn stall_zero_real_unbound_review_preserves_the_unrelated_message() {
    use wefton_state_ports::stall_zero::DISPATCHES;
    let bwrap = fs::canonicalize("/usr/bin/bwrap").expect("native bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let state = services.state_inputs().unwrap().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    store
        .update("agents", AGENT, None, &mut |row| {
            row.fields.insert("role".into(), text("reviewer"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    for run_id in [Some("fixture-run"), None] {
        let output = run_with_id(&root, run_id, None);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains("review_run_request_required"),
            "{stderr}"
        );
        assert_eq!(
            store
                .get("messages", MESSAGE)
                .unwrap()
                .unwrap()
                .fields
                .get("delivery_state"),
            Some(&text("QUEUED"))
        );
        assert!(store.list(DISPATCHES, &|_| true).unwrap().is_empty());
        assert!(
            !workspace.join(TRACE).exists(),
            "unbound review must not start a runtime"
        );
    }
    close(&mut services);
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
#[test]
fn stall_zero_real_direct_turn_watchdog_fences_without_verified_progress() {
    real_stall_scenario(StallEntry::Direct);
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
#[test]
fn stall_zero_real_runner_wake_watchdog_fences_without_verified_progress() {
    real_stall_scenario(StallEntry::Runner);
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
#[test]
fn stall_zero_real_watchdog_survives_watcher_process_death() {
    real_stall_scenario(StallEntry::WatcherKilled);
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
#[test]
fn stall_zero_real_watchdog_survives_a_frozen_daemon() {
    real_stall_scenario(StallEntry::DaemonPaused);
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
#[test]
fn stall_zero_real_poll_hop_watchdog_fences_without_verified_progress() {
    real_stall_scenario(StallEntry::Poll);
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
#[test]
fn stall_zero_real_pinned_poll_hop_watchdog_fences_without_verified_progress() {
    real_stall_scenario(StallEntry::PinnedPoll);
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
#[test]
fn stall_zero_real_verified_progress_resets_the_stall_clock() {
    real_stall_scenario(StallEntry::Progress);
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum StallEntry {
    Direct,
    Runner,
    WatcherKilled,
    DaemonPaused,
    Poll,
    PinnedPoll,
    Progress,
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
fn real_stall_scenario(entry: StallEntry) {
    use std::os::unix::fs::MetadataExt;
    use std::sync::mpsc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use wefton_contracts::stall_zero::{
        DispatchPhase, EndClass, LivenessSnapshotV1, ProjectEventKind,
    };
    use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};
    use wefton_state_ports::stall_zero::{DISPATCHES, DispatchLedger};
    struct Release(PathBuf, u64, u64);
    impl Drop for Release {
        fn drop(&mut self) {
            if fs::symlink_metadata(&self.0)
                .is_ok_and(|m| m.is_file() && m.dev() == self.1 && m.ino() == self.2)
            {
                let _ = fs::remove_file(&self.0);
            }
        }
    }
    struct StoppedDaemon(std::os::fd::OwnedFd, u32);
    impl Drop for StoppedDaemon {
        fn drop(&mut self) {
            let _ = rustix::process::pidfd_send_signal(&self.0, rustix::process::Signal::KILL);
        }
    }
    let bwrap = fs::canonicalize("/usr/bin/bwrap").expect("native bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let progress = entry == StallEntry::Progress;
    if progress {
        fs::write(workspace.join("emit-progress"), b"tool-start").unwrap();
    }
    let marker = workspace.join("stall-enabled");
    fs::write(&marker, b"stall").unwrap();
    let meta = fs::symlink_metadata(&marker).unwrap();
    let release = Release(marker, meta.dev(), meta.ino());
    let mut services = compose(&root);
    let state = services.state_inputs().unwrap().state.clone();
    state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert("openedBy".into(), text("human:test"));
            row.fields.insert("policyRevision".into(), number(2));
            let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                panic!("policy missing")
            };
            let Some(JsonValue::Object(limits)) = policy.get_mut("limits") else {
                panic!("limits missing")
            };
            limits.insert("session".into(), object([("stall_minutes", number(1))]));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let store = state.project_store(PROJECT).unwrap();
    let leader_workspace = workspace.clone();
    if matches!(
        entry,
        StallEntry::Runner | StallEntry::WatcherKilled | StallEntry::DaemonPaused
    ) {
        put(
            store,
            "agents",
            STALL_LEADER,
            [
                ("projectId", text(PROJECT)),
                ("name", text("leader")),
                ("runtimePluginId", text(RUNTIME)),
                ("role", text("worker")),
                ("status", text("IDLE")),
                ("worktree", text(leader_workspace.to_str().unwrap())),
                ("modelId", text(MODEL)),
                ("effort", text("high")),
            ],
        );
        put(
            store,
            "leases",
            PROJECT,
            [
                ("leaderId", text(STALL_LEADER)),
                ("epoch", number(1)),
                ("expiresAt", text("2099-01-01T00:00:00.000Z")),
            ],
        );
    }
    let ledger = DispatchLedger::new(store, PROJECT);
    let via_runner = matches!(
        entry,
        StallEntry::Runner | StallEntry::WatcherKilled | StallEntry::DaemonPaused
    );
    let via_poll = matches!(entry, StallEntry::Poll | StallEntry::PinnedPoll);
    let pinned_poll = entry == StallEntry::PinnedPoll;
    let id = if via_poll {
        const SECOND: &str = "msg_22222222222222222222222222222222";
        let mut fields = store.get("messages", MESSAGE).unwrap().unwrap().fields;
        fields.insert("message_id".into(), text(SECOND));
        fields.insert("idempotency_key".into(), text("fixture-request-second"));
        fields.insert("seq".into(), number(2));
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: SECOND.into(),
                    fields,
                },
            )
            .unwrap();
        fs::write(workspace.join("stall-after-first"), b"poll").unwrap();
        format!("legacy:{SECOND}")
    } else {
        format!("legacy:{MESSAGE}")
    };
    let (sender, receiver) = mpsc::sync_channel(1);
    let child_root = root.clone();
    let kill_daemon = matches!(entry, StallEntry::WatcherKilled | StallEntry::DaemonPaused);
    std::thread::spawn(move || {
        let result = if via_runner || via_poll {
            let mut words: Vec<String> = if kill_daemon {
                [
                    "runner",
                    "start",
                    "--daemon",
                    "--no-restart",
                    "--interval",
                    "3600",
                    "--project",
                    PROJECT,
                    "--actor",
                    "human:test",
                    "--data-dir",
                    child_root.to_str().unwrap(),
                ]
                .map(str::to_owned)
                .into()
            } else if via_runner {
                [
                    "runner",
                    "run",
                    "--once",
                    "--project",
                    PROJECT,
                    "--actor",
                    "human:test",
                    "--data-dir",
                    child_root.to_str().unwrap(),
                ]
                .map(str::to_owned)
                .into()
            } else {
                [
                    "session",
                    "run",
                    "--write",
                    "--project",
                    PROJECT,
                    "--agent",
                    AGENT,
                    "--actor",
                    "human:test",
                    "--poll-ms",
                    "10",
                    "--max-hops",
                    "2",
                    "--data-dir",
                    child_root.to_str().unwrap(),
                ]
                .map(str::to_owned)
                .into()
            };
            if pinned_poll {
                words.extend(["--run-id".to_owned(), "fixture-run".to_owned()]);
            }
            let outcome = run_bounded(BoundedSpec {
                program: env!("CARGO_BIN_EXE_wefton").into(),
                args: words,
                env: [
                    ("PATH".into(), "/usr/bin:/bin".into()),
                    ("WEFTON_RUNNER_AUTO_START".into(), "0".into()),
                    ("HOME".into(), child_root.to_string_lossy().into_owned()),
                ]
                .into(),
                cwd: child_root,
                stdin: BoundedStdin::Null,
                timeout: Duration::from_secs(120),
                cleanup: Duration::from_secs(5),
                max_output: 65536,
                stdout_cap: 65536,
                stderr_cap: 65536,
                appcontainer_sid: None,
            });
            assert!(
                !outcome.timed_out && outcome.cleanup == BoundedCleanup::VerifiedDead,
                "{outcome:?}"
            );
            Output {
                status: outcome.exit.unwrap(),
                stdout: outcome.stdout,
                stderr: outcome.stderr,
            }
        } else {
            run(&child_root, None)
        };
        let _ = sender.send(result);
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut runner_done = None;
    loop {
        if runner_done.is_none()
            && let Ok(finished) = receiver.try_recv()
        {
            assert!(
                via_runner && finished.status.success(),
                "session exited before stall: {finished:?}"
            );
            runner_done = Some(finished);
        }
        let trace = fs::read_to_string(workspace.join(TRACE)).unwrap_or_default();
        let running = ledger
            .read_liveness_snapshot(&id)
            .unwrap()
            .is_some_and(|row| {
                row.dispatch.phase == DispatchPhase::Running
                    && row.started_at.is_some()
                    && (!progress || row.last_progress.is_some())
            });
        if trace.contains("stall-ready") && trace.matches("heartbeat").count() >= 2 && running {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "production runtime never reached the stalled turn: {trace}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let wake_identity = if via_runner {
        use wefton_execution_ports::runner_host::RunnerHostPort;
        let row = store
            .get("runner-running", &format!("{PROJECT}:{AGENT}"))
            .unwrap()
            .expect("runner must retain the live worker identity");
        let Some(JsonValue::Number(JsonNumber::Unsigned(pid))) = row.fields.get("pid") else {
            panic!("runner worker PID missing")
        };
        let pid = u32::try_from(*pid).unwrap();
        let host = wefton_process::native_runner_host(None).unwrap();
        let start = host
            .process_start_identity(pid, Duration::from_millis(500))
            .unwrap()
            .expect("runner worker must be live");
        Some((host, pid, start))
    } else {
        None
    };
    let stopped_daemon = if matches!(entry, StallEntry::WatcherKilled | StallEntry::DaemonPaused) {
        use wefton_execution_ports::runner_host::RunnerHostPort;
        let (host, worker, worker_start) = wake_identity.as_ref().unwrap();
        let status = fs::read_to_string(format!("/proc/{worker}/status")).unwrap();
        let parent: i32 = status
            .lines()
            .find_map(|line| line.strip_prefix("PPid:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let pid = rustix::process::Pid::from_raw(parent).expect("valid runner PID");
        let descriptor =
            rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).unwrap();
        let parent_u32 = u32::try_from(parent).unwrap();
        let parent_start = host
            .process_start_identity(parent_u32, Duration::from_millis(500))
            .unwrap()
            .expect("runner must be live");
        let executable = fs::read_link(format!("/proc/{parent}/exe")).unwrap();
        assert_eq!(
            executable,
            fs::canonicalize(env!("CARGO_BIN_EXE_wefton")).unwrap()
        );
        let command = fs::read(format!("/proc/{parent}/cmdline")).unwrap();
        let arguments: Vec<_> = command.split(|byte| *byte == 0).collect();
        assert!(
            arguments.contains(&b"runner".as_slice())
                && arguments.contains(&b"start".as_slice())
                && arguments.contains(&b"--daemon".as_slice())
        );
        assert!(arguments.contains(&b"3600".as_slice()));
        assert!(arguments.contains(&root.to_str().unwrap().as_bytes()));
        assert_eq!(
            host.process_start_identity(parent_u32, Duration::from_millis(500))
                .unwrap(),
            Some(parent_start)
        );
        let daemon_guard = StoppedDaemon(descriptor, parent_u32);
        let signal = if entry == StallEntry::DaemonPaused {
            rustix::process::Signal::STOP
        } else {
            rustix::process::Signal::KILL
        };
        rustix::process::pidfd_send_signal(&daemon_guard.0, signal).unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let status = fs::read_to_string(format!("/proc/{parent}/status"));
            if entry == StallEntry::DaemonPaused
                && status
                    .as_ref()
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                panic!("daemon exited instead of remaining paused");
            }
            if status
                .as_ref()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                || status.as_ref().is_ok_and(|text| {
                    let expected = if entry == StallEntry::DaemonPaused {
                        'T'
                    } else {
                        'Z'
                    };
                    text.lines()
                        .any(|line| line.starts_with("State:") && line.contains(expected))
                })
            {
                break;
            }
            assert!(
                Instant::now() < until,
                "daemon did not reach the requested state"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            host.process_start_identity(*worker, Duration::from_millis(500))
                .unwrap(),
            Some(*worker_start),
            "runtime must outlive the interrupted daemon"
        );
        (entry == StallEntry::DaemonPaused).then_some(daemon_guard)
    } else {
        None
    };
    let age = |seconds: u64, age_progress: bool| {
        let now = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        store
            .update(DISPATCHES, &id, None, &mut |row| {
                let Some(JsonValue::String(payload)) = row.fields.get_mut("payload") else {
                    panic!("dispatch payload missing")
                };
                let mut snapshot: LivenessSnapshotV1 = serde_json::from_str(payload).unwrap();
                assert_eq!(snapshot.dispatch.phase, DispatchPhase::Running);
                if progress {
                    let last = snapshot
                        .last_progress
                        .as_mut()
                        .expect("verified tool start missing");
                    assert_eq!(
                        last.kind,
                        wefton_contracts::stall_zero::ProgressKind::ToolStarted
                    );
                    assert_eq!(
                        last.source_seq, 1,
                        "generic heartbeat counted as verified progress"
                    );
                    if age_progress {
                        last.observed_at = now - seconds * 1_000;
                    }
                } else {
                    assert!(
                        snapshot.last_progress.is_none(),
                        "generic heartbeat counted as verified progress"
                    );
                }
                snapshot.started_at = Some(now - seconds * 1_000);
                snapshot.lease_until = Some(now + 60_000);
                *payload = serde_json::to_string(&snapshot).unwrap();
                Ok(Some(row.clone()))
            })
            .unwrap();
    };
    let health_warning_seen = std::cell::Cell::new(false);
    let policy_warning_seen = std::cell::Cell::new(false);
    let watchdog = || {
        let output = run_bounded(BoundedSpec {
            program: env!("CARGO_BIN_EXE_wefton").into(),
            args: [
                "runner",
                "watchdog",
                "--project",
                PROJECT,
                "--actor",
                "human:test",
                "--data-dir",
                root.to_str().unwrap(),
            ]
            .map(str::to_owned)
            .into(),
            env: [
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("WEFTON_RUNNER_AUTO_START".into(), "0".into()),
                ("HOME".into(), root.to_string_lossy().into_owned()),
            ]
            .into(),
            cwd: root.clone(),
            stdin: BoundedStdin::Null,
            timeout: Duration::from_secs(10),
            cleanup: Duration::from_secs(5),
            max_output: 65536,
            stdout_cap: 65536,
            stderr_cap: 65536,
            appcontainer_sid: None,
        });
        assert_eq!(output.exit_code(), Some(0), "{output:?}");
        assert_eq!(output.cleanup, BoundedCleanup::VerifiedDead);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("runner_safety_stale") {
            assert!(stderr.contains("監督狀態需要處理"), "{stderr}");
            health_warning_seen.set(true);
        }
        if stderr.contains("policy.limits.session.stall_minutes") {
            assert!(stderr.contains("安全設定無效或超出允許範圍"), "{stderr}");
            assert!(stderr.contains("stall_policy_adjusted"), "{stderr}");
            policy_warning_seen.set(true);
        }
    };
    if entry == StallEntry::Direct {
        let set_limit = |limit| {
            state
                .store()
                .update("projects", PROJECT, None, &mut |row| {
                    let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                        panic!("policy missing")
                    };
                    let Some(JsonValue::Object(limits)) = policy.get_mut("limits") else {
                        panic!("limits missing")
                    };
                    limits.insert("session".into(), object([("stall_minutes", number(limit))]));
                    Ok(Some(row.clone()))
                })
                .unwrap();
        };
        set_limit(99);
        watchdog();
        assert!(policy_warning_seen.get(), "missing adjusted-policy warning");
        set_limit(1);
    }
    age(65, false);
    if via_poll {
        let first = ledger
            .end(&format!("legacy:{MESSAGE}"))
            .unwrap()
            .expect("first poll turn must settle");
        assert_eq!(first.evidence.class, EndClass::Done);
    }
    watchdog();
    if entry == StallEntry::Direct {
        assert!(
            health_warning_seen.get(),
            "missing degraded-supervision warning"
        );
    }
    if progress {
        assert!(
            ledger
                .read_events(0, ledger.event_head().unwrap(), "human:test", true)
                .unwrap()
                .iter()
                .all(|event| event.kind != ProjectEventKind::Stall),
            "fresh verified progress must reset the stall clock"
        );
        age(65, true);
        watchdog();
    }
    let audience = if via_runner {
        format!("agent:{STALL_LEADER}")
    } else {
        "human:test".into()
    };
    let events = ledger
        .read_events(0, ledger.event_head().unwrap(), &audience, !via_runner)
        .unwrap();
    let stall = events
        .iter()
        .find(|event| {
            event.kind == ProjectEventKind::Stall
                && event.dispatch_id.as_deref() == Some(id.as_str())
        })
        .expect("stall notice must reach the leader");
    if let Some(daemon) = &stopped_daemon {
        let status = fs::read_to_string(format!("/proc/{}/status", daemon.1)).unwrap();
        assert!(
            status
                .lines()
                .any(|line| line.starts_with("State:") && line.contains('T')),
            "daemon must remain frozen during the watchdog sweep"
        );
    }
    let leader_wake = if via_runner {
        fs::write(leader_workspace.join("expect-stall-prompt"), b"wake").unwrap();
        let (leader_sender, leader_receiver) = mpsc::sync_channel(1);
        use wefton_contracts::stall_zero::{WakeObligationV1, WakeState};
        use wefton_execution_ports::runner_host::RunnerHostPort;
        use wefton_state_ports::stall_zero::{WAKE_OBLIGATIONS, read};
        let wake: WakeObligationV1 = read(store, WAKE_OBLIGATIONS, &stall.event_id)
            .unwrap()
            .unwrap();
        assert_eq!(wake.state, WakeState::Pending);
        let leader_root = root.clone();
        std::thread::spawn(move || {
            let started = run_bounded(BoundedSpec {
                program: env!("CARGO_BIN_EXE_wefton").into(),
                args: [
                    "runner",
                    "run",
                    "--once",
                    "--project",
                    PROJECT,
                    "--actor",
                    "human:test",
                    "--data-dir",
                    leader_root.to_str().unwrap(),
                ]
                .map(str::to_owned)
                .into(),
                env: [
                    ("PATH".into(), "/usr/bin:/bin".into()),
                    ("WEFTON_RUNNER_AUTO_START".into(), "0".into()),
                    ("HOME".into(), leader_root.to_string_lossy().into_owned()),
                ]
                .into(),
                cwd: leader_root.clone(),
                stdin: BoundedStdin::Null,
                timeout: Duration::from_secs(120),
                cleanup: Duration::from_secs(5),
                max_output: 65536,
                stdout_cap: 65536,
                stderr_cap: 65536,
                appcontainer_sid: None,
            });
            let _ = leader_sender.send(started);
        });
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let wake: WakeObligationV1 = read(store, WAKE_OBLIGATIONS, &stall.event_id)
                .unwrap()
                .unwrap();
            let trace = fs::read_to_string(leader_workspace.join(TRACE)).unwrap_or_default();
            let leader_running = ledger
                .read_liveness_snapshot(&format!("wake:{}", stall.event_id))
                .unwrap()
                .is_some_and(|row| {
                    row.dispatch.phase == DispatchPhase::Running && row.started_at.is_some()
                });
            if matches!(wake.state, WakeState::Claimed { .. }) && leader_running {
                break;
            }
            assert!(
                !matches!(wake.state, WakeState::Settled) && Instant::now() < until,
                "idle leader did not execute wake: {wake:?} {trace}; dispatch={:?}; end={:?}",
                ledger
                    .read_liveness_snapshot(&format!("wake:{}", stall.event_id))
                    .unwrap(),
                ledger.end(&format!("wake:{}", stall.event_id)).unwrap()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let row = store
            .get("runner-running", &format!("{PROJECT}:{STALL_LEADER}"))
            .unwrap()
            .expect("leader wake PID missing");
        let Some(JsonValue::Number(JsonNumber::Unsigned(pid))) = row.fields.get("pid") else {
            panic!("leader PID missing")
        };
        let pid = u32::try_from(*pid).unwrap();
        let host = wefton_process::native_runner_host(None).unwrap();
        let start = host
            .process_start_identity(pid, Duration::from_millis(500))
            .unwrap()
            .expect("leader must be live");
        let groups = store.list("native-leases", &|_| true).unwrap();
        assert_eq!(groups.len(), 1);
        let Some(JsonValue::Array(leases)) = groups[0].fields.get("leases") else {
            panic!("runtime lease group missing")
        };
        assert_eq!(
            leases.len(),
            2,
            "both live runtimes must retain their own lease"
        );
        let leader_identity = (host, pid, start);
        Some((leader_receiver, leader_identity))
    } else {
        None
    };
    assert!(ledger.end(&id).unwrap().is_none());
    age(125, true);
    watchdog();
    let end = ledger
        .end(&id)
        .unwrap()
        .expect("watchdog must settle stalled production turn");
    assert_eq!(end.evidence.class, EndClass::TimedOut);
    assert_eq!(end.evidence.reason, "timeout_stall");
    assert_eq!(
        ledger
            .read_liveness_snapshot(&id)
            .unwrap()
            .unwrap()
            .dispatch
            .generation,
        2
    );
    let sequence = ledger.event_head().unwrap();
    watchdog();
    assert_eq!(
        ledger.event_head().unwrap(),
        sequence,
        "watchdog restart duplicated the event"
    );
    drop(stopped_daemon);
    drop(release);
    let finished = runner_done.unwrap_or_else(|| {
        receiver
            .recv_timeout(Duration::from_secs(150))
            .expect("bounded session process did not finish")
    });
    if via_runner {
        if matches!(entry, StallEntry::WatcherKilled | StallEntry::DaemonPaused) {
            assert!(
                !finished.status.success(),
                "watcher must have been killed: {finished:?}"
            );
        } else {
            assert!(finished.status.success(), "{finished:?}");
        }
        let until = Instant::now() + Duration::from_secs(60);
        while !fs::read_to_string(workspace.join(TRACE))
            .unwrap_or_default()
            .contains("stall-released")
        {
            assert!(Instant::now() < until, "runner worker did not release");
            std::thread::sleep(Duration::from_millis(10));
        }
        use wefton_execution_ports::runner_host::RunnerHostPort;
        let (host, pid, start) = wake_identity.unwrap();
        loop {
            if host
                .process_start_identity(pid, Duration::from_millis(500))
                .unwrap()
                != Some(start)
            {
                break;
            }
            assert!(Instant::now() < until, "runner worker did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        let (leader_receiver, leader_identity) = leader_wake.unwrap();
        let started = leader_receiver
            .recv_timeout(Duration::from_secs(150))
            .expect("bounded leader runner did not finish");
        assert_eq!(started.exit_code(), Some(0), "{started:?}");
        assert_eq!(started.cleanup, BoundedCleanup::VerifiedDead);
        let (host, pid, start) = leader_identity;
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            if host
                .process_start_identity(pid, Duration::from_millis(500))
                .unwrap()
                != Some(start)
            {
                break;
            }
            assert!(Instant::now() < until, "leader wake did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        let groups = store.list("native-leases", &|_| true).unwrap();
        let Some(JsonValue::Array(leases)) = groups[0].fields.get("leases") else {
            panic!("runtime lease group missing")
        };
        assert!(
            leases.is_empty(),
            "completed runtimes must release both leases"
        );
    } else {
        assert!(
            !finished.status.success(),
            "fenced turn must not publish success"
        );
    }
    close(&mut services);
}

/// `folders` folders of 200 empty files each below `at`.
fn many_files(at: &std::path::Path, folders: usize) {
    for folder in 0..folders {
        let dir = at.join(format!("g{}/d{folder}", folder / 100));
        fs::create_dir_all(&dir).unwrap();
        for file in 0..200 {
            fs::File::create(dir.join(format!("f{file}"))).unwrap();
        }
    }
}

struct Removed(PathBuf);
impl Drop for Removed {
    fn drop(&mut self) {
        // The turn may have left read-only judged copies behind.
        wefton_isolation_backends::home_view::remove_copy_tree(&self.0);
        if !std::thread::panicking() {
            assert!(!self.0.exists(), "left behind: {}", self.0.display());
        }
    }
}

/// The whole way of a turn, with a home of very many entries, tool folders in
/// it and a project of the three common kinds: it starts in seconds because
/// the home is not walked. `WEFTON_LAUNCH_HOME_ENTRIES` and
/// `WEFTON_LAUNCH_PROJECT_FILES` make both larger for a measurement.
#[test]
fn real_iso_a_very_large_home_does_not_slow_a_launch() {
    let size = |name: &str, default: usize| {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("large-home-{}", std::process::id()));
    let _removed = Removed(base.clone());
    let home = base.join("home");
    many_files(
        &home.join("documents"),
        size("WEFTON_LAUNCH_HOME_ENTRIES", 100_000) / 200,
    );
    for tool in [
        ".nvm/versions",
        ".pyenv/versions",
        ".cargo/registry",
        ".cache/pip",
    ] {
        many_files(&home.join(tool), 5);
    }
    // A tool folder with more protected files than the list can name one by
    // one: it stays closed, and the launch says so. (.npm used to stand here;
    // it left the table because the red list covers it wholly, so a table
    // folder takes its place.)
    let crowded = home.join(".nvm");
    for file in 0..5_000 {
        let dir = crowded.join(format!("p{file}"));
        fs::create_dir_all(&dir).unwrap();
        fs::File::create(dir.join(".env")).unwrap();
    }
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    // The turn copies this home's tools into the data folder, read-only; a
    // plain removal of the temporary folder would leave them behind.
    let _copies = Removed(root.clone());
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    for marker in ["package.json", "pyproject.toml", "Cargo.toml"] {
        fs::write(workspace.join(marker), "").unwrap();
    }
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&workspace)
            .status()
            .unwrap()
            .success()
    );
    many_files(
        &workspace.join("files"),
        size("WEFTON_LAUNCH_PROJECT_FILES", 2_000) / 200,
    );
    seed(&root, &workspace, &bwrap, true);
    queue_researcher_message(&root);
    let words = runner_words(&root);
    let started = std::time::Instant::now();
    let output = run_child_at(&root, &home, words, 120);
    let took = started.elapsed();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let steps = wefton_isolation_backends::launch_record::last_launch(&root);
    println!("launch steps (ms): {steps:?}; whole turn {took:?}");
    assert!(steps.iter().any(|(name, _)| name == "view"), "{steps:?}");
    let left = wefton_isolation_backends::launch_record::left_out_all(&root);
    assert!(
        left.iter()
            .any(|row| Path::new(&row["path"]).ends_with(".nvm")),
        "{left:?}"
    );
    // Generous: a busy host, a debug build and nothing cached.
    assert!(
        took < std::time::Duration::from_secs(120),
        "{took:?} {steps:?}"
    );
}

/// A process of its own, as a turn left behind by a runner that died.
fn leftover_process() -> u32 {
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", "/bin/sleep 60 >/dev/null 2>&1 & echo $!"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap()
}

fn running(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        !stat
            .rsplit(')')
            .next()
            .unwrap()
            .trim_start()
            .starts_with('Z')
    })
}

#[test]
fn runner_stop_ends_left_turns_and_fails_naming_one_it_cannot_confirm() {
    use wefton_execution_ports::runner_host::RunnerHostPort;
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    // No sandbox starts here, so any program stands in for bubblewrap.
    seed(
        &root,
        &workspace,
        &fs::canonicalize("/bin/false").unwrap(),
        true,
    );
    let (known, unknown) = (leftover_process(), leftover_process());
    // Pinned at discovery: the unconfirmed sleeper is ended through its
    // identity below, never by its bare number.
    let unknown_started = wefton_testkit::testproc::starttime_of(unknown)
        .expect("the leftover sleeper must be alive at discovery");
    let started = wefton_process::native_runner_host(None)
        .unwrap()
        .process_start_identity(known, std::time::Duration::from_secs(2))
        .unwrap()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    let row = |agent: &str| format!("{PROJECT}:{agent}");
    let started = u64::try_from(started).unwrap();
    put(
        project,
        "runner-running",
        &row("a"),
        [
            ("project_id", text(PROJECT)),
            ("agent_id", text("a")),
            ("pid", number(u64::from(known))),
            ("process_started_at", number(started)),
        ],
    );
    put(
        project,
        "runner-running",
        &row("b"),
        [
            ("project_id", text(PROJECT)),
            ("agent_id", text("b")),
            ("pid", number(u64::from(unknown))),
        ],
    );
    close(&mut services);
    let words = |json: bool| -> Vec<String> {
        let mut words = vec![
            "runner",
            "stop",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ];
        if json {
            words.push("--json");
        }
        words.extend(["--data-dir", root.to_str().unwrap()]);
        words.into_iter().map(str::to_owned).collect()
    };

    let first = run_child(&root, words(true), 30);
    let report: Value = serde_json::from_slice(&first.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&first.stderr)));
    assert!(!first.status.success(), "{report}");
    assert_eq!(report["children_not_stopped"], json!([unknown.to_string()]));
    assert!(!running(known), "the confirmed turn is still running");
    assert!(running(unknown), "an unconfirmed process was ended");

    let again = run_child(&root, words(false), 30);
    let text = String::from_utf8_lossy(&again.stdout);
    assert!(
        !again.status.success() && text.contains(&format!("kill -9 {unknown}")),
        "{text}"
    );
    wefton_testkit::testproc::kill9_pinned(unknown, unknown_started, "sleep");
}

#[test]
fn real_iso_explicit_new_model_reaches_scripted_vendor() {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").expect("bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    // No list at all: a model nothing lists is the runtime's to judge
    // (an unknown model with a list is refused instead), so the
    // explicit new id reaches the scripted vendor verbatim.
    {
        let mut services = compose(&root);
        let state = &services.state_inputs().unwrap().state;
        state
            .store()
            .update("model-policy", "policy", None, &mut |row| {
                row.fields
                    .insert("catalog".into(), JsonValue::Array(vec![]));
                Ok(None)
            })
            .unwrap();
        close(&mut services);
    }
    // A launch is bound to the agent's stored model; a one-shot --model that
    // differs from it is refused at binding. Spawn with the new id instead:
    // the assignment stores the CLI's id verbatim, then the run inherits it.
    let lead = typed(
        &root,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--name",
            "lead",
            "--role",
            "leader",
            "--runtime",
            RUNTIME,
            "--model",
            MODEL,
            "--effort",
            "high",
            "--seat",
        ],
    );
    let lead = id_in(&lead, "agent_");
    let spawned = typed(
        &root,
        &[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--from",
            lead.as_str(),
            "--name",
            "newmodel",
            "--role",
            "worker",
            "--runtime",
            RUNTIME,
            "--model",
            "future-model-7",
            "--effort",
            "high",
            "--seat",
        ],
    );
    let agent = id_in(&spawned, "agent_");
    let worktree = {
        let mut services = compose(&root);
        let project = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        put(
            project,
            "messages",
            "msg_22222222222222222222222222222222",
            [
                ("schema_version", text("1")),
                ("message_id", text("msg_22222222222222222222222222222222")),
                ("project_id", text(PROJECT)),
                ("from", text("human:test")),
                ("to", text(&agent)),
                ("type", text("INFO")),
                ("body", object([("text", text("run the fixture turn"))])),
                ("idempotency_key", text("fixture-request-new-model")),
                ("thread_id", JsonValue::Null),
                ("correlation_id", JsonValue::Null),
                ("priority", text("normal")),
                ("response_required", JsonValue::Bool(false)),
                ("contextPolicy", JsonValue::Null),
                ("seq", number(1)),
                ("delivery_state", text("QUEUED")),
                ("queued_at", text("2026-01-01T00:00:00.000Z")),
                ("outcome", JsonValue::Null),
            ],
        );
        let row = project.get("agents", &agent).unwrap().unwrap();
        close(&mut services);
        let Some(JsonValue::String(path)) = row.fields.get("worktree") else {
            panic!("spawned worktree: {:?}", row.fields);
        };
        PathBuf::from(path)
    };
    let args = [
        "session",
        "run",
        "--once",
        "--write",
        "--project",
        PROJECT,
        "--agent",
        agent.as_str(),
        "--actor",
        "human:test",
        "--data-dir",
        root.to_str().unwrap(),
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let output = run_child(&root, args, 30);
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let trace: Vec<Value> = fs::read_to_string(worktree.join(TRACE))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let request = trace
        .iter()
        .find(|row| row["method"] == "thread/start")
        .expect("vendor receives thread/start");
    assert_eq!(request["params"]["model"], "future-model-7");
}

/// Types one command at the installed program and returns what it printed.
fn typed(root: &Path, words: &[&str]) -> String {
    let mut words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    words.extend(["--data-dir".to_owned(), root.to_string_lossy().into_owned()]);
    let out = run_child(root, words.clone(), 60);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{words:?}: {stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

fn id_in(text: &str, prefix: &str) -> String {
    let start = text
        .find(prefix)
        .unwrap_or_else(|| panic!("{prefix} in {text}"));
    text[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect()
}

fn save_reading(root: &Path, agent: &str, used: f64, age: u64) {
    use std::time::{Duration, SystemTime};
    use wefton_feature_ports::agents::AgentService;
    use wefton_usage_rules::read_parse::{self, ParseOutcome};
    let mut services = compose(root);
    let binding = services
        .handles()
        .bindings(PROJECT)
        .unwrap()
        .into_iter()
        .find(|binding| binding.agent_id.as_deref() == Some(agent))
        .expect("the first run bound the worker's usage");
    let now = SystemTime::now();
    let read = read_parse::normalize_read(
        &binding,
        &["weekly".to_owned()],
        &ParseOutcome::Windows(vec![read_parse::ParsedWindow {
            runtime: RUNTIME.into(),
            pool: "default".into(),
            window: "weekly".into(),
            used_percent: used,
            remaining_percent: 100.0 - used,
            resets_at: now + Duration::from_secs(5 * 86_400),
            limited: None,
            experimental: false,
            model_scope: None,
        }]),
    );
    let state = services.state_inputs().unwrap().state.clone();
    wefton_usage::read_state::record_read(
        &wefton_usage::read_state::read_state(state),
        &binding,
        &read,
        now - Duration::from_secs(age),
    )
    .unwrap();
    close(&mut services);
}

fn turns_sent(workspace: &Path) -> usize {
    fs::read_to_string(workspace.join("runtime-trace.jsonl"))
        .unwrap_or_default()
        .matches("\"method\": \"turn/start\"")
        .count()
}

/// The whole path as a leader types it: seats, the pacing lift, a task handed
/// over, the worker's turn. The usage reading is missing, there, old, and old
/// with a usage policy that asks for it.
#[test]
fn real_iso_realfix_commands_as_typed() {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("record-turns"), "").unwrap();
    local_git(&workspace, &["init", "-q", "-b", "main"]);
    local_git(&workspace, &["add", "-A"]);
    local_git(
        &workspace,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "start",
        ],
    );
    seed(&root, &workspace, &bwrap, true);
    let as_human = ["--project", PROJECT, "--actor", "human:test"];
    // This test drives each queued ask with an explicit session run. Give
    // the fixture one consumer, so the automatic runner cannot take the turn.
    let mut words = vec!["project", "limits", "set", "runner.auto_start=false"];
    words.extend(as_human);
    typed(&root, &words);
    let spawn = |name: &str, role: &str, extra: &[&str]| {
        let mut words = vec!["agent", "spawn"];
        words.extend(as_human);
        words.extend([
            "--name",
            name,
            "--role",
            role,
            "--runtime",
            RUNTIME,
            "--model",
            MODEL,
            "--effort",
            "high",
        ]);
        words.extend(extra);
        typed(&root, &words)
    };
    // Seats: `--seat`, and a title alone. Neither queues a turn.
    let lead = id_in(&spawn("lead", "leader", &["--seat"]), "agent_");
    for out in [
        spawn("spare", "worker", &["--task-title", "spare seat"]),
        spawn("second", "dispatcher", &["--seat"]),
    ] {
        assert!(out.contains("\"seat\":true"), "{out}");
    }
    let mut words = vec!["leader", "acquire"];
    words.extend(as_human);
    words.extend(["--agent", &lead]);
    typed(&root, &words);

    // The queued message of the fixture: a first turn with no reading saved.
    let first = run_with_id(&root, None, None);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );

    // The worker the leader hands work to, spawned as one types it.
    let worker = id_in(&spawn("builder", "worker", &["--seat"]), "agent_");
    let worktree = {
        let mut services = compose(&root);
        let row = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap()
            .get("agents", &worker)
            .unwrap()
            .unwrap();
        close(&mut services);
        let Some(JsonValue::String(path)) = row.fields.get("worktree") else {
            panic!("worker worktree: {:?}", row.fields);
        };
        PathBuf::from(path)
    };

    let brief = root.join("brief.md");
    fs::write(&brief, "TIER: T1\nGOAL: REALFIX-BRIEF-MARKER, answer in one line.\nENTRIES: none\nCHECKS: the reply holds one line.\nLIMITS: change nothing.\nREPORT: one line.\n").unwrap();
    let mut words = vec!["task", "create"];
    words.extend(as_human);
    words.extend(["--brief-file", brief.to_str().unwrap()]);
    let task = id_in(&typed(&root, &words), "task_");

    for (case, reading, policy) in [
        ("missing", None, false),
        ("there", Some((63.0, 0)), false),
        ("old", Some((40.0, 7_200)), false),
        ("old and required", Some((40.0, 7_200)), true),
    ] {
        let mut words = vec!["runtime-hold", "clear", "--pool", RUNTIME];
        words.extend(as_human);
        let cleared = typed(&root, &words);
        assert!(cleared.contains("pacingLiftedUntil"), "{cleared}");
        if let Some((used, age)) = reading {
            save_reading(&root, &worker, used, age);
        }
        if policy {
            let mut words = vec!["project", "limits", "set", "usage.check_minutes=30"];
            words.extend(as_human);
            typed(&root, &words);
        }
        let mut words = vec!["agent", "ask"];
        words.extend([
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--agent",
            &worker,
        ]);
        words.extend(["--task", &task]);
        typed(&root, &words);
        let mut status = vec!["runner", "status", "--json"];
        status.extend(as_human);
        let status: serde_json::Value = serde_json::from_str(&typed(&root, &status)).unwrap();
        assert_ne!(status["daemon"]["alive"], true, "{case}: {status}");
        let before = turns_sent(&worktree);
        let ran = run_agent(&root, &worker, None, None);
        assert!(
            ran.status.success() && turns_sent(&worktree) > before,
            "{case}: {}",
            String::from_utf8_lossy(&ran.stderr)
        );
    }

    // The turn carried the task's own brief, and the worker who wrote no report
    // was asked for the exact line.
    let trace = fs::read_to_string(worktree.join("runtime-trace.jsonl")).unwrap();
    assert!(trace.contains("REALFIX-BRIEF-MARKER"), "{trace}");
    let mut services = compose(&root);
    let asked = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .list("messages", &|_| true)
        .unwrap()
        .iter()
        .any(|row| format!("{:?}", row.fields.get("body")).contains("as the last line"));
    close(&mut services);
    assert!(asked, "no request for the report line");
}

const DISPATCHER: &str = "agent_55555555555555555555555555555555";
const DISPATCHER_MESSAGE: &str = "msg_55555555555555555555555555555555";
const REVIEWER: &str = "agent_66666666666666666666666666666666";
const REVIEWER_MESSAGE: &str = "msg_66666666666666666666666666666666";

fn seat(project: &dyn StorePort, agent: &str, role: &str) {
    put(
        project,
        "agents",
        agent,
        [
            ("projectId", text(PROJECT)),
            ("name", text(role)),
            ("runtimePluginId", text(RUNTIME)),
            ("role", text(role)),
            ("status", text("IDLE")),
            ("worktree", JsonValue::Null),
            ("modelId", text(MODEL)),
            ("effort", text("high")),
        ],
    );
}

fn queued(project: &dyn StorePort, id: &str, to: &str, kind: &str, seq: u64) {
    put(
        project,
        "messages",
        id,
        [
            ("schema_version", text("1")),
            ("message_id", text(id)),
            ("project_id", text(PROJECT)),
            ("from", text("human:test")),
            ("to", text(to)),
            ("type", text(kind)),
            (
                "body",
                object([
                    ("text", text("run the fixture turn")),
                    // A reviewer seat starts only for a review request.
                    ("kind", text("review_request")),
                ]),
            ),
            ("idempotency_key", text(id)),
            ("thread_id", JsonValue::Null),
            ("correlation_id", JsonValue::Null),
            ("priority", text("normal")),
            ("response_required", JsonValue::Bool(false)),
            ("contextPolicy", JsonValue::Null),
            ("seq", number(seq)),
            ("delivery_state", text("QUEUED")),
            ("queued_at", text("2026-01-01T00:00:00.000Z")),
            ("outcome", JsonValue::Null),
        ],
    );
}

/// Several seats of one installed runtime started by one round: each takes a
/// run lease on the same install, and none is refused for the others' leases.
#[test]
fn real_iso_four_seats_started_at_once_all_start() {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let state = services.state_inputs().unwrap().state.clone();
    let project = state.project_store(PROJECT).unwrap();
    let mut ids = vec![MESSAGE.to_owned()];
    for n in 6..9 {
        let agent = format!("agent_{}", n.to_string().repeat(32));
        let message = format!("msg_{}", n.to_string().repeat(32));
        seat(project, &agent, "dispatcher");
        queued(project, &message, &agent, "INFO", n);
        ids.push(message);
    }
    close(&mut services);

    let output = runner_as(&root, "human:test");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let left = still_waiting(&root, &ids);
    assert!(left.is_empty(), "{left:#?}");
}

/// Ten seats of one installed runtime started by one round: each takes a run
/// lease on the same install, none is refused for the others' leases, and none
/// is tried twice (no run carries a retry note).
#[test]
fn real_iso_ten_seats_started_at_once_all_start_without_a_retry() {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let state = services.state_inputs().unwrap().state.clone();
    // One round must start all ten seats at once.
    state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                panic!("policy missing");
            };
            let Some(JsonValue::Object(limits)) = policy.get_mut("limits") else {
                panic!("limits missing");
            };
            limits.insert("runner".into(), object([("maxConcurrent", number(12))]));
            // The launch policy check requires policyRevision == row version.
            let version = row.version + 1;
            row.fields.insert("policyRevision".into(), number(version));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let project = state.project_store(PROJECT).unwrap();
    let mut ids = vec![MESSAGE.to_owned()];
    for n in 2..11u32 {
        let digit = format!("{n:x}");
        let agent = format!("agent_{}", digit.repeat(32));
        let message = format!("msg_{}", digit.repeat(32));
        seat(project, &agent, "dispatcher");
        queued(project, &message, &agent, "INFO", u64::from(10 + n));
        ids.push(message);
    }
    close(&mut services);

    let output = runner_as(&root, "human:test");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let left = still_waiting(&root, &ids);
    assert!(left.is_empty(), "{left:#?}");

    let mut services = compose(&root);
    let state = services.state_inputs().unwrap().state.clone();
    let project = state.project_store(PROJECT).unwrap();
    for run in project.list("runs", &|_| true).unwrap() {
        assert!(
            !run.fields.contains_key("launchRetried"),
            "run {} was tried twice: {:?}",
            run.id,
            run.fields.get("launchRetried"),
        );
    }
    close(&mut services);
}

/// The grant's answers through the real store, one install per row: a
/// neighbour's run lease is shared use and never refuses, while an install
/// that was staged again, switched, removed, or is being cleaned up between
/// plan and grant is refused.
#[test]
fn leasegen_grant_answers_on_shared_and_changed_installs() {
    use std::collections::BTreeMap;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use wefton_artifacts::native_lease::{LeaseStore, native_lease_store};
    use wefton_artifacts::native_version::launch_update_service;
    use wefton_contracts::platform_policy_records::{
        InstallationLease, LeaseOperation, LeasePurpose, LeaseRequest, LeaseStatus,
    };
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
    use wefton_contracts::platform_tree_records::WorkIdentity;
    use wefton_feature_ports::updates::{NativeLaunchCommit, UpdateService};
    use wefton_foundation::core_error::WeftonError;

    struct TableCommit {
        work: WorkIdentity,
        calls: u32,
    }
    impl NativeLaunchCommit for TableCommit {
        fn identity(&self) -> &WorkIdentity {
            &self.work
        }
        fn commit_run_use(
            &mut self,
            _: &str,
            _: Option<u64>,
            _: &BTreeMap<String, JsonValue>,
        ) -> Result<(), WeftonError> {
            self.calls += 1;
            Ok(())
        }
    }

    fn millis_from_now(secs: u64) -> SystemTime {
        UNIX_EPOCH
            + Duration::from_millis(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64
                    + secs * 1000,
            )
    }

    let bwrap = fs::canonicalize("/bin/false").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let inputs = services.state_inputs().unwrap();
    let state = inputs.state.clone();
    let handles = services.handles();
    let scope = PlatformScope {
        os: "linux".into(),
        user_identity: "test-user".into(),
        data_dir_identity: "test-data".into(),
        project_id: Some(PROJECT.into()),
    };
    let work = WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-table".into(),
        scope: scope.clone(),
        reason_code: "run".into(),
        project_id: PROJECT.into(),
        agent_id: AGENT.into(),
        run_id: "run-table".into(),
        session_id: "session-table".into(),
        turn_id: None,
        attempt_id: "attempt-table".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: RUNTIME.into(),
        mode: "foreground".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let updates = launch_update_service(
        state.clone(),
        scope.clone(),
        handles,
        std::sync::Arc::new(wefton_artifacts::http_transfer::HttpAdapter),
        std::sync::Arc::new(wefton_process::clock::NativeClock),
    );
    let project = state.project_store(PROJECT).unwrap();
    // The plan's read, exactly as the retained planner reads it.
    let plan = |install: &str| -> Option<u64> {
        let row = project
            .get("native-leases", &format!("{RUNTIME}--{install}"))
            .unwrap()?;
        match row.fields.get("install_generation") {
            None => Some(0),
            Some(JsonValue::Number(JsonNumber::Unsigned(generation))) => Some(*generation),
            _ => panic!("generation unreadable"),
        }
    };
    let lease = |install: &str, lease_id: &str, purpose: LeasePurpose| -> InstallationLease {
        InstallationLease {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("lease-req-{lease_id}"),
            scope: scope.clone(),
            reason_code: "run".into(),
            lease_id: lease_id.into(),
            runtime_id: RUNTIME.into(),
            install_id: install.into(),
            version_identity_ref: "probe-table".into(),
            purpose,
            owner_identity: "exclusive-owner".into(),
            owner_epoch: 1,
            fencing_revision: 0,
            expires_at_utc: millis_from_now(600),
            operation_id: "op-exclusive".into(),
        }
    };
    let request = |install: &str, lease_id: &str, generation: Option<u64>| -> LeaseRequest {
        let mut run = lease(install, lease_id, LeasePurpose::RunUse);
        run.owner_identity = "session-owner".into();
        run.operation_id = "op-table".into();
        LeaseRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("req-{lease_id}"),
            scope: scope.clone(),
            reason_code: "run".into(),
            operation: LeaseOperation::Acquire,
            lease: run,
            expected_fencing_revision: 0,
            expected_install_generation: generation,
            work_identity_ref: Some("work-table".into()),
            tree_identity_ref: Some("tree-table".into()),
            deadline: PlatformDeadline {
                operation_id: "op-table".into(),
                phase: "turn".into(),
                remaining_ms: 600_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
        }
    };
    let grant = |request: &LeaseRequest| {
        let mut commit = TableCommit {
            work: work.clone(),
            calls: 0,
        };
        let result = updates.lease_for_launch(request, &mut commit).unwrap();
        (result, commit.calls)
    };

    // A neighbour's run lease is shared use: granted, with the next number.
    let install = format!("host-{}", "a".repeat(64));
    let (first, _) = grant(&request(&install, "neighbour-1", plan(&install)));
    assert_eq!(first.status, LeaseStatus::Granted);
    let planned = plan(&install);
    assert_eq!(planned, Some(0));
    let (second, _) = grant(&request(&install, "neighbour-2", planned));
    assert_eq!(second.status, LeaseStatus::Granted);
    let (ours, calls) = grant(&request(&install, "ours-neighbour", planned));
    assert_eq!(ours.status, LeaseStatus::Granted);
    assert_eq!(ours.lease.as_ref().unwrap().fencing_revision, 3);
    assert_eq!(calls, 1);

    // Staged again between plan and grant: refused, and the commit never ran.
    let install = format!("host-{}", "b".repeat(64));
    let (first, _) = grant(&request(&install, "staged-first", plan(&install)));
    assert_eq!(first.status, LeaseStatus::Granted);
    let planned = plan(&install);
    let leases = native_lease_store(state.clone(), scope.clone());
    leases
        .write(&lease(&install, "stage-1", LeasePurpose::Stage), 1)
        .unwrap();
    leases.remove("stage-1", 2).unwrap();
    let (refused, calls) = grant(&request(&install, "ours-staged", planned));
    assert_eq!(refused.status, LeaseStatus::Stale);
    assert_eq!(calls, 0);

    // Switched between plan and grant: refused, and the commit never ran.
    let install = format!("host-{}", "c".repeat(64));
    let (first, _) = grant(&request(&install, "switched-first", plan(&install)));
    assert_eq!(first.status, LeaseStatus::Granted);
    let planned = plan(&install);
    leases
        .write(&lease(&install, "switch-1", LeasePurpose::Switch), 1)
        .unwrap();
    leases.remove("switch-1", 2).unwrap();
    let (refused, calls) = grant(&request(&install, "ours-switched", planned));
    assert_eq!(refused.status, LeaseStatus::Stale);
    assert_eq!(calls, 0);

    // Removed between plan and grant: refused, and the commit never ran.
    let install = format!("host-{}", "d".repeat(64));
    let (first, _) = grant(&request(&install, "removed-first", plan(&install)));
    assert_eq!(first.status, LeaseStatus::Granted);
    let planned = plan(&install);
    project
        .delete("native-leases", &format!("{RUNTIME}--{install}"), None)
        .unwrap();
    let (refused, calls) = grant(&request(&install, "ours-removed", planned));
    assert_eq!(refused.status, LeaseStatus::Stale);
    assert_eq!(calls, 0);

    // Being cleaned up at the grant: refused, with the holder named.
    let install = format!("host-{}", "e".repeat(64));
    let (first, _) = grant(&request(&install, "cleanup-first", plan(&install)));
    assert_eq!(first.status, LeaseStatus::Granted);
    let planned = plan(&install);
    leases
        .write(&lease(&install, "cleanup-1", LeasePurpose::Cleanup), 1)
        .unwrap();
    let (busy, calls) = grant(&request(&install, "ours-cleanup", planned));
    assert_eq!(busy.status, LeaseStatus::Busy);
    assert_eq!(busy.owner_ref, Some("exclusive-owner".into()));
    assert_eq!(busy.operation_ref, Some("op-exclusive".into()));
    assert_eq!(calls, 0);
    close(&mut services);
}

/// A data folder written by the version before, whose lease records carry no
/// install generation, opens: the missing generation reads as zero, the grant
/// succeeds, and the write stores the generation.
#[test]
fn leasegen_old_data_folder_without_generation_opens() {
    use std::collections::BTreeMap;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use wefton_artifacts::native_version::launch_update_service;
    use wefton_contracts::platform_policy_records::{
        InstallationLease, LeaseOperation, LeasePurpose, LeaseRequest, LeaseStatus,
    };
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
    use wefton_contracts::platform_tree_records::WorkIdentity;
    use wefton_feature_ports::updates::{NativeLaunchCommit, UpdateService};
    use wefton_foundation::core_error::WeftonError;

    struct OldCommit {
        work: WorkIdentity,
    }
    impl NativeLaunchCommit for OldCommit {
        fn identity(&self) -> &WorkIdentity {
            &self.work
        }
        fn commit_run_use(
            &mut self,
            _: &str,
            _: Option<u64>,
            _: &BTreeMap<String, JsonValue>,
        ) -> Result<(), WeftonError> {
            Ok(())
        }
    }

    let bwrap = fs::canonicalize("/bin/false").unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let inputs = services.state_inputs().unwrap();
    let state = inputs.state.clone();
    let handles = services.handles();
    let scope = PlatformScope {
        os: "linux".into(),
        user_identity: "test-user".into(),
        data_dir_identity: "test-data".into(),
        project_id: Some(PROJECT.into()),
    };
    let expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 600_000;
    let install = format!("host-{}", "f".repeat(64));
    let scope_json = object([
        ("os", text("linux")),
        ("user_identity", text("test-user")),
        ("data_dir_identity", text("test-data")),
        ("project_id", text(PROJECT)),
    ]);
    let old_lease = object([
        ("interface_revision", text("S15-IF-2")),
        ("schema_version", number(1)),
        ("request_id", text("lease-req-old")),
        ("scope", scope_json),
        ("reason_code", text("run")),
        ("lease_id", text("old-lease")),
        ("runtime_id", text(RUNTIME)),
        ("install_id", text(&install)),
        ("version_identity_ref", text("probe-old")),
        ("purpose", text("run_use")),
        ("owner_identity", text("session-owner")),
        ("owner_epoch", number(1)),
        ("fencing_revision", number(5)),
        ("expires_at_utc", number(expiry)),
        ("operation_id", text("op-old")),
    ]);
    let project = state.project_store(PROJECT).unwrap();
    // The old shape: no install_generation key at all.
    put(
        project,
        "native-leases",
        &format!("{RUNTIME}--{install}"),
        [
            ("record_version", number(1)),
            ("high_water_fence", number(5)),
            ("leases", JsonValue::Array(vec![old_lease])),
        ],
    );
    let planned = project
        .get("native-leases", &format!("{RUNTIME}--{install}"))
        .unwrap()
        .map(|row| match row.fields.get("install_generation") {
            None => 0,
            Some(JsonValue::Number(JsonNumber::Unsigned(generation))) => *generation,
            _ => panic!("generation unreadable"),
        });
    assert_eq!(planned, Some(0));
    let updates = launch_update_service(
        state.clone(),
        scope.clone(),
        handles,
        std::sync::Arc::new(wefton_artifacts::http_transfer::HttpAdapter),
        std::sync::Arc::new(wefton_process::clock::NativeClock),
    );
    let request = LeaseRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-ours-old".into(),
        scope: scope.clone(),
        reason_code: "run".into(),
        operation: LeaseOperation::Acquire,
        lease: InstallationLease {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "lease-req-ours-old".into(),
            scope: scope.clone(),
            reason_code: "run".into(),
            lease_id: "ours-old".into(),
            runtime_id: RUNTIME.into(),
            install_id: install.clone(),
            version_identity_ref: "probe-table".into(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "session-owner".into(),
            owner_epoch: 1,
            fencing_revision: 0,
            expires_at_utc: UNIX_EPOCH + Duration::from_millis(expiry),
            operation_id: "op-table".into(),
        },
        expected_fencing_revision: 0,
        expected_install_generation: planned,
        work_identity_ref: Some("work-table".into()),
        tree_identity_ref: Some("tree-table".into()),
        deadline: PlatformDeadline {
            operation_id: "op-table".into(),
            phase: "turn".into(),
            remaining_ms: 600_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
    };
    let work = WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-table".into(),
        scope: scope.clone(),
        reason_code: "run".into(),
        project_id: PROJECT.into(),
        agent_id: AGENT.into(),
        run_id: "run-table".into(),
        session_id: "session-table".into(),
        turn_id: None,
        attempt_id: "attempt-table".into(),
        request_message_ids: vec![],
        task_ids: vec![],
        runtime_id: RUNTIME.into(),
        mode: "foreground".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let mut commit = OldCommit { work };
    let granted = updates.lease_for_launch(&request, &mut commit).unwrap();
    assert_eq!(granted.status, LeaseStatus::Granted);
    assert_eq!(
        granted.lease.as_ref().unwrap().fencing_revision,
        6,
        "the grant takes the next lease number itself"
    );
    let row = project
        .get("native-leases", &format!("{RUNTIME}--{install}"))
        .unwrap()
        .unwrap();
    assert_eq!(
        row.fields.get("install_generation"),
        None,
        "generation zero is not written: an older version can still read the record"
    );
    let JsonValue::Array(rows) = &row.fields["leases"] else {
        panic!("leases missing");
    };
    assert_eq!(rows.len(), 2);
    close(&mut services);
}

fn runner_as(root: &Path, actor: &str) -> Output {
    let mut words = runner_words(root);
    let at = words.iter().position(|word| word == "--actor").unwrap() + 1;
    words[at] = actor.to_owned();
    run_child(root, words, 90)
}

/// The messages still waiting, and what the runner says about them.
fn still_waiting(root: &Path, ids: &[&str]) -> Vec<String> {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    let mut left = Vec::new();
    for id in ids {
        let row = project.get("messages", id).ok().flatten();
        let row = row.expect("message");
        if row.fields.get("delivery_state") == Some(&text("QUEUED")) {
            let why = project.list("runner-waiting", &|_| true).unwrap();
            left.push(format!("{id}: {why:?}"));
        }
    }
    close(&mut services);
    left
}

#[test]
fn real_iso_a_runner_started_by_the_leader_agent_serves_the_other_seats() {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    let state = services.state_inputs().unwrap().state.clone();
    let project = state.project_store(PROJECT).unwrap();
    seat(project, LEADER, "leader");
    seat(project, DISPATCHER, "dispatcher");
    seat(project, REVIEWER, "reviewer");
    queued(project, DISPATCHER_MESSAGE, DISPATCHER, "INFO", 2);
    queued(project, REVIEWER_MESSAGE, REVIEWER, "REVIEW_REQUEST", 3);
    let leases = wefton_agents::lease_store::lease_store(
        state.clone(),
        std::time::Duration::from_secs(3600),
    )
    .unwrap();
    wefton_agents::lease_store::acquire_lease(
        &leases,
        PROJECT,
        LEADER,
        "human:test",
        std::time::Duration::from_secs(3600),
        std::time::SystemTime::now(),
    )
    .unwrap();
    close(&mut services);

    // A worker, a dispatcher and a reviewer may not set the runner going.
    for seat in [AGENT, DISPATCHER, REVIEWER] {
        let refused = runner_as(&root, &format!("agent:{seat}"));
        assert!(!refused.status.success(), "{seat} ran the runner");
        let mut start = runner_words(&root);
        start.retain(|word| word != "--once");
        let at = start.iter().position(|word| word == "run").unwrap();
        start[at] = "start".into();
        let at = start.iter().position(|word| word == "--actor").unwrap() + 1;
        start[at] = format!("agent:{seat}");
        assert!(
            !run_child(&root, start, 30).status.success(),
            "{seat} started the runner"
        );
    }

    let leader = format!("agent:{LEADER}");
    let output = runner_as(&root, &leader);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let left = still_waiting(&root, &[MESSAGE, DISPATCHER_MESSAGE]);
    assert!(left.is_empty(), "{left:#?}");
    // This seat has no assigned review, so its turn is refused by the review
    // check: that is past the inbox, which the runner read for it.
    let reviewer = still_waiting(&root, &[REVIEWER_MESSAGE]).concat();
    assert!(
        reviewer.contains("review_request_binding_unconfirmed")
            && !reviewer.contains("inbox_not_own"),
        "{reviewer}"
    );

    // The same after a runner that died and left its record behind.
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    project.delete("runner-pid", PROJECT, None).ok();
    put(
        project,
        "runner-pid",
        PROJECT,
        [
            ("pid", number(u64::from(u32::MAX))),
            ("processStartedAt", number(1)),
            ("actor", text(&leader)),
            ("status", text("running")),
        ],
    );
    queued(project, RESEARCHER_MESSAGE, DISPATCHER, "INFO", 9);
    close(&mut services);
    let output = runner_as(&root, &leader);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let left = still_waiting(&root, &[RESEARCHER_MESSAGE]);
    assert!(left.is_empty(), "{left:#?}");
}

#[test]
fn real_iso_manyseats_twenty_workers_commit_once() {
    use std::time::{Duration, Instant};
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    local_git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("tracked"), "base\n").unwrap();
    local_git(&repo, &["add", "tracked"]);
    local_git(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "base",
        ],
    );
    let base = local_git(&repo, &["rev-parse", "HEAD"]);
    seed(
        &root,
        &repo,
        &fs::canonicalize("/usr/bin/bwrap").unwrap(),
        true,
    );
    let cli = |args: &[&str]| {
        let mut words = args.to_vec();
        words.extend(["--project", PROJECT, "--actor", "human:test"]);
        typed(&root, &words)
    };
    cli(&["project", "limits", "set", "runner.auto_start=false"]);
    let settings: Value = serde_json::from_str(&typed(
        &root,
        &["settings", "show", "--project", PROJECT, "--json"],
    ))
    .unwrap();
    let limit = settings["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["key"] == "runner.maxConcurrent")
        .unwrap();
    assert_eq!(limit["source"], "machine");
    let count: u64 = limit["value"].as_str().unwrap().parse().unwrap();
    let status: Value = serde_json::from_str(&cli(&["runner", "status", "--json"])).unwrap();
    assert_eq!(status["maxConcurrent"], count);
    assert_eq!(status["maxConcurrentSource"], "machine");
    cli(&["settings", "set", "runner.maxConcurrent", "20"]);
    let status: Value = serde_json::from_str(&cli(&["runner", "status", "--json"])).unwrap();
    assert_eq!(status["maxConcurrent"], 20);
    assert_eq!(status["maxConcurrentSource"], "project");
    if count >= 20 {
        cli(&["settings", "set", "runner.maxConcurrent", "default"]);
    }
    // Three simultaneous admissions can leave a worker waiting for budget
    // recovery from the turns already held at the barrier on four cores.
    // Every turn still has to overlap every other turn at the barrier.
    cli(&["settings", "set", "runner.maxStartsPerRound", "2"]);
    let workers: Vec<_> = (1..=20)
        .map(|n| {
            id_in(
                &cli(&[
                    "agent",
                    "spawn",
                    "--role",
                    "worker",
                    "--seat",
                    "--runtime",
                    RUNTIME,
                    "--model",
                    MODEL,
                    "--effort",
                    "high",
                    "--name",
                    &format!("worker{n}"),
                ]),
                "agent_",
            )
        })
        .collect();
    let mut services = compose(&root);
    let project = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let mut seats = Vec::new();
    for (i, id) in workers.iter().enumerate() {
        let row = project.get("agents", id).unwrap().unwrap();
        let JsonValue::String(path) = &row.fields["worktree"] else {
            panic!("missing workspace")
        };
        let workspace = PathBuf::from(path);
        fs::write(
            workspace.join("git-space-probe"),
            repo.join(".git").as_os_str().as_encoded_bytes(),
        )
        .unwrap();
        fs::write(workspace.join("stall-enabled"), "hold").unwrap();
        let msg = if i == 0 {
            project
                .update("messages", MESSAGE, None, &mut |row| {
                    row.fields.insert("to".into(), text(id));
                    Ok(Some(row.clone()))
                })
                .unwrap();
            MESSAGE.to_owned()
        } else {
            let msg = format!("msg_{i:032x}");
            queued(project, &msg, id, "INFO", i as u64 + 1);
            msg
        };
        seats.push((workspace, msg));
    }
    close(&mut services);
    fs::write(
        root.join("context.json"),
        r#"{"answers":{"cliUpdates":"off"}}"#,
    )
    .unwrap();
    let args = [
        "runner",
        "start",
        "--daemon",
        "--no-restart",
        "--interval",
        "1",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--data-dir",
        root.to_str().unwrap(),
    ]
    .map(str::to_owned);
    let read_trace = |seat: &Path| {
        let file = fs::File::open(seat.join(TRACE)).ok()?;
        let bytes = crate::harness::ext::command_output(file, 8 << 20);
        String::from_utf8(bytes).ok()
    };
    let start = Instant::now();
    std::thread::scope(|scope| {
        let run = scope.spawn(|| run_child(&root, args.into(), 80));
        let mut services = compose(&root);
        let project = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        // These traces grow on every heartbeat. Poll one outstanding
        // arrival, then recheck the entire barrier before releasing anyone.
        let arrived = |seat: &Path| read_trace(seat).is_some_and(|s| s.contains("stall-ready"));
        for (seat, _) in &seats {
            while start.elapsed() < Duration::from_secs(45) && !run.is_finished() && !arrived(seat)
            {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let ready = seats.iter().filter(|(seat, _)| arrived(seat)).count();
        eprintln!(
            "manyseats {} default={count} ready={ready} elapsed={:?}",
            env!("CARGO_BIN_EXE_wefton"),
            start.elapsed()
        );
        for (p, _) in &seats {
            fs::remove_file(p.join("stall-enabled")).unwrap();
        }
        // A launch refused before sending can leave a run record. Let the
        // daemon retry and settle all the actual turns before asking it to stop.
        while start.elapsed() < Duration::from_secs(65)
            && !run.is_finished()
            && !project
                .list("runner-running", &|_| true)
                .unwrap()
                .is_empty()
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        if !run.is_finished() {
            project
                .update("runner-control", PROJECT, None, &mut |row| {
                    row.fields.insert("wanted".into(), text("stopped"));
                    Ok(None)
                })
                .unwrap();
        }
        close(&mut services);
        let output = run.join().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            ready,
            20,
            "{:?}",
            still_waiting(
                &root,
                &seats.iter().map(|(_, m)| m.as_str()).collect::<Vec<_>>()
            )
        );
    });
    let mut services = compose(&root);
    let project = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let runs = project.list("runs", &|_| true).unwrap();
    assert!(
        project
            .list("runner-running", &|_| true)
            .unwrap()
            .is_empty()
    );
    for ((path, msg), id) in seats.iter().zip(workers) {
        let row = project.get("messages", msg).unwrap().unwrap();
        assert!(
            runs.iter()
                .any(|r| r.fields.get("requestMessageId") == Some(&text(msg))
                    && r.fields.get("agentId") == Some(&text(&id)))
        );
        let trace = read_trace(path).expect("worker trace");
        assert_eq!(trace.matches("workerCommit").count(), 1);
        assert_eq!(row.fields["to"], text(&id));
        assert_eq!(row.fields["delivery_state"], text("ACKNOWLEDGED"));
        assert_eq!(local_git(path, &["rev-parse", "HEAD^"]), base);
        assert_eq!(local_git(path, &["show", "HEAD:tracked"]), "base\nworker");
    }
    close(&mut services);
}
