#!/usr/bin/python3
"""One stand-in CLI speaking all 6 vendor protocols.

Selects its protocol from argv[0] basename (codex, muse, antigravity, grok,
copilot, pi) or explicit subcommand flags. Inside the sandbox:
- on a `wefton/...` seat branch (worker): writes `deliverable_<vendor>.txt`,
  commits it with git, and returns `TASK_REPORT <task_id>: COMPLETE done tip=<sha>`.
- otherwise (reviewer in disposable review copy): checks the deliverable file
  exists and returns `VERDICT PASS: deliverable verified`.
"""
import datetime
import json
import os
import re
import subprocess
import sys
import urllib.request
import uuid

MUSE_FRAMES = []  # replaced at test setup time with muse_tool_turn_capture.jsonl frames
CODEX_SCHEMAS = {}  # replaced at test setup time with codex 0.171.0 schema JSONs
VENDOR_OVERRIDE = None  # replaced per vendor so host_probe guest path /opt/wefton/runtime/codex keeps identity
VENDOR_NAME = VENDOR_OVERRIDE or os.path.basename(sys.argv[0])


def send(value):
    print(json.dumps(value, separators=(",", ":")), flush=True)


def git(*args):
    who = ["-c", "user.name=seat", "-c", "user.email=seat@example.invalid"]
    return subprocess.check_output(["git", *who, *args], text=True, timeout=30).strip()


def on_seat_branch():
    try:
        return git("branch", "--show-current").startswith("wefton/")
    except Exception:
        return False


def work_answer(turn, conversation=""):
    tasks = re.findall(r"task_[0-9a-f]{32}", turn) or re.findall(
        r"task_[0-9a-f]{32}", conversation
    )
    task = tasks[-1] if tasks else "task_unknown"
    try:
        if not on_seat_branch():
            if VENDOR_NAME == "muse" and "--disable-write" in sys.argv:
                return "VERDICT FAIL: reviewer write tool disabled"
            if VENDOR_NAME == "pi" and "--tools" in sys.argv:
                tools = sys.argv[sys.argv.index("--tools") + 1].split(",")
                if not any(tool.lstrip("+") in ("edit", "write") for tool in tools):
                    return "VERDICT FAIL: reviewer write tool disabled"
            target = "deliverable_%s.txt" % VENDOR_NAME
            if not os.path.exists(target):
                return "VERDICT FAIL: missing %s" % target
            return "VERDICT PASS: deliverable %s verified\n  CHECK file: exit 0" % target
        target = "deliverable_%s.txt" % VENDOR_NAME
        with open(target, "a", encoding="utf-8") as out:
            out.write("delivered by %s\n" % VENDOR_NAME)
        git("add", target)
        git("commit", "-qm", "deliver %s" % VENDOR_NAME)
        tip = git("rev-parse", "HEAD")
        return "DONE: COMPLETE\n  CHECK file: exit 0\nTASK_REPORT %s: COMPLETE done tip=%s" % (task, tip)
    except Exception as error:
        return "BLOCKER: stand-in failed: %r" % (error,)


