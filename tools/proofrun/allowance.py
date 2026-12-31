"""Plan shares require two fresh readings in the same vendor window."""
import json
import time

from common import BUS, run
from pathlib import Path


def weekly(snapshot, now):
    result = {}
    for row in snapshot.get("runtimes", []):
        vendor = row.get("runtime")
        if vendor not in ("openai.codex", "meta.muse") or row.get("unreadable"):
            continue
        for w in row.get("windows", []):
            if w.get("window") not in ("weekly", "week", "7d", "10080m"):
                continue
            measured, reset = w.get("measuredAtUnixSeconds"), w.get("resetAtUnixSeconds")
            used = w.get("usedPercent")
            if (type(used) in (int,float) and 0 <= used <= 100 and type(measured) is int
                    and type(reset) is int and 0 <= now-measured <= 60 and now < reset):
                result[vendor] = {"at":measured, "reset":reset, "percent":used}
    return result


def readings(session):
    if session.drill:
        return {}
    rc, text = run([session.args.wefton, "usage", "status", "--json", "--actor",
                    "human:proofrun", "--data-dir", session.args.data], seconds=15,
                   env=dict(BUS, HOME=str(Path.home()), WEFTON_RUNNER_AUTO_START="0"))
    return {} if rc else weekly(json.loads(text), time.time())


def delta(first, last):
    if (first and last and first["at"] < last["at"] and first["reset"] == last["reset"]
            and first["percent"] <= last["percent"]):
        return round(last["percent"]-first["percent"], 6)
