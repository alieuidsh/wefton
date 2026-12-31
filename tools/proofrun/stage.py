"""Road B's user service. One prompt, one CLI process. No transcript is published."""
from datetime import datetime
import json
import os
from pathlib import Path
import re
import sys

from common import SAFE, read, run, save


def number(value):
    return value if type(value) is int and 0 <= value < 2**53 else None


def reset_time(text):
    match = re.search(r"quota exhausted.*?resets at (\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ)", text, re.I)
    if match:
        return int(datetime.fromisoformat(match[1]).timestamp())*1000


def parse(text, reviewer):
    usage = {}
    reply = ""
    reset = None
    for line in text.splitlines():
        try:
            frame = json.loads(line)
        except ValueError:
            continue
        if not isinstance(frame, dict):
            continue
        if frame.get("type") == "turn.completed":
            usage = frame.get("usage") or {}
        if frame.get("type") in ("turn.failed", "error"):
            error = frame.get("error") or frame
            reset = reset_time(str(error.get("message"))) or reset
        payload = frame.get("payload") or {}
        if reviewer and payload.get("kind") == "run_usage":
            rows = payload.get("models", [])
            for field in ("input_tokens", "output_tokens"):
                values = [number(m.get(field)) for m in rows]
                usage[field] = sum(values) if values and None not in values else None
        if reviewer and payload.get("kind") == "run_terminal":
            if payload.get("terminal") == "completed":
                reply = payload.get("text") or ""
            else:
                reset = reset_time(str(payload.get("reason"))) or reset
    decision = re.search(r"(?m)^VERDICT (PASS|FAIL)\b", reply)
    return {"verdict": decision[1] if decision else None, "reset": reset,
            "input_tokens": number(usage.get("input_tokens")),
            "output_tokens": number(usage.get("output_tokens"))}, reply[:8192]


def stage(path):
    os.umask(0o077)
    request = json.loads(read(path/"request"))
    rc, text = run(request["args"], stdin=request["stdin"], env=SAFE, seconds=480)
    outcome, reply = parse(text, request["reviewer"])
    outcome["rc"] = rc
    if reply:
        save(path/"findings", reply)
    save(path/"outcome", json.dumps(outcome))


if __name__ == "__main__":
    stage(Path(sys.argv[1]))