def handle_codex():
    if sys.argv[1:] == ["--version"]:
        print("codex-cli 0.171.0")
        return
    if sys.argv[1:3] == ["app-server", "generate-json-schema"]:
        out_dir = ""
        for idx, arg in enumerate(sys.argv[3:], start=3):
            if arg == "--out" and idx + 1 < len(sys.argv):
                out_dir = sys.argv[idx + 1]
        if out_dir:
            for rel, body in CODEX_SCHEMAS.items():
                dest = os.path.join(out_dir, rel)
                os.makedirs(os.path.dirname(dest), exist_ok=True)
                with open(dest, "w", encoding="utf-8") as fh:
                    fh.write(body)
        return
    if sys.argv[1:3] == ["login", "status"]:
        print("Logged in")
        return
    if sys.argv[1:3] == ["debug", "models"]:
        print(json.dumps({"models": [
            {"slug": "gpt-6.1-terra", "display_name": "gpt 6.1 terra", "supported_reasoning_efforts": ["low", "medium", "high"]},
            {"slug": "gpt-6-luna", "display_name": "gpt 6 luna", "supported_reasoning_efforts": ["low", "medium", "high"]},
        ]}))
        return
    thread = "runtime-" + uuid.uuid4().hex
    conversation = ""
    for line in sys.stdin:
        req = json.loads(line)
        method = req.get("method")
        params = req.get("params") or {}
        if method == "initialize":
            result = {"codexHome": "/fixture", "platformFamily": "unix",
                      "platformOs": "linux", "userAgent": "fixture"}
        elif method == "account/read":
            result = {"account": {"type": "chatgpt"}}
        elif method in ("thread/start", "thread/resume"):
            thread = params.get("threadId", thread)
            conversation += json.dumps(params, ensure_ascii=False)
            result = {"thread": {"id": thread}}
        elif method == "turn/start":
            result = {"turn": {"id": "runtime-turn"}}
        else:
            result = {}
        if "id" in req:
            send({"jsonrpc": "2.0", "id": req["id"], "result": result})
        if method == "turn/start":
            turn = "\n".join(str(p.get("text", "")) for p in params.get("input", []))
            conversation += turn
            text = work_answer(turn, conversation)
            item = {"type": "agentMessage", "id": "answer", "text": text}
            done = {"id": "runtime-turn", "status": "completed", "items": [item]}
            for name, body in (
                ("turn/started", {"turn": {"id": "runtime-turn", "status": "inProgress", "items": []}}),
                ("item/agentMessage/delta", {"turnId": "runtime-turn", "itemId": "answer", "delta": text}),
                ("item/completed", {"turnId": "runtime-turn", "item": item}),
                ("turn/completed", {"turn": done}),
            ):
                body["threadId"] = thread
                send({"method": name, "params": body})


def handle_muse():
    if sys.argv[1:] == ["--version"]:
        print("Muse Code 1.4.28 (1.4.28-R10562.1)")
        return
    if "--help" in sys.argv[1:]:
        print("muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id")
        return
    if sys.argv[1:3] == ["login", "status"]:
        print("Logged in")
        return
    if sys.argv[1:2] == ["usage"]:
        print("{}")
        return
    prompt_path = sys.argv[sys.argv.index("--prompt-file") + 1]
    with open(prompt_path, encoding="utf-8") as fh:
        turn = fh.read()
    text = work_answer(turn)
    session = str(uuid.uuid4())
    said = False
    for raw in MUSE_FRAMES:
        frame = json.loads(json.dumps(raw))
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


def handle_antigravity():
    if sys.argv[1:] == ["--version"]:
        print("antigravity 1.5.30")
        return
    if sys.argv[1:3] == ["login", "--status"]:
        print("Logged in")
        return
    if sys.argv[1:2] == ["usage"]:
        send({"status": "SUCCESS", "command": {"data": {"groups": [
            {"name": "Gemini Models", "description": "Models within this group: Gemini Neon, Gemini Carbon",
             "buckets": [{"id": "gemini-weekly", "window": "weekly",
                          "remaining_fraction": 0.5, "reset_time": "2099-01-01T00:00:00Z"}]},
            {"name": "Claude and GPT models", "description": "Models within this group: Claude Opus 5.5",
             "buckets": [{"id": "3p-weekly", "window": "weekly",
                          "remaining_fraction": 0.7, "reset_time": "2099-01-01T00:00:00Z"}]},
        ]}}})
        return
    if "models" in sys.argv[1:]:
        print("- gemini-4-neon (efforts: high)\n- gemini-4-carbon (efforts: high)")
        return
    turn = sys.stdin.read()
    if not turn and len(sys.argv) > 1:
        turn = sys.argv[-1]
    if "QUOTAHOLD2_AGY_INDIVIDUAL" in turn:
        print("error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 17h22m18s.", file=sys.stderr)
        print('AGY_ERROR: {"short_error":"RESOURCE_EXHAUSTED (code 429): Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 17h22m18s.","status":"RESOURCE_EXHAUSTED","error_code":429,"code_kind":"http","retryable":true,"error_id":"6b870d53-797e-4c05-82c6-eb327a0338af-128"}', file=sys.stderr)
        sys.exit(1)
    send({"status": "SUCCESS", "response": work_answer(turn)})


