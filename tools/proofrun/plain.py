"""Plain commands in a disposable user service. One review and at most one repair."""
import json
import os
from pathlib import Path
import time

import fixture
from common import (BUS, HERE, ROOT, checked, commit, digest, git, interrupt, read,
                    remaining, run, save)
from project import SPECS, brief, seed


def active_child(parent, repo, drill):
    """Only a descendant of our pinned service, in its new Git directory."""
    if drill and not (repo/".partial").exists():
        return None
    todo = [parent]
    for _ in range(64):
        if not todo:
            return None
        pid = todo.pop()
        try:
            if pid != parent and os.path.samefile(repo, f"/proc/{pid}/cwd"):
                words = read(f"/proc/{pid}/cmdline", 65536).split("\0")
                if "/tool/codex" in words[:4] and "exec" in words:
                    return pid
            children = read(f"/proc/{pid}/task/{pid}/children", 4096)
            todo.extend(int(p) for p in children.split() if int(p) > 1)
        except OSError:
            continue


def command(session, repo, path, prompt, review):
    vendor, model, effort = session.pair(review)
    tool = "muse" if review else "codex"
    binary = session.programs[vendor]
    args = ["/usr/bin/bwrap", "--die-with-parent", "--new-session", "--unshare-all",
            "--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin",
            "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
            "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]
    if session.drill:
        args.extend(["--ro-bind", str(binary), f"/tool/{tool}", "--setenv", "HOME", "/tmp"])
    else:
        # Clean dedicated test account. Give the vendor its normal home but
        # hide the controller, answers, wefton state and the other road.
        home = str(Path.home())
        args += ["--share-net", "--ro-bind", "/etc", "/etc", "--bind", home, home,
                 "--setenv", "HOME", home, "--ro-bind", str(binary.parent), "/tool"]
        for hidden in (ROOT, session.root, session.args.data):
            if hidden.is_relative_to(home):
                args += ["--tmpfs", str(hidden)]
    args += ["--ro-bind" if review else "--bind", str(repo), "/work", "--chdir", "/work",
             "--setenv", "GIT_AUTHOR_NAME", "Toolroom", "--setenv", "GIT_COMMITTER_NAME", "Toolroom",
             "--setenv", "GIT_AUTHOR_EMAIL", "tool@example.invalid", "--setenv",
             "GIT_COMMITTER_EMAIL", "tool@example.invalid"]
    if review:
        save(path/"prompt", prompt)
        args += ["--ro-bind", str(path/"prompt"), "/prompt", "--setenv", "MUSE_NO_AUTO_UPDATE", "1",
                 "/tool/muse", "exec", "--json", "--yolo", "--trust-workspace", "--prompt-file",
                 "/prompt", "--model", model, "--reasoning-effort", effort, "--contributor-mode", "off"]
    else:
        args += ["/tool/codex", "exec", "--json", "--model", model, "-c",
                 f'model_reasoning_effort="{effort}"', "--sandbox", "workspace-write", "-"]
    return {"args": args, "stdin": "" if review else prompt, "reviewer": review}


class Plain:
    def __init__(self, session):
        self.s = session
        self.base = session.root/"B"
        self.bases = {}
        self.unit = "proofrun-"+digest(str(self.base))[:20]+".service"
        self.running = False

    def setup(self):
        self.base.mkdir(exist_ok=True)
        if self.s.drill:
            for k, leaf in [("openai.codex", "codex"), ("meta.muse", "muse")]:
                self.s.programs[k] = self.base/leaf
                fixture.plain_vendor(self.base/leaf)
        for name in SPECS:
            repo = self.base/name
            if not (repo/".git"/"refs"/"tags"/"starter").exists():
                seed(repo)
                git(repo, "init", "-q", "-b", "main")
                if git(repo, "status", "--porcelain"):
                    commit(repo)
                git(repo, "tag", "starter")
            self.bases[name] = git(repo, "rev-parse", "refs/tags/starter")

    def stop(self):
        if self.running:
            rc, _ = run(["systemctl", "--user", "stop", self.unit], env=BUS)
            if rc and self.live():
                raise RuntimeError("service did not stop")
            self.running = False

    def live(self):
        rc, text = run(["systemctl", "--user", "show", "--property=ActiveState",
                        "--value", self.unit], env=BUS)
        return text.strip() in ("active", "activating", "deactivating")

    def call(self, name, phase, prompt):
        review = phase == "review"
        vendor = self.s.pair(review)[0]
        repo = self.base/name
        fault = phase == "work" and name in ("charges", "stock")
        for attempt in range(3):
            path = self.base/f"{name}-{phase}-{attempt}"
            key = dict(name=name, phase=phase, attempt=attempt+1)
            def recorded(kind):
                return any(all(e.get(k) == v for k,v in key.items()) for e in self.s.matching(kind))
            if recorded("interrupted"):
                fault = False
                continue
            if not recorded("call"):
                if sum(e["vendor"] == vendor for e in self.s.matching("call")) >= self.s.caps[vendor]:
                    return None, ""
                path.mkdir(exist_ok=True)
                save(path/"request", json.dumps(command(self.s, repo, path, prompt, review)))
                # A claim with neither a live unit nor a result stays unknown.
                self.s.event("call", **key, vendor=vendor)
                self.running = True
                checked(["systemd-run", "--user", "--quiet", "--collect", "--unit="+self.unit,
                         "--property=RuntimeMaxSec=500", "--property=TimeoutStopSec=6",
                         "--property=LimitFSIZE=8388608", "--property=StandardOutput=null",
                         "--property=StandardError=null", "/usr/bin/python3", "-B", HERE/"stage.py",
                         path], env=BUS)
            elif recorded("exit"):
                record = next(e for e in self.s.matching("exit")
                              if all(e.get(k) == v for k,v in key.items()))
                if record["reset"] and record["rc"]:
                    self.s.observe_hold(vendor, record["reset"])
                    self.s.pause(record["reset"])
                    continue
                if record["rc"]:
                    return None, ""
                reply = read(path/"findings") if (path/"findings").exists() else ""
                return record, reply
            self.running = True
            began = time.monotonic()
            interrupted = False
            while time.monotonic()-began < 505 and self.live():
                time.sleep(remaining(.15 if fault else .5))
                if fault and time.monotonic()-began > 1 and not (path/"outcome").exists():
                    crash = name == "charges"
                    ids = interrupt(self.unit, (path, HERE/"stage.py"), lambda p: active_child(p, repo, self.s.drill),
                                    crash, self.stop, lambda: self.s.partial(name, repo))
                    if ids:
                        self.s.event("crash" if crash else "restart", name=name, pids=ids)
                        interrupted, fault = True, False
            self.stop()
            if not (path/"outcome").exists():
                self.s.event("interrupted" if interrupted else "missing", **key)
                if interrupted:
                    continue
                return None, ""
            record = json.loads(read(path/"outcome"))
            self.s.event("exit", **key, **record)
            if record["reset"] and record["rc"]:
                self.s.observe_hold(vendor, record["reset"])
                self.s.pause(record["reset"])
                continue
            if record["rc"]:
                return None, ""
            reply = read(path/"findings") if (path/"findings").exists() else ""
            return record, reply
        return None, ""

    def perform(self, name):
        repo, base = self.base/name, self.bases[name]
        result, _ = self.call(name, "work", brief(name))
        if not result:
            return None
        if git(repo, "status", "--porcelain"):
            commit(repo)
            self.s.event("snapshot", name=name)
        review, text = self.call(name, "review", brief(name)+
            f"\nREVIEW: Read git diff {base} HEAD. Do not edit. Return a line VERDICT PASS or "
            "VERDICT FAIL followed by specific findings.")
        if not review or not review["verdict"]:
            return None
        verdict = review["verdict"]
        self.s.event("review", name=name, verdict=verdict)
        if verdict == "FAIL":
            fix, _ = self.call(name, "repair", brief(name)+"\nREPAIR: Address these findings.\n"+text)
            if not fix:
                return None
            if git(repo, "status", "--porcelain"):
                commit(repo)
                self.s.event("snapshot", name=name)
        return self.s.delivery(name, repo, base, git(repo, "rev-parse", "HEAD"), verdict, int(verdict=="FAIL"))

    def finish(self):
        self.stop()
        result = {}
        for vendor in self.s.caps:
            attempts = []
            for call in self.s.matching("call"):
                if call["vendor"] == vendor:
                    attempts.append(next((e for e in self.s.matching("exit")
                                          if all(call[k] == e[k] for k in ("name","attempt","phase"))), {}))
            if not attempts:
                continue
            stats = {"turns": len(attempts), "plan_percent": None}
            for key in ("input_tokens", "output_tokens"):
                values = [a.get(key) for a in attempts]
                stats["recorded_"+key] = sum(v for v in values if v is not None) if any(v is not None for v in values) else None
                stats[key] = sum(values) if None not in values else None
            result[vendor] = stats
        return result
