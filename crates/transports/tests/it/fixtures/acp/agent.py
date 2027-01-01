import json
import os
import sys

mode = sys.argv[1]
session = str(os.getpid())
prompt = None
config = []
loaded = None
mcp_session_params = None

def send(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

def answer(request, **fields):
    send(id=request["id"], result=fields)

def update(kind, **fields):
    send(method="session/update", params={
        "sessionId": session, "update": {"sessionUpdate": kind, **fields}
    })

def record_mcp_params(request):
    global mcp_session_params
    mcp_session_params = request["params"]
    if mode in ("mcp", "mcp_echo", "mcp_error", "mcp_split"):
        expected = json.loads(sys.argv[2])
        if request["method"] != expected["method"] or mcp_session_params != expected["params"]:
            send(id=request["id"], error={"code": -32602, "message": "fixture MCP params mismatch"})
            return False
    if mode == "mcp_error":
        send(id=request["id"], error={
            "code": -32602, "message": mcp_session_params["mcpServers"][0]["env"][0]["value"]
        })
        return False
    return True

for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    if method == "initialize":
        assert request["params"]["protocolVersion"] == 1
        answer(request, protocolVersion=1, agentCapabilities={"loadSession": True})
    elif method == "session/new":
        if not record_mcp_params(request):
            continue
        if mode in ("auth", "model", "params"):
            code, msg = {
                "auth": (-32000, "Login required"),
                "model": (-32603, "Unknown model: fixture"),
                "params": (-32602, "thinking level not offered"),
            }[mode]
            send(id=request["id"], error={"code": code, "message": msg})
        elif mode == "listed-model":
            answer(request, sessionId=session, models={"availableModels": [{"modelId": "Model-A"}]})
        else:
            answer(request, sessionId=session)
    elif method == "session/load":
        if not record_mcp_params(request):
            continue
        session = request["params"]["sessionId"]
        loaded = request["params"]
        if mode == "effort" and "reasoning_effort=max" in sys.argv[2:]:
            send(id=request["id"], error={"code": -32603, "message": "fixture load failure"})
        else:
            answer(request)
    elif method in ("session/set_config_option", "session/set_mode", "session/set_model"):
        assert request["params"]["sessionId"] == session
        config.append([method, request["params"]])
        if mode.startswith("open_refusal_"):
            code, msg = {
                "open_refusal_model": (-32602, "model fixture not found"),
                "open_refusal_auth": (401, "Login required"),
                "open_refusal_effort": (-32602, "effort high is not supported by model fixture"),
                "open_refusal_session": (-32602, "Unknown session id"),
                "open_refusal_empty": (-32602, ""),
                "open_refusal_effort_option": (-32602, "effort high is not supported by model fixture"),
            }[mode]
            error = {"code": code, "message": msg}
            if mode == "open_refusal_effort_option":
                error["data"] = {"code": 404}
            send(id=request["id"], error=error)
        else:
            answer(request)
    elif method == "session/prompt":
        assert request["params"]["sessionId"] == session
        prompt = request
        if mode == "prompt_error":
            send(id=request["id"], error={
                "code": -32001, "message": "temporarily throttled",
                "data": {"code": 429},
            })
            continue
        if mode in ("quotahold2_grok_frames", "quotahold2_grok_rpc"):
            update("agent_message_chunk", content={"type": "text", "text": "Draft kept"})
            failure = {"code": -32003, "message": "Rate limited",
                       "data": {"message": "Weekly usage limit reached. It resets in 3 days.: Buy credits to keep going now, or upgrade your plan for more weekly usage.",
                                "failure": "usage_pricing_required"}}
            if mode.endswith("_frames"):
                send(method="_x.ai/session_notification", params={"sessionId": session,
                     "update": {"sessionUpdate": "turn_completed", "prompt_id": "p", "stop_reason": "rate_limit", "error": failure, "elapsed_ms": 1450}})
                send(method="_x.ai/session/prompt_complete", params={"sessionId": session, "promptId": "p", "stopReason": "rate_limit", "agentResult": None})
                answer(request, stopReason="rate_limit")
            else:
                send(id=request["id"], error=failure)
            continue
        if mode == "quotahold2_copilot_answer":
            update("usage_update", used=17276, size=128000)
            update("agent_message_chunk", content={"type": "text", "text": "Error: You have exceeded your monthly quota (Request ID: DA80:172D92:CA57676:DA3A896:6B31CFF1)"})
            answer(request, stopReason="end_turn")
            continue
        if mode == "tool_progress":
            send(method="session/update", params={"sessionId": session, "update": {
                "sessionUpdate": "tool_call", "toolCallId": "build", "kind": "execute", "status": "pending"
            }})
            update("tool_call_update", toolCallId="build", status="in_progress")
            update("tool_call_update", toolCallId="build", status="cancelled")
        if mode in ("cancel", "hang"):
            update("tool_call", toolCallId="first", status="pending")
            update("tool_call", toolCallId="second", status="in_progress")
            continue
        if mode == "crash":
            os._exit(23)
        if mode == "permission":
            send(id="permission", method="session/request_permission", params={
                "sessionId": session, "toolCall": {"kind": "execute", "title": "run"},
                "options": [{"kind": "allow_once", "optionId": "allow"},
                            {"kind": "reject_once", "optionId": "deny"}]
            })
            continue
        if mode == "unsolicited":
            send(id="skills-reload", result={})
            send(method="skills/reload", params={})
            update("unknown_update")
        reply = "fixture reply"
        if mode in ("effort", "listed-model"):
            reply = json.dumps({
                "pid": str(os.getpid()), "loaded": loaded,
                "args": sys.argv[2:], "config": config,
            })
        if mode in ("mcp_echo", "mcp_split"):
            reply = mcp_session_params["mcpServers"][0]["env"][0]["value"]
        if mode == "env":
            reply = json.dumps({
                "HOME": os.environ.get("HOME"),
                "COPILOT_HOME": os.environ.get("COPILOT_HOME"),
            })
        if mode == "mcp_split":
            half = len(reply) // 2
            update("agent_message_chunk", content={"type": "text", "text": reply[:half]})
            reply = reply[half:]
        update("agent_message_chunk", content={"type": "text", "text": reply})
        if mode == "stop_missing":
            answer(request)
        elif mode == "stop_number":
            answer(request, stopReason=42)
        else:
            stop = mode[5:] if mode.startswith("stop_") else "end_turn"
            answer(request, stopReason=stop)
    elif method == "session/cancel":
        assert "id" not in request and request["params"]["sessionId"] == session
        if mode != "hang":
            answer(prompt, stopReason="cancelled")
    elif request.get("id") == "permission":
        assert request["result"] == {"outcome": {"outcome": "selected", "optionId": "deny"}}
        answer(prompt, stopReason="end_turn")