def quota_refusal(session, req_id, turn):
    if VENDOR_NAME == "grok" and "QUOTAHOLD2_UNANSWERED" in turn:
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
        return True
    if VENDOR_NAME == "copilot" and "QUOTAHOLD2_COPILOT_EVENT" in turn:
        rid = "DA80:172D92:CA57676:DA3A896:6B31CFF1"
        words = f"You have exceeded your monthly quota (Request ID: {rid})"
        state = os.environ["COPILOT_HOME"]
        folder = os.path.join(state, "session-state", session)
        os.makedirs(folder, exist_ok=True)
        with open(os.path.join(folder, "events.jsonl"), "a", encoding="utf-8") as out:
            out.write(json.dumps({"type": "session.error", "data": {
                "errorType": "quota", "message": words, "statusCode": 402, "providerCallId": rid,
                "serviceRequestId": "s", "errorCode": "quota_exceeded",
                "providerErrorCode": "quota_exceeded", "originatingMessageId": "m", "turnId": "0",
            }}, separators=(",", ":")) + "\n")
        log = sys.argv[sys.argv.index("--log-dir") + 1]
        with open(os.path.join(log, f"process-{os.getpid()}.log"), "a", encoding="utf-8") as out:
            stamp = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")
            fields = {"stage": "inference", "api_endpoint": "/v1/messages", "http_status": 402,
                      "failure_kind": "http_error", "request_id": rid, "retry_after_ms": 3600000}
            out.write(stamp + " [WARNING] [rust:model_events::producer] Model provider request failed "
                      + json.dumps(fields, separators=(",", ":")) + "\n")
        for update in [
            {"sessionUpdate": "usage_update", "used": 17276, "size": 128000},
            {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Error: " + words}},
        ]:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": update}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
        return True
    if VENDOR_NAME == "grok" and "QUOTAHOLD2_GROK_RPC" in turn:
        error = {"code": -32003, "message": "Rate limited",
                 "data": {"message": "Weekly usage limit reached. It resets in 3 days.: Buy credits to keep going now, or upgrade your plan for more weekly usage.",
                          "failure": "usage_pricing_required"}}
        notice = {"sessionUpdate": "turn_completed", "prompt_id": "p", "stop_reason": "rate_limit",
                  "error": error, "elapsed_ms": 1450}
        send({"jsonrpc": "2.0", "method": "_x.ai/session_notification", "params": {"sessionId": session, "update": notice}})
        send({"jsonrpc": "2.0", "method": "_x.ai/session/prompt_complete", "params": {
            "sessionId": session, "promptId": "p", "stopReason": "rate_limit", "agentResult": None}})
        send({"jsonrpc": "2.0", "id": req_id, "error": error})
        return True
    return False


def handle_acp(models, efforts):
    session_id = "sess-" + uuid.uuid4().hex[:8]
    conversation = ""
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        req = json.loads(line)
        method = req.get("method")
        params = req.get("params") or {}
        req_id = req.get("id")
        if method == "initialize":
            send({"jsonrpc": "2.0", "id": req_id, "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": VENDOR_NAME, "version": "1.0.0"},
                "agentCapabilities": {"loadSession": True},
                "authMethods": [],
            }})
        elif method == "session/new":
            conversation += json.dumps(params, ensure_ascii=False)
            opts = [
                {
                    "id": "model",
                    "name": "Model",
                    "type": "select",
                    "currentValue": models[0],
                    "options": [{"value": m, "name": m} for m in models],
                }
            ]
            if efforts:
                opts.append({
                    "id": "reasoning_effort",
                    "name": "Reasoning effort",
                    "type": "select",
                    "currentValue": efforts[0],
                    "options": [{"value": e, "name": e} for e in efforts],
                })
            send({"jsonrpc": "2.0", "id": req_id, "result": {
                "sessionId": session_id,
                "configOptions": opts,
            }})
        elif method in ("session/set_config_option", "session/set_model"):
            send({"jsonrpc": "2.0", "id": req_id, "result": {}})
        elif method == "session/prompt":
            parts = []
            for block in params.get("prompt") or []:
                if isinstance(block, dict) and block.get("type") == "text":
                    parts.append(str(block.get("text", "")))
            turn = "\n".join(parts)
            conversation += turn
            if quota_refusal(session_id, req_id, turn):
                continue
            text = work_answer(turn, conversation)
            send({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": text},
                },
            }})
            send({"jsonrpc": "2.0", "id": req_id, "result": {
                "stopReason": "end_turn",
            }})
        elif req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {}})


