#!/usr/bin/python3 -I
"""Local ACP server for the retained Copilot and Grok catalog fixtures."""
import json
import sys
import os

if "--version" in sys.argv:
    # The version probe runs the binary through /proc/self/fd, so the
    # role is baked into this file, never read from argv[0].
    print("grok 1.0.0 (fixture)")
    sys.exit(0)

def send(**message):
    print(json.dumps(dict(jsonrpc="2.0", **message)), flush=True)

name = "grok-acp"
# The sandbox launch carries --no-leader: the agent never joins a shared
# leader process outside its sandbox through ~/.grok/leader.sock.
# Probes open with the base argv; turns inside the sandbox carry the
# profile's sandboxed_args. Both exact forms are pinned, nothing else.
assert sys.argv[1:] in (
    ["agent", "--no-leader", "stdio"],
    ["agent", "--always-approve", "--no-leader", "stdio"],
)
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
        if name == "copilot-acp" and os.path.exists("/auth/sign-in-required"):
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
