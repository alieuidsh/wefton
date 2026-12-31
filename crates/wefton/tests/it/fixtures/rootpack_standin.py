#!/usr/bin/python3 -I
"""Stand-in runtime for real_iso_rootpack tests.

Speaks ACP v1 (for github.copilot) and one-shot JSONL (for meta.muse).
On every turn inside the bwrap sandbox it captures the exact prompt received,
reads every file path named in the prompt, runs any named `git diff base..tip`
command, and echoes a JSON report between ROOTPACK-PROBE-BEGIN / END.
The prompt goes back packed: a reply may hold 64 KiB, and a prompt alone comes near it.
"""
import base64
import hashlib
import json
import os
import re
import subprocess
import sys
import time
import uuid
import zlib

MODE = STANDIN_MODE
VERSION_LINE = STANDIN_VERSION
FRAMES = STANDIN_MUSE_FRAMES

PATH_PATTERNS = [
    r"/var/lib/wefton-state/\.wefton-inbox/[A-Za-z0-9_.-]+",
    r"/home/agent/\.wefton-inbox/[A-Za-z0-9_.-]+",
    r"/tmp/\.wefton-inbox/[A-Za-z0-9_.-]+",
    r"(?<![A-Za-z0-9_/-])\.wefton-inbox/[A-Za-z0-9_.-]+",
    r"/tmp/(?:worker-review\.diff|round-review\.diff|prior-verdicts\.txt)",
    r"specs/spec-[0-9]+\.md",
    r"docs/[A-Za-z0-9_.-]+\.md",
]


def sha256_file(path):
    h = hashlib.sha256()
    size = 0
    head = b""
    tail = b""
    with open(path, "rb") as f:
        while True:
            chunk = f.read(65536)
            if not chunk:
                break
            if len(head) < 120:
                head += chunk[: 120 - len(head)]
            tail = (tail + chunk)[-800:]
            size += len(chunk)
            h.update(chunk)
    return {
        "ok": True,
        "path": path,
        "bytes": size,
        "sha256": h.hexdigest(),
        "head": head.decode("utf-8", errors="replace"),
        "tail": tail.decode("utf-8", errors="replace"),
    }


def inspect_prompt(prompt):
    if "DISKFAIR-STANDIN" in prompt and "DISKFAIR-FOLLOWUP" not in prompt:
        with open("diskfair-entered", "w") as marker:
            marker.write("entered")
        fill_scratch = "DISKFAIR-FILL-SCRATCH" in prompt
        if fill_scratch:
            target = os.environ["CARGO_TARGET_DIR"]
            with open(os.path.join(target, "private-build"), "wb") as build:
                build.truncate(4 << 20)
            for index in range(1001):
                with open(os.path.join(target, f"cache-entry-{index}"), "wb"):
                    pass
        # The host fixture grows its retained cache only after seeing this marker.
        # Give the watch its second sample if the first predates that write.
        if fill_scratch or "DISKFAIR-GROW-CACHE" in prompt:
            time.sleep(75)
        else:
            import fcntl
            import signal
            with open("diskfair-sample", "rb") as gate:
                signal.alarm(60)
                fcntl.flock(gate, fcntl.LOCK_SH)
                signal.alarm(0)
    paths = []
    seen = set()
    for pat in PATH_PATTERNS:
        for match in re.findall(pat, prompt):
            cleaned = match.rstrip(".,;:)")
            if cleaned not in seen:
                seen.add(cleaned)
                paths.append(cleaned)
    reads = {}
    for p in paths:
        try:
            reads[p] = sha256_file(p)
        except Exception as err:
            reads[p] = {"ok": False, "path": p, "error": str(err)}
    dispatch_files = {}
    for name in ("pack.md", "brief.md"):
        if os.path.isfile(name):
            try:
                dispatch_files[name] = sha256_file(name)
            except Exception as err:
                dispatch_files[name] = {"ok": False, "path": name, "error": str(err)}
    commands = []
    for base, tip in re.findall(r"git diff ([0-9a-fA-F]{7,64})\.\.([0-9a-fA-F]{7,64})", prompt):
        cmd = ["git", "diff", f"{base}..{tip}"]
        key = " ".join(cmd)
        if any(entry["cmd"] == key for entry in commands):
            continue
        try:
            proc = subprocess.run(cmd, capture_output=True, timeout=30)
            out = proc.stdout
            commands.append({
                "cmd": key,
                "exit": proc.returncode,
                "bytes": len(out),
                "sha256": hashlib.sha256(out).hexdigest(),
                "stderr": proc.stderr.decode("utf-8", errors="replace")[:200],
            })
        except Exception as err:
            commands.append({"cmd": key, "exit": -1, "error": str(err)})
    prompt_bytes = prompt.encode("utf-8")
    report = {
        "cwd": os.getcwd(),
        "has_host": os.path.exists("/host"),
        "prompt_bytes": len(prompt_bytes),
        "prompt_sha256": hashlib.sha256(prompt_bytes).hexdigest(),
        "prompt_packed": base64.b64encode(zlib.compress(prompt_bytes, 9)).decode("ascii"),
        "reads": reads,
        "dispatch_files": dispatch_files,
        "commands": commands,
    }
    # The stand-in reports the entire prompt and all probes in one reply.
    payload = json.dumps(report, ensure_ascii=False, separators=(",", ":")).encode()
    encoded = base64.b64encode(zlib.compress(payload)).decode("ascii")
    return "ROOTPACK-PROBE-BEGIN\n" + encoded + "\nROOTPACK-PROBE-END"


def send(msg):
    print(json.dumps(msg, separators=(",", ":")), flush=True)


def run_acp():
    session = f"rootpack-{uuid.uuid4()}"
    for line in sys.stdin:
        req = json.loads(line)
        if "id" not in req:
            continue
        method = req["method"]
        if method == "initialize":
            result = {
                "protocolVersion": 1,
                "agentInfo": {"name": "rootpack-acp", "version": "1.0.0"},
                "agentCapabilities": {"loadSession": True},
            }
            send({"jsonrpc": "2.0", "id": req["id"], "result": result})
        elif method == "session/new":
            result = {
                "sessionId": session,
                "models": {
                    "availableModels": [{"modelId": "m-a"}, {"modelId": "m-b"}],
                    "currentModelId": "m-b",
                },
            }
            send({"jsonrpc": "2.0", "id": req["id"], "result": result})
        elif method == "session/load":
            session = req.get("params", {}).get("sessionId") or session
            send({"jsonrpc": "2.0", "id": req["id"], "result": {}})
        elif method == "session/prompt":
            parts = req.get("params", {}).get("prompt", [])
            prompt = "\n".join(
                str(part.get("text", ""))
                for part in parts
                if isinstance(part, dict) and part.get("type") == "text"
            )
            text = inspect_prompt(prompt)
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": text},
                    },
                },
            })
            send({"jsonrpc": "2.0", "id": req["id"], "result": {"stopReason": "end_turn"}})
        else:
            send({"jsonrpc": "2.0", "id": req["id"], "result": {}})


def run_muse():
    with open(sys.argv[sys.argv.index("--prompt-file") + 1], encoding="utf-8") as f:
        prompt = f.read()
    text = inspect_prompt(prompt)
    session = str(uuid.uuid4())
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


if sys.argv[1:] == ["--version"]:
    print(VERSION_LINE)
elif MODE == "muse":
    run_muse()
else:
    run_acp()