def handle_grok():
    if sys.argv[1:] == ["--version"]:
        print("grok 2.0.21")
        return
    if sys.argv[1:2] == ["usage"]:
        send({"status": "ok", "plan": "Premium", "period": "weekly", "usedPercent": 90.0,
              "resetsAt": "2099-01-01T00:00:00Z",
              "payAsYouGo": {"mode": "unlimited", "usedCents": 0}, "partialFailure": None})
        return
    handle_acp(["grok-4", "grok-3"], [])


def handle_copilot():
    if sys.argv[1:] == ["--version"]:
        print("GitHub Copilot CLI 1.0.127.")
        return
    if sys.argv[1:] == ["--server", "--stdio"]:
        copilot_account()
        return
    handle_acp(["gpt-6.1", "gpt-6"], ["minimal", "low", "medium", "high", "xhigh"])


def copilot_account():
    premium = {
        "isUnlimitedEntitlement": False, "entitlementRequests": 1500, "usedRequests": 1256,
        "usageAllowedWithExhaustedQuota": False, "overage": 0,
        "overageAllowedWithExhaustedQuota": False, "remainingPercentage": 16.3,
        "resetDate": "2099-01-01T00:00:00.000Z", "hasQuota": True, "tokenBasedBilling": True,
        "overageEntitlement": 0,
    }
    for method, result in [
        ("ping", {"protocolVersion": 4}),
        ("account.getQuota", {"quotaSnapshots": {"premium_interactions": premium}}),
    ]:
        header = sys.stdin.buffer.readline(64)
        length = int(header.removeprefix(b"Content-Length: ").strip())
        assert 0 < length <= 1024 and sys.stdin.buffer.readline(4) == b"\r\n"
        request = json.loads(sys.stdin.buffer.read(length))
        assert request["method"] == method
        response = json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result},
                              separators=(",", ":")).encode()
        sys.stdout.buffer.write(f"Content-Length: {len(response)}\r\n\r\n".encode() + response)
        sys.stdout.buffer.flush()


def handle_pi():
    if sys.argv[1:] == ["--version"]:
        print("1.10.0")
        return
    if sys.argv[1:] == ["--list-models"]:
        print("provider model context max-out thinking images")
        print("fixture m-work 128K 16K no no")
        return
    if "--" in sys.argv[1:]:
        idx = sys.argv.index("--")
        turn = sys.argv[idx + 1] if idx + 1 < len(sys.argv) else sys.stdin.read()
    else:
        turn = sys.stdin.read()
    # Prove the API-key relay path: read models.json written by PiFactory and
    # hit its loopback baseUrl once before emitting the assistant message.
    pi_dir = os.environ.get("PI_CODING_AGENT_DIR", "")
    models_path = os.path.join(pi_dir, "models.json") if pi_dir else ""
    if models_path and os.path.exists(models_path):
        with open(models_path, encoding="utf-8") as fh:
            cfg = json.load(fh)
        providers = cfg.get("providers") or {}
        prov = providers.get("wefton") or next(iter(providers.values()), {})
        base = prov.get("baseUrl", "")
        relay_tok = prov.get("apiKey", "")
        if base:
            url = base.rstrip("/") + "/chat/completions"
            body = json.dumps({"model": "wefton", "messages": [{"role": "user", "content": "ping"}]}).encode("utf-8")
            hdrs = {"Content-Type": "application/json"}
            if relay_tok:
                hdrs["Auth" + "orization"] = "Bea" + "rer " + relay_tok
            req = urllib.request.Request(url, data=body, headers=hdrs, method="POST")
            with urllib.request.urlopen(req, timeout=15) as resp:
                resp.read()
    text = work_answer(turn)
    send({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "stopReason": "stop",
            "content": [{"type": "text", "text": text}],
        },
    })
    send({"type": "agent_settled", "aborted": False})


