"""Road A. Only the installed CLI schedules work. The observer never retries a turn."""
import contextlib
import json
import os
from pathlib import Path
import re
import sqlite3
import time

import fixture
from common import (BUS, commit, digest, git, interrupt, main_pid, read, remaining, run,
                    runner_unit, save)
from project import SPECS, brief, seed


def extract(text, prefix):
    found = re.search(r"\b" + prefix + r"_[a-f0-9]{32}\b", text)
    if not found:
        raise ValueError("missing identifier")
    return found[0]


def agent_in(worktree, drill):
    # The session host can outlive, or be in another scope than, the runner.
    # Match the fresh private seat's directory inode, then the sandbox argv.
    matches = []
    with os.scandir("/proc") as procs:
        for n, entry in enumerate(procs):
            if n >= 32768:
                raise ValueError("process scan limit")
            if not entry.name.isdecimal() or int(entry.name) <= 1:
                continue
            try:
                if not os.path.samefile(worktree, entry.path+"/cwd"):
                    continue
                args = read(entry.path+"/cmdline", 65536).split("\0")
                if "app-server" in args and "/opt/wefton/codex" in args[:4]:
                    matches.append(int(entry.name))
            except OSError:
                continue
    if drill and not (worktree/".partial").exists():
        return None
    return matches[0] if len(matches) == 1 else None


def usage(report):
    result = {}
    for row in report["rows"]:
        vendor = row["group"]
        if vendor not in ("openai.codex", "meta.muse"):
            raise ValueError("unexpected vendor")
        result[vendor] = {k: row.get(k) if type(row.get(k)) is int and row[k] >= 0
                          and not row.get(k+"_estimated") else None
                          for k in ("turns", "input_tokens", "output_tokens")}
        result[vendor]["plan_percent"] = None
    return result


