#!/usr/bin/env python3
"""Raw ACP probe for the real-program run (no quota).

Speaks ACP directly to one real CLI (grok or copilot) with a signed-in
account: initialize, session/new (authenticating with cached_token first
when session/new asks for it), then exit. It NEVER sends session/prompt,
so it uses no quota; a session/new-only run confirmed that.

Usage:
  acp_probe.py --runtime grok|copilot --bin <cli> [--leader-sock <path>] -- <acp argv...>

Example:
  acp_probe.py --runtime grok --bin grok -- agent --no-leader stdio

Prints one JSON document to stdout; progress goes to stderr.
"""
import json
import os
import selectors
import subprocess
import sys
import tempfile
import time

BOUNDS = 180


def parse_argv(args):
    runtime = None
    binary = None
    leader_sock = None
    rest = []
    it = iter(range(len(args)))
    dashdash = False
    for i in it:
        arg = args[i]
        if dashdash:
            rest.append(arg)
        elif arg == "--":
            dashdash = True
        elif arg == "--runtime":
            runtime = args[next(it)]
        elif arg == "--bin":
            binary = args[next(it)]
        elif arg == "--leader-sock":
            leader_sock = args[next(it)]
        else:
            raise SystemExit(f"unknown argument: {arg}")
    if runtime not in ("grok", "copilot") or not binary or not rest:
        raise SystemExit("usage: acp_probe.py --runtime grok|copilot --bin <cli> [--leader-sock <p>] -- <acp argv...>")
    return runtime, binary, leader_sock, rest


def log(text):
    print(f"[probe] {text}", file=sys.stderr, flush=True)


class Agent:
    def __init__(self, argv):
        # Unbuffered bytes with our own line buffer: a text-mode
        # readline would swallow a notification and the response in
        # one pipe read and the next select() would hang although the
        # response is already in memory.
        self.child = subprocess.Popen(
            argv,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            bufsize=0,
        )
        self.next_id = 0
        self.sel = selectors.DefaultSelector()
        self.sel.register(self.child.stdout, selectors.EVENT_READ)
        self.pending = bytearray()

    def readline(self, method, end, timeout):
        while True:
            cut = self.pending.find(b"\n")
            if cut >= 0:
                line = bytes(self.pending[: cut + 1])
                del self.pending[: cut + 1]
                return line.decode("utf-8", "replace")
            # Only read when the agent has bytes, with what is left
            # of the bound; after select() says ready, os.read cannot
            # block (it returns b"" at end of file).
            ready = self.sel.select(timeout=max(0.0, end - time.time()))
            if not ready:
                raise RuntimeError(f"{method}: no answer within {timeout}s")
            chunk = os.read(self.child.stdout.fileno(), 65536)
            if not chunk:
                raise RuntimeError(f"{method}: agent closed stdout")
            self.pending += chunk

    def call(self, method, params, timeout=BOUNDS):
        assert method != "session/prompt", "the probe must never send a prompt"
        self.next_id += 1
        rid = self.next_id
        line = json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        self.child.stdin.write((line + "\n").encode("utf-8"))
        self.child.stdin.flush()
        end = time.time() + timeout
        while time.time() < end:
            answer = self.readline(method, end, timeout)
            try:
                message = json.loads(answer)
            except json.JSONDecodeError:
                continue
            if message.get("id") == rid:
                return message
            # Notifications and answers to agent-initiated calls pass by.
        raise RuntimeError(f"{method}: no answer within {timeout}s")

    def close(self):
        try:
            self.sel.close()
        except Exception:
            pass
        try:
            self.child.stdin.close()
        except BrokenPipeError:
            pass
        try:
            self.child.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.child.kill()


def version_line(binary):
    try:
        out = subprocess.run([binary, "--version"], capture_output=True, text=True, timeout=60)
    except (OSError, subprocess.TimeoutExpired) as err:
        return f"<unreadable: {err}>"
    first = (out.stdout + "\n" + out.stderr).strip().splitlines()
    return first[0] if first else "<empty>"


