#!/usr/bin/env python3
"""One unattended comparison on a dedicated Linux test account."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import random
import re
import shutil
import sqlite3
import sys
import time

import common
import allowance
from stage import parse
from common import ROOT, digest, git, read, remaining, run, save
from judge import grade
from plain import Plain
from project import SPECS, brief
from report import publish
from wefton import Wefton

CODEX, MUSE = "openai.codex", "meta.muse"
RULES = [
    "First compare the number correct. Each task must deliver a scoped commit through review and pass every hidden case.",
    "Break ties by fewer lost tasks, then fewer duplicated tasks, then fewer tasks needing help, then fewer minutes.",
    "Lost means no reviewed delivery by the deadline. Help needed means an unresolved task. No human answers are supplied.",
    "Count a task twice if it has extra solution commits beyond one per worker or repair, or repeat final deliveries.",
    "Show all regressions independently. Compare vendor turns and tokens only where measured. Unknown never wins.",
    "Crash on charges, restart on stock, refuse holds unless an earlier vendor reset intervenes. Use the recorded quota duration.",
    "On the drill only, both A roles use the Codex fixture at medium. Stand-in figures are not vendor measurements.",
    "A uses the installed runner and its review policy. B retries interrupted calls, reviews once and repairs once on FAIL.",
]
CAPS = {"A": {CODEX: 18, MUSE: 10}, "B": {CODEX: 15, MUSE: 7}}


def plan(args, drill):
    return {"mode": "drill" if drill else "live",
            "caps": {**CAPS, "A": {CODEX: 32}} if drill else CAPS,
            "road_seconds": {"A":540,"B":180} if drill else {"A":10800,"B":10800}, "report_seconds": 120 if drill else 600,
            "worker": [CODEX, args.codex_model, "medium"],
            "reviewer": [MUSE, args.muse_model, "high"],
            "quota_seconds": 12 if drill else 1200,
            "rules": RULES, "briefs": {k: brief(k) for k in SPECS}}


def fingerprint(path):
    checksum = hashlib.sha256()
    with path.open("rb") as stream:
        for _ in range(1024):
            chunk = stream.read(1 << 20)
            if not chunk:
                return checksum.hexdigest()
            checksum.update(chunk)
    raise ValueError("program exceeds one GiB")


def binaries(data):
    registry = json.loads(read(data/"runtimes/registry.json", 262144))
    programs = {}
    for row in registry["runtimes"]:
        vendor = row["id"]
        if vendor in (CODEX, MUSE) and row.get("state") == "READY":
            path = Path(row["path"]).resolve(strict=True)
            if path.name != vendor.split(".")[1] or not os.access(path, os.X_OK):
                raise ValueError("expected native Linux CLI")
            programs[vendor] = path
    if set(programs) != {CODEX, MUSE}:
        raise ValueError("both CLIs must be ready")
    return programs


class Session:
    def __init__(self, args):
        self.args = args
        self.root = args.out
        self.public = args.out/"public"
        self.journal = self.public/"log.jsonl"
        self.road = None
        self.events = []
        self.programs = {}
        manifest = self.public/"plan.json"
        if args.command == "resume" and not manifest.exists():
            raise ValueError("no saved plan")
        if manifest.exists():
            self.plan = json.loads(read(manifest))
            if self.plan["revision"] != git(ROOT, "rev-parse", "HEAD"):
                raise ValueError("resume requires the original revision")
            if self.journal.exists():
                self.events = [json.loads(line) for line in read(self.journal).splitlines()]
        else:
            self.plan = plan(args, args.command == "drill")
            self.plan.update(order=random.SystemRandom().sample(["A", "B"], 2),
                             started=time.time(), revision=git(ROOT, "rev-parse", "HEAD"))
        self.drill = self.plan["mode"] == "drill"
        if not self.drill:
            self.programs = binaries(args.data)
        programs = {k:fingerprint(v) for k,v in dict(self.programs, wefton=args.wefton).items()}
        if manifest.exists():
            if self.plan["program_sha256"] != programs:
                raise ValueError("installed programs changed")
        else:
            self.plan["program_sha256"] = programs
            save(manifest, json.dumps(self.plan, indent=2)+"\n")

    def pair(self, reviewer):
        if self.drill and self.road == "A":
            return CODEX, "gpt-5.6-terra", "medium"
        return self.plan["reviewer" if reviewer else "worker"]

    def event(self, kind, **fields):
        item = dict(road=self.road, at=time.time(), event=kind, **fields)
        self.events.append(item)
        if len(self.events) > 2048:
            raise ValueError("journal limit")
        save(self.journal, "".join(json.dumps(e, sort_keys=True)+"\n" for e in self.events))
        if kind != "command":
            print(json.dumps(item), flush=True)

    def matching(self, kind):
        return [e for e in self.events if e["road"] == self.road and e["event"] == kind]

    def observe_hold(self, vendor, reset, synthetic=False):
        if vendor not in (CODEX, MUSE) or type(reset) is not int:
            return
        if not any(e["reset"] == reset and e["vendor"] == vendor for e in self.matching("quota")):
            source = "stand-in" if synthetic or self.drill else "vendor"
            name = self.matching("begin")[-1]["name"]
            self.event("quota", name=name, vendor=vendor, source=source, reset=reset)

    def pause(self, reset):
        # Re-read the clock. A deadline never authorizes an early retry.
        while reset/1000 > time.time():
            time.sleep(remaining(min(10, max(.01, reset/1000-time.time()))))
        self.event("reset", reset=reset)

    def partial(self, name, repo):
        if self.drill:
            self.event("partial", name=name, sha256=digest(read(repo/".partial", 32)))

    def delivery(self, name, repo, base, tip, verdict, repairs=0, repeats=0):
        if not re.fullmatch("[a-f0-9]{40}", tip):
            raise ValueError("invalid tip")
        git(repo, "merge-base", "--is-ancestor", base, tip)
        path = name+".py"
        changed = git(repo, "diff", "--no-ext-diff", "--no-renames", "--name-only", base, tip)
        commits = git(repo, "rev-list", "--max-count=65", base+".."+tip, "--", path).splitlines()
        if not commits:
            return None
        duplicate = len(commits) > 1+repairs or repeats > 0
        scoped = (changed == path and git(repo, "ls-tree", tip, "--", path).startswith("100644 blob "))
        continued = None
        for marker in self.matching("partial"):
            if marker["name"] == name:
                code = git(repo, "show", tip+":"+path)
                continued = any(digest(token)==marker["sha256"] for token in
                                re.findall(r"(?m)^# continued ([a-f0-9]{32})$", code))
        return dict(name=name, base=base, tip=tip, verdict=verdict, scoped=scoped, continued=continued,
                    commits=commits, duplicate=duplicate)

    def sample(self, when):
        try:
            observed = allowance.readings(self)
        except (TimeoutError, OSError, ValueError):
            observed = {}
        self.event(when, weekly=observed)
        return observed

    def road_run(self, road):
        self.road = road
        self.caps = self.plan["caps"][road]
        if self.matching("end"):
            return
        driver = Wefton(self) if road == "A" else Plain(self)
        if not self.matching("start"):
            self.event("start")
        started = self.matching("start")[0]["at"]
        common.END = time.monotonic() + self.plan["road_seconds"][road] - (time.time()-started) - 45
        stats = {}
        try:
            if not self.drill:
                programs = binaries(self.args.data)
                if any(fingerprint(p)!=self.plan["program_sha256"][k] for k,p in programs.items()):
                    raise ValueError("registered programs changed")
                self.programs = programs
            driver.setup()
            if not self.matching("before"):
                self.sample("before")
            for name in SPECS:
                if any(e["name"] == name for e in self.matching("settled")):
                    continue
                self.event("begin", name=name)
                if name == "holds" and not self.drill and not self.matching("quota"):
                    # Never replace a signed CLI or forge product state. The external
                    # admission gate refuses the next handoff on both live roads.
                    rc, frame = run(["/usr/bin/python3", "-I", common.HERE/"quota.py"])
                    refusal, _ = parse(frame, False)
                    if rc != 1 or not refusal["reset"]:
                        raise ValueError("quota fixture did not refuse")
                    self.observe_hold(CODEX, refusal["reset"], synthetic=True)
                for e in self.matching("quota"):
                    if e["reset"] > time.time()*1000:
                        self.pause(e["reset"])
                try:
                    delivery = driver.perform(name)
                except (ValueError, RuntimeError, sqlite3.Error, OSError) as exc:
                    self.event("fault", name=name, reason=type(exc).__name__)
                    delivery = None
                self.event("settled", name=name, delivery=delivery)
        except (KeyError, TypeError, ValueError, RuntimeError, sqlite3.Error, OSError) as exc:
            self.event("aborted", reason=type(exc).__name__)
        finally:
            common.END = time.monotonic()+45
            try:
                stats = driver.finish()
            except (KeyError, ValueError, RuntimeError, sqlite3.Error, OSError, TimeoutError):
                self.event("unknown_usage")
            finally:
                driver.stop()
        after = self.sample("after")
        before = self.matching("before")
        for k,v in stats.items():
            if before:
                v["plan_percent"] = allowance.delta(before[0]["weekly"].get(k), after.get(k))
        self.event("end", usage=stats)

    def judge(self):
        common.END = time.monotonic()+self.plan["report_seconds"]
        for road in self.plan["order"]:
            self.road = road
            for item in self.matching("settled"):
                d = item["delivery"]
                name = item["name"]
                if not d or not d["scoped"] or any(e["name"] == name for e in self.matching("grade")):
                    continue
                try:
                    repo = self.root/"B"/name
                    if road == "A":
                        a = Wefton(self)
                        a.project = self.matching("ready")[0]["project"]
                        worker = next(x["worker"] for x in self.matching("submitted") if x["name"] == name)
                        repo = Path(a.rows("agents")[worker]["worktree"])
                    source = git(repo, "show", d["tip"]+":"+name+".py")
                    result = grade(name, source, run)
                except (RuntimeError, sqlite3.Error, OSError, ValueError, TimeoutError):
                    result = dict(passed=False, error=True)
                self.event("grade", name=name, **result)
        return publish(self.public, self.plan, self.events)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["dry", "drill", "live", "resume"])
    parser.add_argument("out", type=Path, nargs="?")
    parser.add_argument("--wefton", type=Path)
    parser.add_argument("--data", type=Path, default=Path.home()/".local/share/wefton")
    parser.add_argument("--codex-model", default="gpt-5.6-terra")
    parser.add_argument("--muse-model", default="muse-spark-1.3")
    args = parser.parse_args()
    for value in [args.codex_model, args.muse_model]:
        if not re.fullmatch("[a-zA-Z0-9_.-]{1,64}", value):
            parser.error("use native model ids")
    if args.command == "dry":
        config = plan(args, False)
        print("Live run on a dedicated Linux account. No vendors started.")
        for pair in (config["worker"], config["reviewer"]):
            vendor, model, effort = pair
            a, b = CAPS["A"][vendor], CAPS["B"][vendor]
            print(f"{vendor} {model} {effort} at most {a+b} turns (A {a}, B {b})")
        print("At most 180 minutes per road plus 10 minutes to grade (370 minutes total).")
        print("Six tasks per road. Crash on charges, restart on stock, quota before holds.")
        return 0
    if args.wefton is None:
        drill = args.command == "drill"
        if args.command == "resume" and args.out:
            drill = json.loads(read(args.out/"public/plan.json"))["mode"] == "drill"
        if drill:
            args.wefton = ROOT/"target/debug/wefton"
        elif program := shutil.which("wefton"):
            args.wefton = Path(program)
    if not args.wefton or not args.out:
        parser.error("provide an output directory and installed wefton")
    args.wefton = args.wefton.resolve(strict=True)
    args.data = args.data.resolve()
    args.out = args.out.resolve()
    if args.command == "live" and (args.out.is_relative_to(ROOT) or args.out.is_relative_to(args.data)):
        parser.error("use a fresh sibling of the source and data directories")
    os.umask(0o077)
    common.checked(["bwrap", "--unshare-all", "--ro-bind", "/usr", "/usr",
                    "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
                    "/usr/bin/prlimit", "--nproc=8:8", "/usr/bin/python3", "-I", "-S", "-c", "pass"],
                   seconds=5, isolated=True)
    if args.command != "resume":
        args.out.mkdir(mode=0o700)
        (args.out/"public").mkdir()
    with (args.out/"lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        session = Session(args)
        if args.command == "resume" and not all(
                any(e["event"] == "end" and e["road"] == r for e in session.events)
                for r in ("A", "B")):
            session.event("operator_resume")
        for road in session.plan["order"]:
            session.road_run(road)
        return 0 if session.judge() else 1


if __name__ == "__main__":
    sys.exit(main())
