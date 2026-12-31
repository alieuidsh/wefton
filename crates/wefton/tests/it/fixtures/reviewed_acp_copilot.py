#!/usr/bin/python3 -I
"""Local ACP server for the retained Copilot and Grok catalog fixtures."""
import json
import time
import sys
import os

if "--version" in sys.argv:
    # The version probe runs the binary through /proc/self/fd, so the
    # role is baked into this file, never read from argv[0].
    print("GitHub Copilot CLI 1.0.0.")
    sys.exit(0)

def send(**message):
    print(json.dumps(dict(jsonrpc="2.0", **message)), flush=True)

name = "copilot-acp"
# The sandbox launch carries the full safe form: the agent always runs
# the installed binary, never a newer download; no built-in MCP servers
# see the token; logs stay in the session state dir; repo custom
# instructions are not loaded.
# Probes open with the base argv; turns inside the sandbox carry the
# profile's sandboxed_args. Both exact forms are pinned, nothing else.
assert sys.argv[1:] in (
    ["--acp", "--no-auto-update", "--disable-builtin-mcps",
     "--log-dir", "/var/lib/wefton-state",
     "--no-custom-instructions"],
    ["--acp", "--allow-all", "--no-auto-update", "--disable-builtin-mcps",
     "--log-dir", "/var/lib/wefton-state",
     "--no-custom-instructions"],
)
home = os.environ.get("COPILOT_HOME", "")
config = os.path.join(home, "config.json") if home else ""
signed_in = True
if config and os.path.isfile(config):
    # The session's own home holds a copy of the sign-in file: a renewal
    # replaces it and comes back to the person's file when the launch has
    # ended; a signed-out file refuses the session.
    with open(config) as f:
        held = json.load(f)
    signed_in = held.get("token") != "signed-out"
    # A vendor renews only a token that is about to end.
    if held.get("expires_at", 0) - time.time() < 300:
        held["bound"] = held.get("bound", 0) + 1
        held["expires_at"] = int(time.time()) + 3600
    with open(config + ".next", "w") as f:
        json.dump(held, f)
    os.replace(config + ".next", config)
loaded=False
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    method = request["method"]
    result = {}
    if method == "initialize":
        result = dict(protocolVersion=1, agentInfo=dict(name=name, version="1.0.0"),
                      agentCapabilities=dict(loadSession=True))
    elif method == "session/new":
        if name == "copilot-acp" and not signed_in:
            send(id=request["id"], error=dict(code=-32000, message="Sign in required"))
            continue
        result = dict(sessionId=name, models=dict(availableModels=[dict(modelId="m-a"),dict(modelId="m-b")],currentModelId="m-b"))
    elif method == "session/load":
        assert request["params"]["sessionId"] == name
        loaded=True
    elif method == "session/prompt":
        update = dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text=name + ("-resumed" if loaded else "")))
        send(method="session/update", params=dict(sessionId=name, update=update))
        result = dict(stopReason="end_turn")
    send(id=request["id"], result=result)