def main():
    runtime, binary, leader_sock, acp_argv = parse_argv(sys.argv[1:])
    if runtime == "grok":
        os.environ["GROK_DISABLE_AUTOUPDATER"] = "1"
    report = {
        "runtime": runtime,
        "bin": binary,
        "argv": acp_argv,
        "version_line": version_line(binary),
        "auth_methods": None,
        "authenticated_via": None,
        "session_new": None,
        "session_new_error": None,
        "models_key_present": None,
        "model_ids": [],
        "effort_levels": [],
        "modes": [],
        "steering_supported": None,
        "prompt_sent": False,
    }
    if leader_sock:
        report["leader_sock_before"] = os.path.exists(leader_sock)
    started = time.time()
    agent = Agent([binary] + acp_argv)
    try:
        log("initialize")
        init = agent.call("initialize", {
            "protocolVersion": 1,
            "clientCapabilities": {"fs": {"readTextFile": True}, "terminal": True},
            "clientInfo": {"name": "real-run-probe", "version": "1"},
        })
        result = init.get("result", {})
        report["auth_methods"] = result.get("authMethods")
        meta = result.get("_meta", {})
        steering = (meta.get("steering") or {})
        report["steering_supported"] = steering.get("supported")
        with tempfile.TemporaryDirectory(prefix="real-run-probe-") as cwd:
            params = {"cwd": cwd, "mcpServers": []}
            log("session/new")
            answer = agent.call("session/new", params)
            if "error" in answer and answer["error"].get("code") == -32000:
                methods = result.get("authMethods") or []
                cached = [m for m in methods if m.get("id") == "cached_token"]
                if not cached:
                    # Signed out with no cached_token to retry: record it
                    # and fall through so the report is still printed.
                    report["session_new_error"] = answer["error"]
                    answer = None
                else:
                    log("authenticate cached_token, then session/new again")
                    agent.call("authenticate", {"methodId": "cached_token"})
                    report["authenticated_via"] = "cached_token"
                    answer = agent.call("session/new", params)
            if answer is None:
                pass
            elif "error" in answer:
                report["session_new_error"] = answer["error"]
            else:
                new = answer.get("result", {})
                report["session_new"] = new
                report["models_key_present"] = "models" in new
                models = new.get("models") or []
                if isinstance(models, dict):
                    models = models.get("availableModels") or []
                report["model_ids"] = [m.get("modelId", m) if isinstance(m, dict) else m for m in models]
                top_modes = new.get("modes")
                if isinstance(top_modes, dict):
                    top_modes = top_modes.get("availableModes") or []
                if isinstance(top_modes, list):
                    report["modes"] = [m.get("id", m) if isinstance(m, dict) else m for m in top_modes]
                for key in ("configOptions", "sessionOptions", "options"):
                    options = new.get(key)
                    if isinstance(options, list):
                        for option in options:
                            # Same rule as the one list parser: the id
                            # is "id", else the legacy "optionId";
                            # values come from "options", "values" or
                            # "enum".
                            oid = (option.get("id") or option.get("optionId") or "")
                            values = []
                            for key in ("options", "values", "enum"):
                                values += option.get(key) or []
                            names = [v.get("value", v) if isinstance(v, dict) else v for v in values]
                            if "effort" in oid.lower():
                                report["effort_levels"] = names
                                report["effort_option_id"] = oid
                            if oid.lower() in ("mode", "modes"):
                                report["modes"] = names
    finally:
        agent.close()
    report["elapsed_s"] = round(time.time() - started, 1)
    if leader_sock:
        report["leader_sock_after"] = os.path.exists(leader_sock)
    json.dump(report, sys.stdout, indent=1, ensure_ascii=False)
    print()


if __name__ == "__main__":
    main()