class Wefton:
    def __init__(self, session):
        self.s = session
        self.base = session.root/"A"
        self.repo = self.base/"sample"
        self.data = self.base/"data" if session.drill else session.args.data
        self.actor = "human:proofrun"
        self.project = None
        self.active = False
        home = self.base/"home" if session.drill else Path.home()
        self.env = dict(BUS, HOME=str(home), WEFTON_RUNNER_AUTO_START="0", WEFTON_LANG="en")
        if session.drill:
            self.env["WEFTON_TEST_FETCH_TABLE"] = "loopback-only"

    def cli(self, *words, optional=False):
        flags = ["--project", self.project] if self.project else []
        rc, text = run([self.s.args.wefton, *words, "--data-dir", self.data,
                        "--actor", self.actor, *flags], env=self.env, cwd=self.repo, seconds=60)
        if rc or words[:2] != ("runner", "status"):
            self.s.event("command", command=" ".join(words[:2]), rc=rc)
        if rc and not optional:
            raise RuntimeError(f"wefton {words[0]} {words[1]} exited {rc}")
        return text

    def rows(self, collection):
        db = self.data/"projects"/self.project/"wefton.db"
        with contextlib.closing(sqlite3.connect(db.as_uri()+"?mode=ro", uri=True, timeout=2)) as c:
            c.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, 2 << 20)
            rows = c.execute("SELECT id,body FROM records WHERE collection=? LIMIT 257",
                             (collection,))
            result = {}
            for key, body in rows:
                if len(result) >= 256:
                    raise ValueError("record limit")
                result[key] = json.loads(body)
            return result

    def spawn(self, role, name, reviewer=False):
        try:
            seats = self.rows("agents")
        except sqlite3.OperationalError as exc:
            # The first spawn creates the project database.
            if role != "leader" or exc.sqlite_errorcode != sqlite3.SQLITE_CANTOPEN:
                raise
            seats = {}
        for seat, row in seats.items():
            if row.get("name") == name and row.get("role") == role:
                return seat
        runtime, model, effort = self.s.pair(reviewer)
        sender = [] if role == "leader" else ["--from", self.leader]
        return extract(self.cli("agent", "spawn", "--role", role, "--name", name,
                                "--runtime", runtime, "--model", model, "--effort", effort,
                                "--seat", *sender), "agent")

    def start(self):
        self.active = True
        self.cli("runner", "start", "--daemon", "--interval", "0.5")

    def stop(self):
        if self.active:
            self.cli("runner", "stop")
            self.active = False

    def setup(self):
        ready = self.s.matching("ready")
        if ready:
            row = ready[0]
            self.project, self.leader = row["project"], row["leader"]
            self.unit = runner_unit(self.data, self.project)
            self.actor = "agent:"+self.leader
            self.reviewer, self.base_id = row["reviewer"], row["base"]
            self.tasks = {e["name"]:(e["task"], e["worker"]) for e in self.s.matching("submitted")}
            self.active = main_pid(self.unit) > 1
            if not self.active:
                self.start()
            return
        self.base.mkdir(exist_ok=True)
        if self.s.drill and not (self.data/"wefton.db").exists():
            fixture.setup(self.base, self.s.args.wefton)
        else:
            self.repo.mkdir(exist_ok=True)
        git(self.repo, "init", "-q", "-b", "main")
        seed(self.repo)
        if git(self.repo, "status", "--porcelain"):
            commit(self.repo)
        self.base_id = git(self.repo, "rev-parse", "HEAD")
        text = self.cli("project", "open", "--repo", self.repo, "--main-branch", "main")
        self.project = extract(text, "(?:project|proj)")
        self.cli("settings", "set", "review.diversity", "off" if self.s.drill else "require")
        self.cli("settings", "set", "review.mode", "standard")
        self.unit = runner_unit(self.data, self.project)
        self.leader = self.spawn("leader", "lead")
        self.cli("leader", "acquire", "--agent", self.leader, "--ttl", "14400")
        self.actor = "agent:"+self.leader
        budget = {"runtimes": {k: {"max_turns": v} for k, v in self.s.caps.items()}}
        self.cli("project", "limits", "set", "budget="+json.dumps(budget),
                 "heartbeat_s=2", "review.start_retry_s=1", "runtimes.auto_update=false",
                 "runtimes.wefton_release_check=false", "session.max_turn_minutes.worker=8",
                 "session.max_turn_minutes.reviewer=8")
        self.reviewer = self.spawn("reviewer", "critic", True)
        self.tasks = {}
        for name in SPECS:
            path = self.base/(name+".md")
            save(path, brief(name))
            worker = self.spawn("worker", "desk"+name)
            task = extract(self.cli("task", "create", "--tier", "T2", "--brief-file", path,
                                    "--request-id", "create-"+name), "task")
            self.tasks[name] = task, worker
            self.s.event("submitted", name=name, task=task, worker=worker)
        self.s.event("ready", project=self.project, leader=self.leader, reviewer=self.reviewer,
                     base=self.base_id)
        self.start()

    def fault(self, name, worktree):
        crash = name == "charges"
        ids = interrupt(self.unit, (self.data, self.project, "runner"), lambda _: agent_in(worktree, self.s.drill),
                        crash, self.stop, lambda: self.s.partial(name, worktree))
        if ids:
            if not crash:
                self.start()
            self.s.event("crash" if crash else "restart", name=name, pids=ids)
        return ids

    def decisions(self):
        # A FAIL can move straight to rework between two polls. Replay by
        # immutable request id, independent of the current state or tip.
        records = self.rows("review-records")
        seen = {event["id"] for event in self.s.matching("review")}
        pending = [(digest(k), v) for k,v in records.items() if digest(k) not in seen]
        if pending:
            requests = self.rows("messages")
            names = {task:name for name,(task, _) in self.tasks.items()}
            for key, row in sorted(pending, key=lambda pair: pair[1].get("report_revision") or 0):
                request = (row.get("artifact") or {}).get("id")
                name = names.get(requests.get(request, {}).get("task_id"))
                verdict = row.get("verdict")
                if name and verdict in ("FAIL","PASS"):
                    self.s.event("review", name=name, id=key, verdict=verdict)
        return records.values()

    def perform(self, name):
        task, worker = self.tasks[name]
        if not self.rows("tasks")[task].get("assignee"):
            self.cli("agent", "ask", "--tier", "T2", "--agent", worker, "--task", task,
                     "--request-id", "ask-"+name)
        worktree = Path(self.rows("agents")[worker]["worktree"])
        if not worktree.is_relative_to(self.data/"worktrees"/self.project):
            raise ValueError("unexpected worktree")
        pending = (name in ("charges", "stock")
                   and not any(e.get("name")==name for e in self.s.matching("restart")+self.s.matching("crash")))
        review = False
        last = None
        deadline = time.monotonic() + (100 if self.s.drill else 2700)
        next_poll = 0
        while time.monotonic() < deadline:
            time.sleep(remaining(.25 if pending else .6))
            row = self.rows("tasks")[task]
            state, tip = row["state"], row.get("tip")
            decisions = self.decisions() if review else ()
            if last != (state, tip):
                self.s.event("state", name=name, state=state if state in
                             ("ASSIGNED","REPORTED","OPEN","BLOCKED","FAILED","CLOSED","REWORK","REWORK_REQUIRED") else "other")
                last = state, tip
            if time.monotonic() >= next_poll and (not pending or not self.s.drill):
                next_poll = time.monotonic() + (2 if self.s.drill else 10)
                status = json.loads(self.cli("runner", "status", "--json"))
                for hold in status.get("quota_holds", []):
                    self.s.observe_hold(hold.get("pool"), hold.get("next_eligible_ms"))
            if pending and state == "ASSIGNED" and self.fault(name, worktree):
                pending = False
            if state == "REPORTED" and tip:
                if not review:
                    if not row.get("reviewRequestMessageId"):
                        self.cli("review", "assign", "--task", task, "--reviewer", self.reviewer)
                    review = True
                for decision in decisions:
                    if (decision.get("verdict") == "PASS"
                            and row.get("reviewRequestMessageId")
                            and (decision.get("artifact") or {}).get("id") == row["reviewRequestMessageId"]
                            and decision.get("reviewedOid") == tip
                            and decision.get("reviewer_agent_id") == self.reviewer):
                        repairs = row.get("reworkRound", 0)
                        return self.s.delivery(name, worktree, self.base_id, tip, "PASS",
                                               repairs, row.get("reportRevision", 1)-1-repairs)
            if row.get("blocked") or state in ("FAILED", "BLOCKED", "CLOSED"):
                break
        return None

    def finish(self):
        self.stop()
        if not self.project:
            return {}
        if self.s.matching("ready"):
            self.decisions()
        stats = usage(json.loads(self.cli("usage", "report", "--group-by", "runtime",
                                          "--json", optional=True)))
        # A dead process can have an admission but no vendor answer. Preserve
        # the known subset separately. Never fill a missing counter with zero.
        seen = {e["id"] for e in self.s.matching("receipt")}
        for row in self.rows("host-run-records").values():
            if row.get("action") != "send_turn":
                continue
            key = digest(row["turnId"])
            if key in seen:
                continue
            seen.add(key)
            vendor, model, effort = self.s.pair(row.get("agentId")==self.reviewer)
            matched = (row["runtimeId"], row.get("model"), row.get("effort")) == (vendor, model, effort)
            fields = {}
            for field, raw in (("input_tokens","tokensIn"), ("output_tokens","tokensOut")):
                value = row.get(raw)
                if row.get("tokensSource")==vendor and type(value) is int and value>=0:
                    fields[field] = value
            self.s.event("receipt", id=key, vendor=vendor, matched=matched, **fields)
        for vendor, totals in stats.items():
            for field in ("input_tokens", "output_tokens"):
                values = [e[field] for e in self.s.matching("receipt")
                          if field in e and e["vendor"]==vendor]
                totals["recorded_"+field] = sum(values) if values else None
        return stats