HANDLERS = {
    "codex": handle_codex,
    "muse": handle_muse,
    "antigravity": handle_antigravity,
    "grok": handle_grok,
    "copilot": handle_copilot,
    "pi": handle_pi,
}


# Like the real programs, fall back to $HOME when the
# vendor's sign-in variable is absent (agy: the real 1.5.30 always
# uses $HOME), and unpack what no variable moves: Grok's runtime/
# always lands below $HOME with the program's own SHA256SUMS,
# Copilot's package cache follows $XDG_CACHE_HOME or $HOME/.cache
# with its `.extraction-complete` marker (runtime_prepared.rs). The
# unpack is complete, like a real first start: a partial one would
# fail the prepare. A marker in the person's home proves a start that
# leaked the person's HOME.
def _ownjoin_home_marker():
    table = {
        "codex": ("CODEX_HOME", ".codex"),
        "muse": ("XDG_CONFIG_HOME", ".config/muse"),
        "grok": ("GROK_HOME", ".grok"),
        "copilot": ("COPILOT_HOME", ".copilot"),
        "antigravity": (None, ".gemini/antigravity-cli"),
        "pi": ("PI_CODING_AGENT_DIR", ".pi"),
    }
    var, folder = table.get(VENDOR_NAME, (None, None))
    if folder is None:
        return
    home = os.path.expanduser("~")
    always = []
    unpack = None
    if VENDOR_NAME == "grok":
        always.append(os.path.join(home, ".grok", "runtime", "standin-hash"))
        unpack = "grok"
    elif VENDOR_NAME == "copilot":
        cache = os.environ.get("XDG_CACHE_HOME") or os.path.join(home, ".cache")
        always.append(os.path.join(cache, "copilot", "pkg"))
        unpack = "copilot"
    elif VENDOR_NAME == "muse" and not os.environ.get("XDG_DATA_HOME"):
        always.append(os.path.join(home, ".local", "share", "muse"))
    if var is not None and os.environ.get(var):
        folders = always
    else:
        folders = [os.path.join(home, folder)] + always
    try:
        for marker_dir in folders:
            os.makedirs(marker_dir, exist_ok=True)
            with open(os.path.join(marker_dir, "standin-marker"), "w") as file:
                file.write("standin-marker")
        if unpack == "grok":
            with open(
                os.path.join(home, ".grok", "runtime", "standin-hash", "SHA256SUMS"), "w"
            ) as file:
                # sha256("standin-marker"): the prepare verifies it.
                file.write(
                    "ddf5e2448841b9e4f201b19d57fbfe56a3de9f4f863a6e9e552db51eacb215ea"
                    "  standin-marker\n"
                )
        elif unpack == "copilot":
            cache = os.environ.get("XDG_CACHE_HOME") or os.path.join(home, ".cache")
            with open(
                os.path.join(cache, "copilot", "pkg", ".extraction-complete"), "w"
            ) as file:
                file.write("standin-extracted\n")
    except OSError:
        pass


_ownjoin_home_marker()

handler = HANDLERS.get(VENDOR_NAME)
if handler is None:
    sys.stderr.write("unknown stand-in vendor: %s\n" % VENDOR_NAME)
    sys.exit(2)
handler()
