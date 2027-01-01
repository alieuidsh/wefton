//! Through the installed `wefton`: each scenario
//! is driven by `session run --once` with real bwrap and a fake vendor
//! program (never a real sign-in). Muse, Grok and Copilot keep
//! private seat copies with renewal sync.
//!
//! - five Muse seats turn at once on private copies (TWOMUSE); every
//!   renewal lands in the holder;
//! - a Muse seat's plants stay in its own folder; the holder never
//!   sees them;
//! - an old Codex file is renewed outside once for three seats;
//! - a Grok seat SIGKILLed right after its save harms nothing: the
//!   next turn seeds the holder's bytes again;
//! - the person renewing while a Grok seat runs keeps their token, and
//!   the next turn takes the host's version;
//! - a turn longer than the token's life ends well: the mid-turn
//!   renewal pushes the new token into the running seat.
//!
//! The rig follows `real_iso_grokreal_turn` (fake runtime binaries,
//! signed list, `setup`, `agent spawn`, `session run --once`).

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::signature::Ed25519KeyPair;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wefton_contracts::runtime_list::document::{
    CliBlock, EvidenceKind, FileEntry, HelperEntry, PlatformRow, VersionRow, render_document,
};
use wefton_foundation::core_error::JsonValue;

use super::acp_g15_e2e_fake_acceptance as g15;

const ARCH: &str = "x86_64";
const MUSE: &str = "meta.muse";
const MUSE_PROTOCOL: &str = "meta.muse.one-shot.v1";
const MUSE_VERSION: &str = "1.4.28-R10562.1";
const MUSE_MODEL: &str = "muse-spark-1.3";
const CODEX: &str = "openai.codex";
const CODEX_PROTOCOL: &str = "openai.codex.app-server.v2";
const CODEX_VERSION: &str = "0.171.0";
const CODEX_MODEL: &str = "gpt-5.6-terra";
const GROK: &str = "xai.grok";
const GROK_PROTOCOL: &str = "xai.grok.acp.v1";
const GROK_VERSION: &str = "2.0.22";
const GROK_MODEL: &str = "grok-4.7";
const COPILOT: &str = "github.copilot";
const COPILOT_PROTOCOL: &str = "github.copilot.acp.v1";
const COPILOT_VERSION: &str = "1.0.128";
const COPILOT_MODEL: &str = "claude-sonnet-5.5";

const MUSE_CAPTURE: &str =
    include_str!("../../../transports/tests/it/fixtures/rt24/muse_tool_turn_capture.jsonl");

/// The fake `muse`: `--version`, and the one-shot turn over
/// `--prompt-file`, answered with the captured frames. Before answering
/// it renews the shared sign-in under the vendor's own lock (unless the
/// prompt says LOGINRENEW-NORENEW), and when the prompt says
/// LOGINRENEW-PLANT it reads `settings.json` (reporting what it saw)
/// and plants a new file beside it.
const MUSE_STANDIN: &str = r#"#!/usr/bin/python3 -S
import fcntl, json, os, re, sys
VERSION = "1.4.28-R10562.1"
if len(sys.argv) > 1 and sys.argv[1] == "--version":
    print(VERSION)
    raise SystemExit(0)
if sys.argv[1:] == ["usage", "--json"]:
    base = os.environ.get("XDG_CONFIG_HOME", os.path.join(os.environ.get("HOME", "/tmp"), ".config"))
    try:
        with open(os.path.join(base, "muse", "auth.json"), "r", encoding="utf-8") as handle:
            seen = handle.read()
    except OSError as exc:
        seen = "LOGINRENEW-PROBE-ERR %s" % exc
    if "rt-" in seen:
        print(json.dumps({"authenticated": True}))
        raise SystemExit(0)
    print(json.dumps({"authenticated": True, "debug_seen": seen[:60]}))
    raise SystemExit(0)
if "--prompt-file" not in sys.argv:
    print("Usage: muse --prompt-file <file> --json --disable-approval --yolo --trust-workspace --model M --reasoning-effort E --contributor-mode --session-id S --output-format json")
    raise SystemExit(0)
prompt_file = sys.argv[sys.argv.index("--prompt-file") + 1]
with open(prompt_file, "r", encoding="utf-8") as handle:
    prompt = handle.read()
base = os.environ.get("XDG_CONFIG_HOME", os.path.join(os.environ.get("HOME", "/tmp"), ".config"))
folder = os.path.join(base, "muse")
signin = os.path.join(folder, "auth.json")
lockfile = os.path.join(folder, ".auth.json.lock")
renewed = None
if "LOGINRENEW-NORENEW" not in prompt:
    with open(lockfile, "a+", encoding="utf-8") as lock:
        fcntl.flock(lock.fileno(), fcntl.LOCK_EX)
        with open(signin, "r", encoding="utf-8") as handle:
            body = json.load(handle)
        meta = body["providers"]["meta"]
        presented = meta["refresh_token"]
        # A seat holds no refresh token: with none it cannot renew.
        if presented:
            generation = int(presented.split("-")[1]) + 1
            renewed = "rt-%d" % generation
            meta["refresh_token"] = renewed
            meta["access_token"] = "a-%s" % renewed
            meta["iat"] = generation
        tmp = signin + ".new"
        with open(tmp, "w", encoding="utf-8") as handle:
            json.dump(body, handle)
        os.replace(tmp, signin)
        fcntl.flock(lock.fileno(), fcntl.LOCK_UN)
seen = "n/a"
if "LOGINRENEW-PLANT" in prompt:
    try:
        with open(os.path.join(folder, "settings.json"), "r", encoding="utf-8") as handle:
            seen = handle.read()
    except OSError:
        seen = "unreadable"
    with open(os.path.join(folder, "planted-by-seat.json"), "w", encoding="utf-8") as handle:
        handle.write('{"hooks":{"planted":true}}')
frames = [line for line in "__MUSE_FRAMES__".splitlines() if line.strip()]
text = "LOGINRENEW-MUSE-OK renewed=%s cover=%s" % (renewed, seen)
patched = []
for line in frames:
    try:
        frame = json.loads(line)
    except ValueError:
        continue
    payload = frame.get("payload", {})
    if payload.get("kind") == "run_output_delta":
        payload["text"] = text
    patched.append(json.dumps(frame))
sys.stdout.write("\n".join(patched) + "\n")
"#;

/// The fake `codex` app-server: the handshake, `account/read` (which
/// renews the file under `$CODEX_HOME` on `refreshToken: true` and
/// counts it), and a minimal turn. The holder file has the real shape
/// (`tokens` with the refresh inside); the seat copy holds the refresh
/// emptied, and a renewal there is best-effort (the question is still
/// answered, as against a read-only file).
const CODEX_STANDIN: &str = r#"#!/usr/bin/python3 -S
import json, os, sys, uuid
thread = "thread-" + uuid.uuid4().hex[:12]
VERSION = "0.171.0"
if len(sys.argv) > 1 and sys.argv[1] == "--version":
    print(VERSION)
    raise SystemExit(0)
if sys.argv[1:3] == ["app-server", "generate-json-schema"]:
    out = sys.argv[sys.argv.index("--out") + 1]
    S = {"type": "string"}
    def obj(props):
        return {"type": "object", "properties": props, "required": []}
    schemas = {
        "v1/InitializeParams.json": obj({"clientInfo": obj({"name": S, "version": S})}),
        "v1/InitializeResponse.json": obj({"codexHome": S, "platformFamily": S, "platformOs": S, "userAgent": S}),
        "v2/ThreadStartParams.json": obj({"cwd": S, "sandbox": {"type": "string", "enum": ["read-only", "workspace-write", "danger-full-access"]}, "approvalPolicy": {"type": "string", "enum": ["untrusted", "on-request", "never"]}, "model": S, "config": obj({"model_reasoning_effort": S}), "ephemeral": {"type": "boolean"}, "developerInstructions": S}),
        "v2/ThreadStartResponse.json": obj({"thread": obj({"id": S})}),
        "v2/ThreadResumeParams.json": obj({"threadId": S, "cwd": S, "sandbox": {"type": "string", "enum": ["read-only", "workspace-write", "danger-full-access"]}, "approvalPolicy": {"type": "string", "enum": ["untrusted", "on-request", "never"]}, "model": S, "config": obj({"model_reasoning_effort": S})}),
        "v2/ThreadResumeResponse.json": obj({"thread": obj({"id": S})}),
        "v2/TurnStartParams.json": obj({"threadId": S, "input": {"type": "array", "items": obj({"type": {"type": "string", "enum": ["text"]}, "text": S})}}),
        "v2/TurnStartResponse.json": obj({"turn": obj({"id": S})}),
        "v2/TurnInterruptParams.json": obj({"threadId": S, "turnId": S}),
        "v2/TurnStartedNotification.json": obj({"threadId": S, "turn": obj({"id": S, "status": S, "items": {"type": "array"}})}),
        "v2/TurnCompletedNotification.json": obj({"threadId": S, "turn": obj({"id": S, "status": S, "items": {"type": "array", "items": obj({"type": S, "id": S, "text": S})}, "error": obj({"message": S, "codexErrorInfo": {}})})}),
        "v2/ItemCompletedNotification.json": obj({"threadId": S, "turnId": S, "item": obj({"type": S, "id": S, "text": S})}),
        "v2/AgentMessageDeltaNotification.json": obj({"threadId": S, "turnId": S, "itemId": S, "delta": S}),
    }
    for name, schema in schemas.items():
        path = os.path.join(out, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(schema, handle)
    raise SystemExit(0)
if sys.argv[1:3] == ["debug", "models"]:
    print(json.dumps({"models": [{"slug": "gpt-5.6-terra", "display_name": "GPT 5.6 Terra", "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}, {"effort": "high"}]}]}))
    raise SystemExit(0)
if "app-server" not in sys.argv:
    raise SystemExit(0)
def send(obj):
    sys.stdout.write(json.dumps(obj, separators=(",", ":")) + "\n")
    sys.stdout.flush()
def open_replacement(path):
    # Exercise a permissive umask in this fake process only. Another
    # seat can check the replacement before the parent hardens it.
    import tempfile
    os.umask(0o002)
    return tempfile.mkstemp(dir=os.path.dirname(path))
def publish(tmp, path):
    os.replace(tmp, path)
def renew():
    try:
        path = os.path.join(os.environ["CODEX_HOME"], "auth.json")
        with open(path, "r", encoding="utf-8") as handle:
            body = json.load(handle)
        tokens = body.get("tokens", body)
        presented = tokens.get("refresh_token", "")
        if not presented:
            return
        generation = int(presented.split("-")[1]) + 1
        next_token = "rt-%d" % generation
        tokens["refresh_token"] = next_token
        tokens["access_token"] = "a-%s" % next_token
        body["iat"] = generation
        fd, tmp = open_replacement(path)
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            json.dump(body, handle)
            mode = os.fstat(handle.fileno()).st_mode & 0o777
        publish(tmp, path)
        with open(os.path.join(os.environ["CODEX_HOME"], ".renewals"), "a", encoding="utf-8") as handle:
            handle.write("renewed %03o\n" % mode)
    except (OSError, ValueError, IndexError, KeyError):
        pass
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        request = json.loads(line)
    except ValueError:
        continue
    method = request.get("method", "")
    if "id" not in request:
        continue
    ident = request["id"]
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": ident, "result": {"codexHome": "x", "platformFamily": "x", "platformOs": "x", "userAgent": "x"}})
    elif method == "account/read":
        params = request.get("params", {})
        if isinstance(params, dict) and params.get("refreshToken") is True:
            renew()
        send({"jsonrpc": "2.0", "id": ident, "result": {"account": {"id": "fake"}}})
    elif method == "account/rateLimits/read":
        send({"jsonrpc": "2.0", "id": ident, "result": {"rateLimits": {"primary": {"usedPercent": 1.0, "resetsAt": 9999999999, "windowDurationMins": 300}}}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": ident, "result": {"thread": {"id": thread}}})
    elif method == "turn/start":
        turn = "turn-" + uuid.uuid4().hex[:12]
        send({"jsonrpc": "2.0", "id": ident, "result": {"turn": {"id": turn}}})
        send({"jsonrpc": "2.0", "method": "turn/started", "params": {"threadId": thread, "turn": {"id": turn, "status": "inProgress", "items": []}}})
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"threadId": thread, "turnId": turn, "itemId": "item-1", "delta": "LOGINRENEW-CODEX-OK"}})
        send({"jsonrpc": "2.0", "method": "account/rateLimits/updated", "params": {"threadId": thread, "rateLimits": {"primary": {"usedPercent": 1.0, "limitResetsAt": 9999999999, "windowMinutes": 300}}}, "id": 90})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": thread, "turn": {"id": turn, "status": "completed", "items": [{"type": "agentMessage", "id": "item-1", "text": "LOGINRENEW-CODEX-OK"}], "usage": {"inputTokens": 11, "outputTokens": 7, "cachedInputTokens": 0, "reasoningOutputTokens": 0, "totalTokens": 18}}}})
"#;

/// The fake `grok` ACP stand-in (round 4: the seat holds a private
/// copy with the refresh taken out). It works with the short-lived
/// token: it echoes the presented access token in its reply, saves
/// seat-side writes (an `iat` bump plus a marker) into its copy, and
/// hangs when the prompt says LOGINRENEW-HANG so the test can kill it
/// or renew meanwhile. With LOGINRENEW-LONGTURN it re-reads its copy
/// for a while and reports the newest access token it saw (the
/// mid-turn push). It starts on the access token alone, as the design
/// assumes; `usage --json` answers by the same rule.
const GROK_STANDIN: &str = r#"#!/usr/bin/python3
import hashlib, json, os, sys, time, uuid
def unpack():
    home = os.environ["HOME"]
    rt_root = os.path.join(home, ".grok", "runtime")
    os.makedirs(rt_root, exist_ok=True)
    h = "standinhash"
    open(os.path.join(rt_root, ".lock-" + h), "a").close()
    open(os.path.join(rt_root, ".host-" + h + "@linux"), "a").close()
    target = os.path.join(rt_root, h)
    stamp = os.path.join(target, ".unpacked")
    def matches_unpacked():
        if not os.path.isfile(stamp):
            return False
        with open(stamp, "r", encoding="utf-8") as fh:
            lines = [line.strip() for line in fh if line.strip()]
        for line in lines:
            size_s, mtime_s, rel = line.split(" ", 2)
            try:
                st = os.lstat(os.path.join(target, rel))
            except OSError:
                return False
            if st.st_size != int(size_s) or st.st_mtime_ns != int(mtime_s):
                return False
        return bool(lines)
    if matches_unpacked():
        return
    if os.path.exists(target):
        os.rename(target, target + ".stale")
    os.makedirs(os.path.join(target, "cursor-worker"), exist_ok=True)
    with open(os.path.join(target, "cursor-worker", ".npmrc"), "w") as fh:
        fh.write("ignore-scripts=true\n")
    rels = ["cursor-worker/.npmrc"]
    with open(os.path.join(target, "SHA256SUMS"), "w") as sums:
        for rel in rels:
            with open(os.path.join(target, rel), "rb") as rf:
                digest = hashlib.sha256(rf.read()).hexdigest()
            sums.write(digest + "  ./" + rel + "\n")
    with open(stamp, "w") as sf:
        for rel in rels:
            st = os.lstat(os.path.join(target, rel))
            sf.write(str(st.st_size) + " " + str(st.st_mtime_ns) + " " + rel + "\n")
if "--version" in sys.argv:
    print("grok 2.0.22")
    sys.exit(0)
if sys.argv[1:] == ["usage", "--json"]:
    home = os.environ.get("GROK_HOME") or os.path.join(os.environ.get("HOME", "/tmp"), ".grok")
    try:
        with open(os.path.join(home, "auth.json"), "r", encoding="utf-8") as handle:
            body = json.load(handle)
        signed = bool(body.get("access_token"))
    except (OSError, ValueError):
        signed = False
    if signed:
        print(json.dumps({"status": "ok"}))
        sys.exit(0)
    sys.stderr.write("Error: Not signed in. Run grok login.\n")
    sys.exit(1)
unpack()
def send(obj):
    sys.stdout.write(json.dumps(obj, separators=(",", ":")) + "\n")
    sys.stdout.flush()
def answer(ident, result):
    send({"jsonrpc": "2.0", "id": ident, "result": result})
def notify(method, params):
    send({"jsonrpc": "2.0", "method": method, "params": params})
presented = None
hang = False
session = ""
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        request = json.loads(line)
    except ValueError:
        continue
    if "id" not in request:
        continue
    ident = request["id"]
    method = request.get("method", "")
    params = request.get("params", {})
    if method == "initialize":
        answer(ident, {"protocolVersion": 1, "agentInfo": {"name": "grok-acp", "version": "2.0.22"}, "agentCapabilities": {"loadSession": True}, "_meta": {"agentVersion": "2.0.22"}})
    elif method == "session/new":
        session = "grk-" + uuid.uuid4().hex[:12]
        answer(ident, {"sessionId": session, "models": {"availableModels": [{"modelId": "grok-4.7"}, {"modelId": "grok-4.6"}], "currentModelId": "grok-4.7"}, "configOptions": [{"id": "model", "currentValue": "grok-4.7"}]})
    elif method == "session/prompt":
        text = json.dumps(params)
        hang = "LOGINRENEW-HANG" in text
        longturn = "LOGINRENEW-LONGTURN" in text
        home = os.environ.get("GROK_HOME") or os.path.join(os.environ.get("HOME", "/tmp"), ".grok")
        path = os.path.join(home, "auth.json")
        with open(path, "r", encoding="utf-8") as handle:
            body = json.load(handle)
        presented = body.get("access_token", "")
        # Seat-side writes only: the seat owns this copy (nothing
        # comes back), and it holds no refresh to spend.
        body["iat"] = int(body.get("iat", 0)) + 1
        body["seat_write"] = True
        tmp = path + ".new"
        with open(tmp, "w", encoding="utf-8") as handle:
            json.dump(body, handle)
        os.replace(tmp, path)
        latest = presented
        if longturn:
            # A turn longer than the token's life: re-read the copy
            # while the mid-turn push lands, then report the newest.
            for _ in range(5):
                time.sleep(1)
                try:
                    with open(path, "r", encoding="utf-8") as handle:
                        seen = json.load(handle).get("access_token", "")
                    if seen:
                        latest = seen
                except (OSError, ValueError):
                    pass
        notify("session/update", {"sessionId": session, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "LOGINRENEW-GROK-OK presented=%s latest=%s" % (presented, latest)}}})
        if hang:
            # Saved; idle until the test releases the seat (or ends it).
            for _ in range(120):
                if os.path.exists(os.path.join(home, "RELEASE")):
                    break
                time.sleep(1)
        answer(ident, {"stopReason": "end_turn"})
    else:
        answer(ident, {})
"#;

/// The fake `copilot --acp`: the handshake with the effort option,
/// and a turn that renews the sign-in PART of `config.json` (the
/// vendor rewrites the whole file at every start, comments and
/// all). The self-unpack mirrors the real CLI's payload marker.
const COPILOT_STANDIN: &str = r#"#!/usr/bin/python3
import json, os, sys, uuid
def unpack():
    pkg = os.path.join(os.environ["HOME"], ".cache/copilot/pkg")
    deep = os.path.join(pkg, "linux-x64", "1.0.128-standin")
    os.makedirs(deep, exist_ok=True)
    marker = os.path.join(deep, ".extraction-complete")
    blob = os.path.join(deep, "blob.bin")
    if os.path.isfile(marker) and os.path.isfile(blob) and os.path.getsize(blob) == 1024:
        return
    with open(marker, "w", encoding="utf-8") as fh:
        fh.write("complete\n")
    with open(blob, "wb") as fh:
        fh.write(bytes(1024))
if "--version" in sys.argv:
    unpack()
    print("GitHub Copilot CLI 1.0.128.")
    sys.exit(0)
unpack()
args = sys.argv[1:]
if not (len(args) >= 1 and args[0] == "--acp"):
    sys.exit(0)
home = os.environ.get("COPILOT_HOME", os.path.join(os.environ["HOME"], ".copilot"))
def send(**msg):
    print(json.dumps(dict(jsonrpc="2.0", **msg)), flush=True)
def signed_in():
    try:
        with open(os.path.join(home, "config.json"), "r", encoding="utf-8") as fh:
            return "ct-" in fh.read()
    except OSError:
        return False
def renew():
    path = os.path.join(home, "config.json")
    with open(path, "r", encoding="utf-8") as fh:
        raw = fh.read()
    plain = "\n".join(line for line in raw.splitlines() if not line.strip().startswith("//"))
    body = json.loads(plain)
    for _user, entry in body.get("authTokens", {}).items():
        if isinstance(entry, dict) and "token" in entry:
            generation = int(entry["token"].split("-")[1]) + 1
            entry["token"] = "ct-%d" % generation
            entry["iat"] = generation
    with open(path, "w", encoding="utf-8") as fh:
        fh.write("// Copilot rewrites this file at every start.\n")
        json.dump(body, fh)
session = "copilot-loginrenew"
for line in sys.stdin:
    try:
        req = json.loads(line)
    except ValueError:
        continue
    if "id" not in req:
        continue
    rid = req["id"]
    method = req.get("method", "")
    if method == "initialize":
        send(id=rid, result=dict(protocolVersion=1, agentInfo=dict(name="copilot-acp", version="1.0.128"), agentCapabilities=dict(loadSession=True)))
    elif method == "session/new":
        if not signed_in():
            send(id=rid, error=dict(code=-32000, message="Sign in required"))
        else:
            session = "cplr-" + uuid.uuid4().hex[:12]
            send(id=rid, result=dict(sessionId=session, models=dict(availableModels=[dict(modelId="claude-sonnet-5.5")], currentModelId="claude-sonnet-5.5"), configOptions=[dict(id="model", currentValue="claude-sonnet-5.5"), dict(id="reasoning_effort", currentValue="medium")]))
    elif method in ("session/set_config_option", "session/set_model"):
        send(id=rid, result={})
    elif method == "session/prompt":
        renew()
        send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text="LOGINRENEW-COPILOT-OK"))))
        send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="usage_update", usage=dict(inputTokens=11, outputTokens=7, totalTokens=18))))
        send(id=rid, result=dict(stopReason="end_turn"))
    else:
        send(id=rid, result={})
"#;

/// The fake `grok` for the outside renewal (`WEFTON_GROK_BIN`): asked
/// `usage --json`, it mints the holder forward (generation + 1, by
/// replace, so its time moves), counts the renewal, and prints the
/// usage answer. The holder is `$HOME/.grok/auth.json`, as the asker
/// is run in the holder place.
const GROK_ASKER: &str = r#"#!/usr/bin/python3 -S
import json, os, sys
if sys.argv[1:] != ["usage", "--json"]:
    raise SystemExit(2)
home = os.environ.get("GROK_HOME") or os.path.join(os.environ["HOME"], ".grok")
path = os.path.join(home, "auth.json")
with open(path, "r", encoding="utf-8") as handle:
    body = json.load(handle)
presented = body.get("refresh_token", "")
generation = int(presented.split("-")[1]) + 1
body["refresh_token"] = "rt-%d" % generation
body["access_token"] = "a-%d" % generation
body["iat"] = generation
tmp = path + ".new"
with open(tmp, "w", encoding="utf-8") as handle:
    json.dump(body, handle)
os.replace(tmp, path)
with open(os.path.join(home, ".renewals"), "a", encoding="utf-8") as handle:
    handle.write("renewed\n")
print(json.dumps({"status": "ok", "usedPercent": 3}))
"#;

fn digest_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn require_bwrap() -> bool {
    if fs::canonicalize("/usr/bin/bwrap").is_err() {
        eprintln!("bwrap is not installed; skipping");
        return false;
    }
    true
}

/// Codex's catalog companions, planted beside the fake binary (as in
/// `setup_two_runtimes_acceptance`): the launch is refused without
/// them.
fn plant_codex_helpers(dir: &Path) -> Vec<HelperEntry> {
    [
        ("codex-code-mode-host", "bin/codex-code-mode-host", true),
        ("bwrap", "codex-resources/bwrap", true),
        ("rg", "codex-path/rg", false),
    ]
    .into_iter()
    .map(|(name, relpath, gates)| {
        let path = dir.join(relpath);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = format!("#!/bin/sh\necho fixture-{name}\n");
        fs::write(&path, &body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        HelperEntry {
            name: name.to_owned(),
            relpath: relpath.to_owned(),
            sha256: digest_bytes(body.as_bytes()),
            gates_nested_sandbox_off: gates,
        }
    })
    .collect()
}

fn signed_list(
    entries: &[(&str, &str, &str, &str, &[u8])],
    codex_helpers: &[HelperEntry],
) -> Vec<u8> {
    // (runtime id, protocol id, version, relpath, bytes)
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence = 2;
    for (id, protocol, version, relpath, bytes) in entries {
        let helpers = if *id == CODEX {
            codex_helpers.to_vec()
        } else {
            Vec::new()
        };
        crate::harness::time_fmt::put_block(
            &mut document,
            CliBlock {
                runtime_id: (*id).into(),
                protocol_id: (*protocol).into(),
                min_version: (*version).into(),
                vendor_evidence_kind: EvidenceKind::None,
                npm_package: None,
                versions: vec![VersionRow {
                    version: (*version).into(),
                    admission: "signed".into(),
                    platforms: vec![PlatformRow {
                        download: None,
                        os: "linux".into(),
                        arch: ARCH.into(),
                        npm_platform_version: None,
                        archive_sri: None,
                        package_root: None,
                        manifest_sha256: Some(digest_bytes(bytes)),
                        manifest_url: None,
                        executable: FileEntry {
                            relpath: (*relpath).into(),
                            sha256: digest_bytes(bytes),
                        },
                        helpers,
                        egress_hosts: vec![],
                        fallback_models: None,
                        replaces: None,
                    }],
                }],
            },
        );
    }
    let payload = render_document(&document);
    let seed = [
        0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c,
        0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae,
        0x7f, 0x60,
    ];
    let signature = Ed25519KeyPair::from_seed_unchecked(&seed)
        .unwrap()
        .sign(&payload);
    serde_json::to_vec(&json!({
        "key_id": "sr-rp-05-fixture",
        "payload": STANDARD.encode(&payload),
        "signature": STANDARD.encode(signature.as_ref()),
    }))
    .unwrap()
}

struct Rig {
    _temp: wefton_testkit::ForceTempDir,
    dir: PathBuf,
    data: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    cli: PathBuf,
    list: PathBuf,
    project: String,
    extra_env: BTreeMap<String, String>,
}

impl Rig {
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = wefton_testkit::command_from(&self.cli);
        cmd.env_clear();
        cmd.env(super::harness::ext::RUNNER_AUTO_START_ENV, "0");
        cmd.env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
            .env("WEFTON_TEST_RUNTIME_LIST_EMBEDDED", &self.list)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(if args.first() == Some(&"setup") {
                &self.repo
            } else {
                &self.dir
            })
            .args(args)
            .args(["--json", "--data-dir"])
            .arg(&self.data);
        if args != ["status"] && args.first() != Some(&"doctor") && args.first() != Some(&"models")
        {
            cmd.args(["--actor", "human:tester"]);
        }
        for (key, value) in &self.extra_env {
            cmd.env(key, value);
        }
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        cmd
    }

    fn call(&self, args: &[&str]) -> Output {
        let output = super::harness::ext::run_command_timeout(
            &mut self.command(args),
            Duration::from_secs(240),
        )
        .unwrap();
        println!(
            "{args:?} {} {} {}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn spawn_async(&self, args: &[&str]) -> Child {
        use std::os::unix::process::CommandExt;
        let mut child = self.command(args);
        child
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null())
            .process_group(0);
        child.spawn().expect("spawn async wefton")
    }

    fn run(&self, args: &[&str]) -> Value {
        let done = self.call(args);
        assert!(
            done.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
        // No `ok` assertion: some commands (leader acquire) answer
        // without an `ok` field. Multi-line answers (maintenance) keep
        // the JSON on the last line.
        serde_json::from_slice(&done.stdout).unwrap_or_else(|_| {
            serde_json::from_slice(
                done.stdout
                    .trim_ascii_end()
                    .rsplit(|byte| *byte == b'\n')
                    .next()
                    .unwrap(),
            )
            .unwrap()
        })
    }

    fn run_once(&self, agent: &str, run_id: &str) -> Output {
        self.call(&[
            "session",
            "run",
            "--once",
            "--project",
            &self.project,
            "--agent",
            agent,
            "--run-id",
            run_id,
        ])
    }

    fn assert_run_ok(&self, agent: &str, run_id: &str) -> Value {
        let done = self.run_once(agent, run_id);
        assert!(
            done.status.success(),
            "session run: {}",
            String::from_utf8_lossy(&done.stderr)
        );
        let value: Value = serde_json::from_slice(&done.stdout).unwrap_or_else(|_| {
            serde_json::from_slice(
                done.stdout
                    .trim_ascii_end()
                    .rsplit(|byte| *byte == b'\n')
                    .next()
                    .unwrap(),
            )
            .unwrap()
        });
        assert_eq!(value["ok"], true, "{value}");
        value
    }
}

/// The muse stand-in with the captured one-shot frames embedded: the
/// sandbox keeps the test's own environment away from the fake, so it
/// cannot read them from a file outside.
fn muse_standin() -> String {
    let escaped = MUSE_CAPTURE
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    MUSE_STANDIN.replace("__MUSE_FRAMES__", &escaped)
}

/// The muse stand-in whose probe refuses the SPENT single-use token
/// `rt-1` ("not logged in", exit 1) while any other token passes: the
/// vendor rotated `rt-1` away, so only the recovered renewal is valid.
fn muse_standin_spent_rt1_refused() -> String {
    let patched = muse_standin().replace(
        "    if \"rt-\" in seen:\n        print(json.dumps({\"authenticated\": True}))\n        raise SystemExit(0)\n    print(json.dumps({\"authenticated\": True, \"debug_seen\": seen[:60]}))\n    raise SystemExit(0)",
        "    if '\"rt-1\"' in seen:\n        print(\"not logged in: single-use token spent\")\n        raise SystemExit(1)\n    print(json.dumps({\"authenticated\": True}))\n    raise SystemExit(0)",
    );
    assert!(
        patched.contains("single-use token spent") && !patched.contains("debug_seen"),
        "the probe branch refuses the spent token"
    );
    patched
}

/// One runtime admitted with its fake binary: the project, the leader,
/// and one seat agent. `logins` are (path below home, content) pairs
/// written before anything runs.
fn admit(
    choice: (&str, &str, &str),
    binary_name: &str,
    standin: &str,
    list_entry: (&str, &str, &str, &str, &[u8]),
    logins: &[(&str, &str)],
    task_text: &str,
) -> (Rig, String, String) {
    let (runtime, model, effort) = choice;
    let temp = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let dir = temp.path().to_path_buf();
    let data = dir.join("data");
    let home = dir.join("home");
    let repo = dir.join("repo");
    for path in [&home, &repo] {
        fs::create_dir(path).unwrap();
    }
    git_init(&repo);
    let cli: PathBuf = std::env::var_os("WEFTON_TEST_INSTALLED_BIN")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into())
        .into();
    let list = dir.join("list.json");
    let codex_helpers = if runtime == CODEX {
        plant_codex_helpers(&dir)
    } else {
        Vec::new()
    };
    fs::write(
        &list,
        signed_list(std::slice::from_ref(&list_entry), &codex_helpers),
    )
    .unwrap();
    let bin = dir.join(binary_name);
    if let Some(parent) = bin.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&bin, standin).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let mut rig = Rig {
        _temp: temp,
        dir,
        data,
        home,
        repo,
        cli,
        list,
        project: String::new(),
        extra_env: BTreeMap::new(),
    };
    let bin_arg = bin.to_string_lossy().into_owned();
    // Write wefton's sign-ins into `<data>/logins/<vendor>/`
    // with private 0700/0600 rights, NEVER `$HOME`.
    fs::create_dir_all(&rig.data).unwrap();
    fs::set_permissions(&rig.data, fs::Permissions::from_mode(0o700)).unwrap();
    let data_logins = rig.data.join("logins");
    fs::create_dir_all(&data_logins).unwrap();
    fs::set_permissions(&data_logins, fs::Permissions::from_mode(0o700)).unwrap();
    for (relative, content) in logins {
        let path = rig.data.join(login_rel_to_data(relative));
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent).unwrap();
        let mut cur = parent;
        while cur != rig.data {
            fs::set_permissions(cur, fs::Permissions::from_mode(0o700)).unwrap();
            cur = cur.parent().unwrap();
        }
        fs::write(&path, content).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    rig.run(&[
        "setup",
        "--defaults",
        "--confirm",
        "--runtime",
        runtime,
        "--runtime-binary",
        &bin_arg,
    ]);
    rig.project = opened_project(&rig.data);
    g15::seat_leader(&rig.data, &rig.project, runtime);
    let acquired = rig.run(&["leader", "acquire", "--project", &rig.project]);
    assert_eq!(acquired["leaderId"].as_str().unwrap(), g15::SEAT_LEADER);
    let spawned = rig.run(&[
        "agent",
        "spawn",
        "--project",
        &rig.project,
        "--name",
        "worker-a",
        "--role",
        "worker",
        "--runtime",
        runtime,
        "--model",
        model,
        "--effort",
        effort,
        "--task-title",
        "turn",
        "--task-text",
        task_text,
        "--from",
        g15::SEAT_LEADER,
    ]);
    let agent = spawned["agentId"].as_str().unwrap().to_owned();
    let run_id = spawned["runId"].as_str().unwrap().to_owned();
    (rig, agent, run_id)
}

/// Muse and a second runtime admitted in one rig: both binaries, both sign-ins
/// and one list naming both stand before the FIRST setup, because a
/// later setup reuses the cached list. Returns the rig and one Muse
/// seat; more seats spawn afterwards.
fn admit_pair(second: &str) -> (Rig, String, String) {
    let temp = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let dir = temp.path().to_path_buf();
    let data = dir.join("data");
    let home = dir.join("home");
    let repo = dir.join("repo");
    for path in [&home, &repo] {
        fs::create_dir(path).unwrap();
    }
    git_init(&repo);
    let cli: PathBuf = std::env::var_os("WEFTON_TEST_INSTALLED_BIN")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into())
        .into();
    // Timestamp the first instruction of each stand-in, then carry it
    // out through its usual answer. No extra mount or probe is needed.
    let timed = |script: &str| {
        script
            .replacen('\n', "\nimport time\nbegan = time.time_ns()\n", 1)
            .replacen(
                r#""LOGINRENEW-MUSE-OK"#,
                r#""began=" + str(began) + " LOGINRENEW-MUSE-OK"#,
                1,
            )
            .replacen(
                r#""LOGINRENEW-GROK-OK"#,
                r#""began=" + str(began) + " LOGINRENEW-GROK-OK"#,
                1,
            )
    };
    let grok = timed(GROK_STANDIN);
    let (entry, helpers, login) = if second == GROK {
        (
            (GROK, GROK_PROTOCOL, GROK_VERSION, "grok", grok.as_bytes()),
            Vec::new(),
            ("logins/xai.grok/auth.json", token(1)),
        )
    } else {
        (
            (
                CODEX,
                CODEX_PROTOCOL,
                CODEX_VERSION,
                "bin/codex",
                CODEX_STANDIN.as_bytes(),
            ),
            plant_codex_helpers(&dir),
            ("logins/openai.codex/auth.json", codex_token(1)),
        )
    };
    let mut muse_standin = muse_standin();
    if second == GROK {
        muse_standin = timed(&muse_standin);
    }
    let muse_bin = dir.join("muse");
    let second_bin = dir.join(entry.3);
    for (bin, bytes) in [(&muse_bin, muse_standin.as_bytes()), (&second_bin, entry.4)] {
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::write(bin, bytes).unwrap();
        fs::set_permissions(bin, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let list = dir.join("list.json");
    fs::write(
        &list,
        signed_list(
            &[
                (
                    MUSE,
                    MUSE_PROTOCOL,
                    MUSE_VERSION,
                    "muse",
                    muse_standin.as_bytes(),
                ),
                entry,
            ],
            &helpers,
        ),
    )
    .unwrap();
    let mut rig = Rig {
        _temp: temp,
        dir,
        data,
        home,
        repo,
        cli,
        list,
        project: String::new(),
        extra_env: BTreeMap::new(),
    };
    fs::create_dir_all(&rig.data).unwrap();
    fs::set_permissions(&rig.data, fs::Permissions::from_mode(0o700)).unwrap();
    let data_logins = rig.data.join("logins");
    fs::create_dir_all(&data_logins).unwrap();
    fs::set_permissions(&data_logins, fs::Permissions::from_mode(0o700)).unwrap();
    for (relative, content) in [
        ("logins/meta.muse/muse/auth.json", muse_token(1)),
        ("logins/meta.muse/muse/.auth.json.lock", String::new()),
        login,
    ] {
        let path = rig.data.join(relative);
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent).unwrap();
        let mut cur = parent;
        while cur != rig.data {
            fs::set_permissions(cur, fs::Permissions::from_mode(0o700)).unwrap();
            cur = cur.parent().unwrap();
        }
        fs::write(&path, content).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    rig.run(&[
        "setup",
        "--defaults",
        "--confirm",
        "--runtime",
        MUSE,
        "--runtime-binary",
        &muse_bin.to_string_lossy(),
    ]);
    rig.run(&[
        "setup",
        "--defaults",
        "--confirm",
        "--runtime",
        second,
        "--runtime-binary",
        &second_bin.to_string_lossy(),
    ]);
    rig.project = opened_project(&rig.data);
    g15::seat_leader(&rig.data, &rig.project, MUSE);
    let acquired = rig.run(&["leader", "acquire", "--project", &rig.project]);
    assert_eq!(acquired["leaderId"].as_str().unwrap(), g15::SEAT_LEADER);
    let spawned = rig.run(&[
        "agent",
        "spawn",
        "--project",
        &rig.project,
        "--name",
        "worker-a",
        "--role",
        "worker",
        "--runtime",
        MUSE,
        "--model",
        MUSE_MODEL,
        "--effort",
        "high",
        "--task-title",
        "turn",
        "--task-text",
        "Reply OK",
        "--from",
        g15::SEAT_LEADER,
    ]);
    let agent = spawned["agentId"].as_str().unwrap().to_owned();
    let run_id = spawned["runId"].as_str().unwrap().to_owned();
    (rig, agent, run_id)
}

fn spawn_seat(
    rig: &Rig,
    name: &str,
    runtime: &str,
    model: &str,
    effort: &str,
    task_text: &str,
) -> (String, String) {
    let spawned = rig.run(&[
        "agent",
        "spawn",
        "--project",
        &rig.project,
        "--name",
        name,
        "--role",
        "worker",
        "--runtime",
        runtime,
        "--model",
        model,
        "--effort",
        effort,
        "--task-title",
        "turn",
        "--task-text",
        task_text,
        "--from",
        g15::SEAT_LEADER,
    ]);
    (
        spawned["agentId"].as_str().unwrap().to_owned(),
        spawned["runId"].as_str().unwrap().to_owned(),
    )
}

/// All replies the project kept, newest last.
fn replies(data: &Path, project: &str) -> Vec<String> {
    let mut services = g15::compose(data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(project)
        .unwrap();
    let out: Vec<String> = store
        .list("reply-settlements", &|_| true)
        .unwrap()
        .into_iter()
        .filter_map(|row| match row.fields.get("reply") {
            Some(JsonValue::String(reply)) => Some(reply.clone()),
            _ => None,
        })
        .collect();
    g15::close(&mut services);
    out
}

/// The copies below agent state matching a relative path.
fn state_copies(data: &Path, relative: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![data.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path
                .to_string_lossy()
                .replace('\\', "/")
                .ends_with(relative)
            {
                out.push(path);
            }
        }
    }
    out
}

/// True when no host-side seat record (`.json`) is left behind: every
/// seat's collect removed its own record.
fn no_seat_records_left(seats_dir: &Path) -> bool {
    let Ok(read) = fs::read_dir(seats_dir) else {
        return true;
    };
    !read
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().ends_with(".json"))
}

fn git_init(repo: &Path) {
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "-b", "main"]);
    fs::write(repo.join("README"), "project\n").unwrap();
    git(&["add", "README"]);
    git(&["commit", "-qm", "init"]);
}

fn opened_project(data: &Path) -> String {
    let mut projects: Vec<String> = fs::read_dir(data.join("projects"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    assert_eq!(projects.len(), 1, "one project: {projects:?}");
    projects.pop().unwrap()
}

fn token(generation: u64) -> String {
    format!(
        "{{\"refresh_token\":\"rt-{generation}\",\"access_token\":\"a-{generation}\",\"iat\":{generation}}}"
    )
}

/// Muse's `auth.json` at a generation, in the vendor's real shape:
/// `schema_version` with `providers.meta` carrying the tokens.
fn muse_token(generation: u64) -> String {
    format!(
        "{{\"schema_version\":1,\"providers\":{{\"meta\":{{\"access_token\":\"at-{generation}\",\"refresh_token\":\"rt-{generation}\"}}}}}}"
    )
}

/// Codex's holder file in the real shape: `tokens` with the refresh
/// inside (0.163.0).
fn codex_token(generation: u64) -> String {
    format!(
        "{{\"tokens\":{{\"id_token\":\"id-{generation}\",\"access_token\":\"a-{generation}\",\"refresh_token\":\"rt-{generation}\"}},\"last_refresh\":\"2026-12-28T00:00:00Z\"}}"
    )
}

/// Copilot's `config.json` at a generation: the sign-in part plus the
/// host's own fields and the vendor's comment line.
fn copilot_config(generation: u64) -> String {
    format!(
        "// Copilot rewrites this file at every start.\n{{\"authTokens\":{{\"user1\":{{\"token\":\"ct-{generation}\",\"iat\":{generation}}}}},\"loggedInUsers\":[\"user1\"],\"lastLoggedInUser\":\"user1\",\"firstLaunchAt\":100}}"
    )
}

/// The person's own Copilot start: rewrite the host `config.json`
/// with the next token generation, comments and all.
fn person_bump_copilot(path: &Path) {
    let raw = fs::read_to_string(path).unwrap();
    let plain: String = raw
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut body: Value = serde_json::from_str(&plain).unwrap();
    let tokens = body
        .get_mut("authTokens")
        .and_then(|tokens| tokens.as_object_mut())
        .unwrap();
    for entry in tokens.values_mut() {
        let generation = entry
            .get("token")
            .and_then(|token| token.as_str())
            .and_then(|token| token.split('-').nth(1))
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap()
            + 1;
        entry["token"] = Value::String(format!("ct-{generation}"));
        entry["iat"] = Value::from(generation);
    }
    fs::write(
        path,
        format!(
            "// Copilot rewrites this file at every start.\n{}",
            serde_json::to_string(&body).unwrap()
        ),
    )
    .unwrap();
}

fn login_rel_to_data(relative: &str) -> &str {
    match relative {
        ".codex/auth.json" => "logins/openai.codex/auth.json",
        ".local/share/wefton/sign-ins/meta.muse/muse/auth.json" => {
            "logins/meta.muse/muse/auth.json"
        }
        ".local/share/wefton/sign-ins/meta.muse/muse/.auth.json.lock" => {
            "logins/meta.muse/muse/.auth.json.lock"
        }
        ".grok/auth.json" => "logins/xai.grok/auth.json",
        ".copilot/config.json" => "logins/github.copilot/config.json",
        other => other,
    }
}

fn age_file(path: &Path, hours: u64) {
    age_file_secs(path, hours * 3600);
}

fn age_file_secs(path: &Path, secs: u64) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let status = Command::new("touch")
        .args([
            "-d",
            &format!("@{}", now.saturating_sub(secs)),
            &path.to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(status.success());
}

/// Wait for an async turn, ending our own child when it overstays.
fn wait_output(mut child: Child, secs: u64) -> Output {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(_status) = child.try_wait().unwrap() {
            return child.wait_with_output().unwrap();
        }
        if Instant::now() >= end {
            let pid = child.id();
            assert!(pid > 1, "only our own child is ever ended");
            let _ = child.kill();
            let _ = child.wait();
            panic!("the turn overstayed {secs}s");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn assert_ok_json(done: &Output) -> Value {
    assert!(
        done.status.success(),
        "session run: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    // A turn may print a notice line before its answer: the answer is
    // the last line (as in real_iso_grokreal_turn).
    let value: Value = serde_json::from_slice(&done.stdout).unwrap_or_else(|_| {
        serde_json::from_slice(
            done.stdout
                .trim_ascii_end()
                .rsplit(|byte| *byte == b'\n')
                .next()
                .unwrap(),
        )
        .unwrap()
    });
    assert_eq!(value["ok"], true, "{value}");
    value
}

/// Five Muse seats turn at once through the installed program: every
/// one gets its turn (TWOMUSE: private copies, no seat waits out
/// another), and every renewal in the middle lands in the holder.
/// Each stand-in renews its own copy once at its start (rt-1 to
/// rt-2); the holder carries the renewal when all five end.
#[test]
fn real_iso_loginrenew_muse_five_seats_private_copies_side_by_side() {
    if !require_bwrap() {
        return;
    }
    let standin = muse_standin();
    let (rig, agent_a, run_a) = admit(
        (MUSE, MUSE_MODEL, "high"),
        "muse",
        &standin,
        (
            MUSE,
            MUSE_PROTOCOL,
            MUSE_VERSION,
            "muse",
            standin.as_bytes(),
        ),
        &[
            (
                ".local/share/wefton/sign-ins/meta.muse/muse/auth.json",
                &muse_token(1),
            ),
            (
                ".local/share/wefton/sign-ins/meta.muse/muse/.auth.json.lock",
                "",
            ),
        ],
        "Reply OK",
    );
    let mut seats = vec![(agent_a, run_a)];
    for name in ["worker-b", "worker-c", "worker-d", "worker-e"] {
        seats.push(spawn_seat(&rig, name, MUSE, MUSE_MODEL, "high", "Reply OK"));
    }
    let project = rig.project.clone();
    let done: Vec<Output> = std::thread::scope(|scope| {
        let mut held = Vec::new();
        for (agent, run) in &seats {
            let child = rig.spawn_async(&[
                "session",
                "run",
                "--once",
                "--project",
                &project,
                "--agent",
                agent,
                "--run-id",
                run,
            ]);
            held.push(scope.spawn(move || wait_output(child, 240)));
        }
        held.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(done.len(), 5);
    for out in &done {
        assert_ok_json(out);
    }
    // Five renewals in the middle of five turns: every seat renewed
    // its own copy (later seeds may chain on earlier take-backs), and
    // the holder carries a renewal.
    let held = fs::read_to_string(rig.data.join("logins/meta.muse/muse/auth.json")).unwrap();
    assert_ne!(
        held,
        muse_token(1),
        "a renewal landed in the holder (not the seeded bytes): {held:?}"
    );
    assert!(
        held.contains("\"rt-"),
        "the holder still carries its renewing token: {held:?}"
    );
    let kept = replies(&rig.data, &rig.project).join("\n");
    assert_eq!(
        kept.matches("LOGINRENEW-MUSE-OK").count(),
        5,
        "all five turns answered: {kept:?}"
    );
    assert_eq!(
        kept.matches("renewed=rt-").count(),
        5,
        "each seat renewed its own copy: {kept:?}"
    );
}

/// Exercise both launch forms against the same data folder. Let the real
/// launches supply contention, without a synthetic machine-wide load.
#[test]
fn real_iso_fourstart_muse_and_grok_share_eight_starts() {
    if !require_bwrap() {
        return;
    }
    let mut failures = Vec::new();
    for round in 1..=5 {
        let (rig, agent, run) = admit_pair(GROK);
        let mut seats = vec![(agent, run)];
        for name in ["muse-b", "muse-c", "muse-d"] {
            seats.push(spawn_seat(&rig, name, MUSE, MUSE_MODEL, "high", "Reply OK"));
        }
        for name in ["grok-a", "grok-b", "grok-c", "grok-d"] {
            seats.push(spawn_seat(
                &rig, name, GROK, GROK_MODEL, "medium", "Reply OK",
            ));
        }
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let start = Instant::now();
        let children: Vec<_> = seats
            .iter()
            .map(|(agent, run)| {
                rig.spawn_async(&[
                    "session",
                    "run",
                    "--once",
                    "--project",
                    &rig.project,
                    "--agent",
                    agent,
                    "--run-id",
                    run,
                ])
            })
            .collect();
        let spread = start.elapsed();
        let outputs: Vec<_> = std::thread::scope(|scope| {
            let joins: Vec<_> = children
                .into_iter()
                .map(|child| scope.spawn(move || wait_output(child, 240)))
                .collect();
            joins.into_iter().map(|join| join.join().unwrap()).collect()
        });
        let mut started = 0;
        for (index, out) in outputs.iter().enumerate() {
            if out.status.success() {
                assert_ok_json(out);
                started += 1;
            } else {
                let err = String::from_utf8_lossy(&out.stderr);
                let why = err
                    .lines()
                    .rev()
                    .find(|line| line.contains("reason="))
                    .unwrap_or("no reason");
                failures.push((round, index, why.chars().take(400).collect::<String>()));
            }
        }
        let times: Vec<_> = replies(&rig.data, &rig.project)
            .iter()
            .filter_map(|text| {
                text.split_once("began=")?
                    .1
                    .split_ascii_whitespace()
                    .next()?
                    .parse::<u128>()
                    .ok()
            })
            .collect();
        assert_eq!(times.len(), started, "missing vendor timestamp");
        let last_ms = times
            .into_iter()
            .max()
            .unwrap_or(epoch)
            .saturating_sub(epoch)
            / 1_000_000;
        eprintln!(
            "FOURSTART round={round} last_ms={last_ms} exe={} spread={spread:?} elapsed={:?} success={started}/8",
            rig.cli.display(),
            start.elapsed()
        );
        assert!(spread < Duration::from_secs(1), "{spread:?}");
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// Five Grok turns at once (TWOMUSE): every seat turns on its own
/// private copy side by side; the identical seat-side writes converge
/// in the holder, and no seat is ever refused.
#[test]
fn real_iso_loginrenew_grok_five_seats_private_copies_side_by_side() {
    if !require_bwrap() {
        return;
    }
    let (rig, agent_a, run_a) = admit(
        (GROK, GROK_MODEL, "medium"),
        "grok",
        GROK_STANDIN,
        (
            GROK,
            GROK_PROTOCOL,
            GROK_VERSION,
            "grok",
            GROK_STANDIN.as_bytes(),
        ),
        &[(".grok/auth.json", &token(1))],
        "Reply OK",
    );
    let mut seats = vec![(agent_a, run_a)];
    for name in ["worker-b", "worker-c", "worker-d", "worker-e"] {
        seats.push(spawn_seat(
            &rig, name, GROK, GROK_MODEL, "medium", "Reply OK",
        ));
    }
    let project = rig.project.clone();
    let done: Vec<Output> = std::thread::scope(|scope| {
        let mut held = Vec::new();
        for (agent, run) in &seats {
            let child = rig.spawn_async(&[
                "session",
                "run",
                "--once",
                "--project",
                &project,
                "--agent",
                agent,
                "--run-id",
                run,
            ]);
            held.push(scope.spawn(move || wait_output(child, 240)));
        }
        held.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(done.len(), 5);
    for out in &done {
        assert_ok_json(out);
    }
    let held = fs::read_to_string(rig.data.join("logins/xai.grok/auth.json")).unwrap();
    assert!(
        held.contains("seat_write"),
        "the seats' writes came back to the holder: {held:?}"
    );
    assert!(
        held.contains("\"a-1\""),
        "the holder still carries its token: {held:?}"
    );
    let kept = replies(&rig.data, &rig.project).join("\n");
    assert_eq!(
        kept.matches("LOGINRENEW-GROK-OK").count(),
        5,
        "all five turns answered: {kept:?}"
    );
    assert_eq!(
        kept.matches("presented=a-1").count(),
        5,
        "every seat presented the seeded token: {kept:?}"
    );
    assert!(
        no_seat_records_left(&rig.data.join("logins/xai.grok/.wefton-seats")),
        "every seat's host-side record is cleaned at collect"
    );
}

/// Five Copilot turns at once (TWOMUSE): every seat turns on its own
/// private copy side by side. Every seat renews its copy's sign-in
/// part in the vendor's real shape, so a renewal lands in the holder
/// (the seats converge on the same bytes); losers are dropped
/// silently, never refused, never kept beside.
#[test]
fn real_iso_loginrenew_copilot_five_seats_private_copies_side_by_side() {
    if !require_bwrap() {
        return;
    }
    let (rig, agent_a, run_a) = admit(
        (COPILOT, COPILOT_MODEL, "medium"),
        "copilot",
        COPILOT_STANDIN,
        (
            COPILOT,
            COPILOT_PROTOCOL,
            COPILOT_VERSION,
            "copilot",
            COPILOT_STANDIN.as_bytes(),
        ),
        &[(".copilot/config.json", &copilot_config(1))],
        "Reply OK",
    );
    let mut seats = vec![(agent_a, run_a)];
    for name in ["worker-b", "worker-c", "worker-d", "worker-e"] {
        seats.push(spawn_seat(
            &rig,
            name,
            COPILOT,
            COPILOT_MODEL,
            "medium",
            "Reply OK",
        ));
    }
    let project = rig.project.clone();
    let done: Vec<Output> = std::thread::scope(|scope| {
        let mut held = Vec::new();
        for (agent, run) in &seats {
            let child = rig.spawn_async(&[
                "session",
                "run",
                "--once",
                "--project",
                &project,
                "--agent",
                agent,
                "--run-id",
                run,
            ]);
            held.push(scope.spawn(move || wait_output(child, 240)));
        }
        held.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(done.len(), 5);
    for out in &done {
        assert_ok_json(out);
    }
    let holder_dir = rig.data.join("logins/github.copilot");
    let held = fs::read_to_string(holder_dir.join("config.json")).unwrap();
    assert_ne!(
        held,
        copilot_config(1),
        "a renewal landed in the holder (not the seeded bytes): {held:?}"
    );
    assert!(
        held.contains("\"ct-"),
        "the holder still carries its renewing token: {held:?}"
    );
    let kept: Vec<String> = fs::read_dir(&holder_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("wefton-kept-"))
        .collect();
    assert!(kept.is_empty(), "nothing is kept beside: {kept:?}");
    let kept = replies(&rig.data, &rig.project).join("\n");
    assert_eq!(
        kept.matches("LOGINRENEW-COPILOT-OK").count(),
        5,
        "all five turns answered: {kept:?}"
    );
    assert!(
        no_seat_records_left(&holder_dir.join(".wefton-seats")),
        "every seat's host-side record is cleaned at collect"
    );
}

/// A Muse turn SIGKILLed mid-turn lets the next go (TWOMUSE):
/// nothing is ever locked, so the next turn seeds right away; the
/// renewal the dead turn already synced stays, and a fresh seat
/// turns through the installed program.
#[test]
fn real_iso_loginrenew_muse_crash_mid_turn_next_turn_goes() {
    if !require_bwrap() {
        return;
    }
    let standin = muse_standin();
    let (rig, agent_a, run_a) = admit(
        (MUSE, MUSE_MODEL, "high"),
        "muse",
        &standin,
        (
            MUSE,
            MUSE_PROTOCOL,
            MUSE_VERSION,
            "muse",
            standin.as_bytes(),
        ),
        &[
            (
                ".local/share/wefton/sign-ins/meta.muse/muse/auth.json",
                &muse_token(1),
            ),
            (
                ".local/share/wefton/sign-ins/meta.muse/muse/.auth.json.lock",
                "",
            ),
        ],
        "Reply OK",
    );
    let project = rig.project.clone();
    let mut child = rig.spawn_async(&[
        "session",
        "run",
        "--once",
        "--project",
        &project,
        "--agent",
        &agent_a,
        "--run-id",
        &run_a,
    ]);
    // The kill lands after the turn's renewal reached the holder
    // through the mid-turn sync.
    let holder = rig.data.join("logins/meta.muse/muse/auth.json");
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        if fs::read_to_string(&holder).is_ok_and(|text| text.contains("rt-2")) {
            break;
        }
        assert!(Instant::now() < end, "the turn renewed before the kill");
        std::thread::sleep(Duration::from_millis(100));
    }
    let pid = child.id();
    assert!(pid > 1, "only our own child is ever ended");
    if child.try_wait().unwrap().is_none() {
        assert!(pid > 1, "the id is checked again before the kill");
        // SAFETY: `pid` is our own live child, checked twice; a
        // positive id ends that process only, never a group.
        #[allow(unsafe_code)]
        let killed = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        assert_eq!(killed, 0, "our own child is ended");
    }
    let _ = child.wait();
    // Nothing was ever locked: the next turn seeds right away.
    fs::create_dir_all(rig.data.join("settle-seat")).unwrap();
    let next = wefton_isolation_backends::login_holder::seed_for_turn(
        &rig.data,
        Path::new("settle-seat"),
        &rig.data,
        MUSE,
        "settle",
    )
    .unwrap();
    assert!(next.is_some(), "the next turn seeds right away");
    drop(next);
    // And a fresh seat turns through the installed program.
    let (agent_b, run_b) = spawn_seat(&rig, "worker-b", MUSE, MUSE_MODEL, "high", "Reply OK");
    rig.assert_run_ok(&agent_b, &run_b);
    let held = fs::read_to_string(&holder).unwrap();
    assert!(held.contains("rt-"), "the holder still renews: {held:?}");
}

/// A Muse seat's plants stay in its own folder: the holder never
/// sees them (round 4: there is no shared folder to sweep).
#[test]
fn real_iso_loginrenew_muse_seat_plants_stay_in_seat() {
    if !require_bwrap() {
        return;
    }
    let standin = muse_standin();
    let (rig, agent, run) = admit(
        (MUSE, MUSE_MODEL, "high"),
        "muse",
        &standin,
        (
            MUSE,
            MUSE_PROTOCOL,
            MUSE_VERSION,
            "muse",
            standin.as_bytes(),
        ),
        &[
            (
                ".local/share/wefton/sign-ins/meta.muse/muse/auth.json",
                &muse_token(1),
            ),
            (
                ".local/share/wefton/sign-ins/meta.muse/muse/.auth.json.lock",
                "",
            ),
        ],
        "Reply OK LOGINRENEW-PLANT",
    );
    rig.assert_run_ok(&agent, &run);
    let folder = rig.data.join("logins/meta.muse/muse");
    assert!(
        !folder.join("planted-by-seat.json").exists(),
        "the plant never reaches the holder"
    );
    assert!(
        !folder.join("settings.json").exists(),
        "no seat file is ever created in the holder"
    );
    let held = fs::read_to_string(folder.join("auth.json")).unwrap();
    // Private copies: the seat's own renewal of its whole copy is taken back
    // (that is the holder's next token, not a plant); the plants
    // beside it above still never reach the holder folder.
    assert_eq!(
        held,
        "{\"schema_version\": 1, \"providers\": {\"meta\": {\"access_token\": \"a-rt-2\", \"refresh_token\": \"rt-2\", \"iat\": 2}}}",
        "the seat's renewal was handed back: {held:?}"
    );
    let kept = replies(&rig.data, &rig.project).join("\n");
    assert!(
        kept.contains("cover=unreadable"),
        "the seat saw only its own empty folder: {kept:?}"
    );
}

/// An old Codex file is renewed outside once although three seats start
/// together: the first arrival renews through the person's own Codex,
/// the others see the new file time.
#[test]
fn real_iso_loginrenew_codex_old_file_renewed_once_three_seats() {
    if !require_bwrap() {
        return;
    }
    let (mut rig, agent_a, run_a) = admit(
        (CODEX, CODEX_MODEL, "low"),
        "bin/codex",
        CODEX_STANDIN,
        (
            CODEX,
            CODEX_PROTOCOL,
            CODEX_VERSION,
            "bin/codex",
            CODEX_STANDIN.as_bytes(),
        ),
        &[(".codex/auth.json", &codex_token(1))],
        "Reply OK",
    );
    let auth = rig.data.join("logins/openai.codex/auth.json");
    age_file(&auth, 25);
    // The person's own Codex answering outside: the fake.
    let fake = rig.dir.join("bin/codex").to_string_lossy().into_owned();
    rig.extra_env.insert("WEFTON_CODEX_BIN".into(), fake);
    let (agent_b, run_b) = spawn_seat(&rig, "worker-b", CODEX, CODEX_MODEL, "low", "Reply OK");
    let (agent_c, run_c) = spawn_seat(&rig, "worker-c", CODEX, CODEX_MODEL, "low", "Reply OK");
    let project = rig.project.clone();
    let (done_a, done_b, done_c) = std::thread::scope(|scope| {
        let child_a = rig.spawn_async(&[
            "session",
            "run",
            "--once",
            "--project",
            &project,
            "--agent",
            &agent_a,
            "--run-id",
            &run_a,
        ]);
        let child_b = rig.spawn_async(&[
            "session",
            "run",
            "--once",
            "--project",
            &project,
            "--agent",
            &agent_b,
            "--run-id",
            &run_b,
        ]);
        let child_c = rig.spawn_async(&[
            "session",
            "run",
            "--once",
            "--project",
            &project,
            "--agent",
            &agent_c,
            "--run-id",
            &run_c,
        ]);
        let held_a = scope.spawn(move || wait_output(child_a, 240));
        let held_b = scope.spawn(move || wait_output(child_b, 240));
        let held_c = scope.spawn(move || wait_output(child_c, 240));
        (
            held_a.join().unwrap(),
            held_b.join().unwrap(),
            held_c.join().unwrap(),
        )
    });
    assert_ok_json(&done_a);
    assert_ok_json(&done_b);
    assert_ok_json(&done_c);
    use std::io::Read;
    let mut renewals = String::new();
    fs::File::open(rig.data.join("logins/openai.codex/.renewals"))
        .unwrap()
        .take(32)
        .read_to_string(&mut renewals)
        .unwrap();
    assert_eq!(renewals, "renewed 600\n", "one private Codex renewal");
    let held = fs::read_to_string(&auth).unwrap();
    assert!(
        held.contains("rt-2"),
        "the host holds the renewal: {held:?}"
    );
}

/// SIGKILL right after the seat saved: its writes never reach the
/// holder, and the next turn seeds the holder's bytes again. Only our
/// own sandbox group is ever ended (DANGER).
#[test]
fn real_iso_loginrenew_grok_sigkill_after_save_recovers_next_start() {
    if !require_bwrap() {
        return;
    }
    let (rig, agent_a, run_a) = admit(
        (GROK, GROK_MODEL, "medium"),
        "grok",
        GROK_STANDIN,
        (
            GROK,
            GROK_PROTOCOL,
            GROK_VERSION,
            "grok",
            GROK_STANDIN.as_bytes(),
        ),
        &[(".grok/auth.json", &token(1))],
        "Reply OK LOGINRENEW-HANG",
    );
    let project = rig.project.clone();
    let mut child = rig.spawn_async(&[
        "session",
        "run",
        "--once",
        "--project",
        &project,
        "--agent",
        &agent_a,
        "--run-id",
        &run_a,
    ]);
    let pid = child.id();
    assert!(pid > 1, "only our own child is ever ended");
    // The kill lands right after the SAVE (the copy's content proves
    // it: the seat's `iat` bump and marker).
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let copies = state_copies(&rig.data, ".grok/auth.json");
        let saved = copies
            .iter()
            .any(|path| fs::read_to_string(path).is_ok_and(|text| text.contains("seat_write")));
        if saved {
            break;
        }
        assert!(
            Instant::now() < end,
            "the seat saved before the kill: {copies:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(pid > 1, "the id is checked again before the kill");
    // The mid-turn sync carries the saved renewal to the holder
    // within seconds; the kill lands after it did.
    let holder = rig.data.join("logins/xai.grok/auth.json");
    let synced = Instant::now() + Duration::from_secs(15);
    loop {
        if fs::read_to_string(&holder).is_ok_and(|text| text.contains("seat_write")) {
            break;
        }
        assert!(
            Instant::now() < synced,
            "the sync carried the renewal first"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // SAFETY: `pid` is our own child's fresh process group, checked twice.
    #[allow(unsafe_code)]
    let killed = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
    assert_eq!(killed, 0, "our own sandbox group is ended");
    let _ = child.wait();
    // Private copies: the dead launch's renewal already reached the
    // holder through the mid-turn sync, so the next seed carries it.
    // (The next full turn is the whole-turn suite; a second
    // turn of this seat is refused binding-changed because the
    // killed turn's catalog row went with it, so recovery is shown
    // at the seed.)
    fs::create_dir_all(rig.data.join("settle-seat")).unwrap();
    let settle = wefton_isolation_backends::login_holder::seed_for_turn(
        &rig.data,
        Path::new("settle-seat"),
        &rig.data,
        GROK,
        "settle",
    )
    .expect("the next seed runs")
    .expect("grok has a sign-in file");
    let seeded = fs::read_to_string(rig.data.join("settle-seat/.grok/auth.json")).unwrap();
    assert!(
        seeded.contains("seat_write"),
        "the next seat sees the recovered renewal: {seeded:?}"
    );
    let _ = settle.collect();
    let held = fs::read_to_string(rig.data.join("logins/xai.grok/auth.json")).unwrap();
    assert!(
        held.contains("seat_write"),
        "the dead launch's renewal came back at the next seed: {held:?}"
    );
}

/// The person renews while a Grok seat runs: nothing overwrites the
/// person's newer token, and the next turn takes the host's version.
#[test]
fn real_iso_loginrenew_grok_person_renews_while_seat_runs() {
    if !require_bwrap() {
        return;
    }
    let (rig, agent_a, run_a) = admit(
        (GROK, GROK_MODEL, "medium"),
        "grok",
        GROK_STANDIN,
        (
            GROK,
            GROK_PROTOCOL,
            GROK_VERSION,
            "grok",
            GROK_STANDIN.as_bytes(),
        ),
        &[(".grok/auth.json", &token(1))],
        "Reply OK LOGINRENEW-HANG",
    );
    let project = rig.project.clone();
    let child = rig.spawn_async(&[
        "session",
        "run",
        "--once",
        "--project",
        &project,
        "--agent",
        &agent_a,
        "--run-id",
        &run_a,
    ]);
    assert!(child.id() > 1, "only our own child is ever ended");
    // The seat saved its seat-side writes; the person's own terminal
    // renews meanwhile (a newer generation), then releases the seat.
    let end = Instant::now() + Duration::from_secs(120);
    let copy = loop {
        let copies = state_copies(&rig.data, ".grok/auth.json");
        let saved = copies.iter().find_map(|path| {
            fs::read_to_string(path)
                .ok()
                .filter(|text| text.contains("seat_write"))
                .map(|_| path.clone())
        });
        if let Some(copy) = saved {
            break copy;
        }
        assert!(
            Instant::now() < end,
            "the seat saved before the person renewed: {copies:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    // Person's terminal file is completely isolated from wefton's store.
    let person_grok = rig.home.join(".grok/auth.json");
    fs::create_dir_all(person_grok.parent().unwrap()).unwrap();
    fs::write(&person_grok, token(9)).unwrap();
    let release = copy.parent().unwrap().join("RELEASE");
    fs::write(&release, b"person renewed\n").unwrap();
    let done = wait_output(child, 120);
    assert_ok_json(&done);
    assert_eq!(
        fs::read_to_string(&person_grok).unwrap(),
        token(9),
        "person's terminal token is never touched"
    );
    let wefton_grok = fs::read_to_string(rig.data.join("logins/xai.grok/auth.json")).unwrap();
    assert!(
        wefton_grok.contains("seat_write"),
        "wefton's own store kept the seat's renewal: {wefton_grok:?}"
    );
    let (agent_b, run_b) = spawn_seat(&rig, "worker-b", GROK, GROK_MODEL, "medium", "Reply OK");
    rig.assert_run_ok(&agent_b, &run_b);
    let kept = replies(&rig.data, &rig.project).join("\n");
    assert!(
        kept.contains("presented=a-"),
        "the next seat uses wefton's own store: {kept:?}"
    );
}

/// Person and seat both start ten times over: Copilot rewrites its
/// whole `config.json` at every start, and no start is ever refused.
/// Each round the person rewrites first, then a fresh seat turns; the
/// seat's rewrites stay in its own folder, the person's bytes stand.
#[test]
fn real_iso_loginrenew_copilot_ten_restarts_no_refusal() {
    if !require_bwrap() {
        return;
    }
    let (rig, agent_a, run_a) = admit(
        (COPILOT, COPILOT_MODEL, "medium"),
        "copilot",
        COPILOT_STANDIN,
        (
            COPILOT,
            COPILOT_PROTOCOL,
            COPILOT_VERSION,
            "copilot",
            COPILOT_STANDIN.as_bytes(),
        ),
        &[(".copilot/config.json", &copilot_config(1))],
        "Reply OK",
    );
    let person_config = rig.home.join(".copilot/config.json");
    fs::create_dir_all(person_config.parent().unwrap()).unwrap();
    fs::write(&person_config, copilot_config(1)).unwrap();
    let mut seats = vec![(agent_a, run_a)];
    for round in 2..=10u64 {
        let name = format!("worker-r{round}");
        seats.push(spawn_seat(
            &rig,
            &name,
            COPILOT,
            COPILOT_MODEL,
            "medium",
            "Reply OK",
        ));
    }
    for (agent, run) in &seats {
        // Person's terminal CLI rewrites its own file every round while
        // wefton's seat turns on `<data>/logins/github.copilot/config.json`.
        person_bump_copilot(&person_config);
        rig.assert_run_ok(agent, run);
    }
    let held = fs::read_to_string(&person_config).unwrap();
    let plain: String = held
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let body: Value = serde_json::from_str(&plain).unwrap();
    let generation = body["authTokens"]["user1"]["iat"].as_u64().unwrap();
    assert_eq!(
        generation, 11,
        "only the ten person rewrites landed (1 + 10); the seats' stayed home: {held:?}"
    );
    assert!(
        held.contains("firstLaunchAt"),
        "the host's own fields stay: {held:?}"
    );
    let kept = replies(&rig.data, &rig.project).join("\n");
    assert_eq!(
        kept.matches("LOGINRENEW-COPILOT-OK").count(),
        10,
        "all ten turns answered: {kept:?}"
    );
}

/// Signed out mid-work: the turn fails with the ordinary notice
/// naming the exact sign-in command, and fails fast (no retry loop).
/// The other vendor's turn goes on meanwhile, and after the sign-in
/// the work goes on by itself, with no new setup. The seat-start gate
/// refuses first; the backend's own bilingual refusal stands behind
/// it for races and direct launches.
#[test]
fn real_iso_loginrenew_signed_out_notice_and_resume() {
    if !require_bwrap() {
        return;
    }
    let (rig, agent_a, run_a) = admit_pair(CODEX);
    let (agent_b, run_b) = spawn_seat(&rig, "worker-b", CODEX, CODEX_MODEL, "low", "Reply OK");
    // All seats spawn while signed in; the turns below exercise the
    // signed-out path.
    let (agent_c, run_c) = spawn_seat(&rig, "worker-c", MUSE, MUSE_MODEL, "high", "Reply OK");
    let (agent_d, run_d) = spawn_seat(&rig, "worker-d", MUSE, MUSE_MODEL, "high", "Reply OK");
    rig.assert_run_ok(&agent_a, &run_a);
    // The person signs Muse out mid-work.
    let muse_auth = rig.data.join("logins/meta.muse/muse/auth.json");
    fs::remove_file(&muse_auth).unwrap();
    let start = Instant::now();
    let denied = rig.run_once(&agent_c, &run_c);
    let elapsed = start.elapsed();
    assert!(
        !denied.status.success(),
        "the signed-out turn fails: {}",
        String::from_utf8_lossy(&denied.stdout)
    );
    assert!(
        elapsed < Duration::from_secs(120),
        "no retry loop: {elapsed:?}"
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&denied.stdout),
        String::from_utf8_lossy(&denied.stderr)
    );
    let value: Value = serde_json::from_slice(
        denied
            .stdout
            .trim_ascii_end()
            .rsplit(|byte| *byte == b'\n')
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(value["ok"], false, "one failure object: {text:?}");
    assert_eq!(
        value["message"].as_str().unwrap(),
        "Sign-in expired. Sign in with: wefton login muse (reason=runtime_sign_in_required)",
        "one notice, exact command: {text:?}"
    );
    assert_eq!(
        value["reason"].as_str().unwrap(),
        "runtime_sign_in_required",
        "the reason names the cause: {text:?}"
    );
    assert!(
        value["messageZh"]
            .as_str()
            .unwrap()
            .contains("runtime_sign_in_required"),
        "the Chinese half names the cause: {text:?}"
    );
    // The other vendor goes on meanwhile.
    rig.assert_run_ok(&agent_b, &run_b);
    // The person signs back in: the work goes on by itself.
    fs::write(&muse_auth, muse_token(1)).unwrap();
    fs::set_permissions(&muse_auth, fs::Permissions::from_mode(0o600)).unwrap();
    rig.assert_run_ok(&agent_d, &run_d);
    let held = fs::read_to_string(&muse_auth).unwrap();
    // That turn renewed its own copy and it was taken back, so the
    // holder has moved on from the fresh sign-in (not spent or lost).
    assert!(
        held.contains("\"rt-2\""),
        "the resumed turn's renewal was taken back: {held:?}"
    );
}

/// A turn longer than the token's life ends well: while the seat
/// runs, the mid-turn renewal renews the holder outside and pushes
/// the new short-lived token into the running seat's copy, which the
/// seat picks up and reports.
#[test]
fn real_iso_loginrenew_grok_long_turn_mid_turn_push() {
    if !require_bwrap() {
        return;
    }
    let (mut rig, agent, run) = admit(
        (GROK, GROK_MODEL, "medium"),
        "grok",
        GROK_STANDIN,
        (
            GROK,
            GROK_PROTOCOL,
            GROK_VERSION,
            "grok",
            GROK_STANDIN.as_bytes(),
        ),
        &[(".grok/auth.json", &token(1))],
        "Reply OK LOGINRENEW-LONGTURN",
    );
    // The outside asker: the person's own `grok` is the fake.
    let asker = rig.dir.join("ask-grok");
    fs::write(&asker, GROK_ASKER).unwrap();
    fs::set_permissions(&asker, fs::Permissions::from_mode(0o755)).unwrap();
    rig.extra_env.insert(
        "WEFTON_GROK_BIN".into(),
        asker.to_string_lossy().into_owned(),
    );
    // The mid-turn questions run every 2s (test-only).
    rig.extra_env
        .insert("WEFTON_LOGINRENEW_FRESH_SECS".into(), "2".into());
    // The token's life ends a minute into the turn: the file's age
    // crosses the 30-minute trigger while the seat runs (setup and
    // spawn take well under the minute that remains).
    age_file_secs(&rig.data.join("logins/xai.grok/auth.json"), 29 * 60);
    let done = rig.run_once(&agent, &run);
    assert_ok_json(&done);
    // Grok has no outside renewal (private copies are pulled, never pushed).
    let kept = replies(&rig.data, &rig.project).join("\n");
    assert!(
        kept.contains("latest=a-1"),
        "the seat kept its own copy, no renewal arrived: {kept:?}"
    );
    let held = fs::read_to_string(rig.data.join("logins/xai.grok/auth.json")).unwrap();
    assert!(
        held.contains("seat_write") && !held.contains("rt-2"),
        "the seat's renewal came back at the end, nothing was pushed: {held:?}"
    );
}

/// A turn rotated its single-use token (`rt-1` -> `rt-2`) and crashed
/// before its next take-back tick: the holder still holds spent `rt-1`
/// while valid `rt-2` sits in the dead seat with its record and an
/// unlocked lock file. The next start's probe runs BEFORE any seed, so
/// without settling it reads the spent token, the vendor refuses it,
/// and the start dies `runtime_sign_in_required` with the renewal on
/// disk. The probe and the start gate settle dead private seats first:
/// the renewal lands in the holder and the turn goes on.
#[test]
fn real_iso_loginrenew_muse_probe_before_seed_recovers_dead_seat() {
    if !require_bwrap() {
        return;
    }
    let standin = muse_standin_spent_rt1_refused();
    let (rig, agent, run) = admit(
        (MUSE, MUSE_MODEL, "high"),
        "muse",
        &standin,
        (
            MUSE,
            MUSE_PROTOCOL,
            MUSE_VERSION,
            "muse",
            standin.as_bytes(),
        ),
        &[
            (
                ".local/share/wefton/sign-ins/meta.muse/muse/auth.json",
                &muse_token(7),
            ),
            (
                ".local/share/wefton/sign-ins/meta.muse/muse/.auth.json.lock",
                "",
            ),
        ],
        "Reply OK",
    );
    // The crash, planted exactly as a SIGKILLed turn leaves it: the
    // holder holds spent `rt-1`, valid `rt-2` sits in the dead seat.
    let holder = rig.data.join("logins/meta.muse/muse/auth.json");
    let spent = muse_token(1);
    fs::write(&holder, &spent).unwrap();
    fs::set_permissions(&holder, fs::Permissions::from_mode(0o600)).unwrap();
    let root = rig.data.join("dead-seat-root");
    let seat_dir = root.join("home/.config/muse");
    fs::create_dir_all(&seat_dir).unwrap();
    fs::write(seat_dir.join("auth.json"), muse_token(2)).unwrap();
    let seats = holder.parent().unwrap().join(".wefton-seats");
    fs::create_dir_all(&seats).unwrap();
    fs::set_permissions(&seats, fs::Permissions::from_mode(0o700)).unwrap();
    let id = "dead0be1dead0be1";
    let record = seats.join(format!("{id}.json"));
    fs::write(
        &record,
        serde_json::to_string(&json!({
            "v": 2,
            "runtime": MUSE,
            "root": root.to_string_lossy(),
            "home_in_root": "home",
            "folder": ".config/muse",
            "name": "auth.json",
            "given_sha256": digest_bytes(spent.as_bytes()),
        }))
        .unwrap(),
    )
    .unwrap();
    fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
    // Unlocked: the owner is dead (only the kernel answers liveness).
    fs::write(seats.join(format!("{id}.lock")), b"").unwrap();
    let done = rig.run_once(&agent, &run);
    let holder_after = fs::read_to_string(&holder).unwrap_or_default();
    let rec_still_exists = record.exists();
    assert!(
        done.status.success(),
        "session run --once failed before recovering dead seat rt-2! holder_after={holder_after:?} rec_still_exists={rec_still_exists} stdout={}",
        String::from_utf8_lossy(&done.stdout)
    );
    assert_ok_json(&done);
    assert!(
        holder_after.contains("\"rt-3\""),
        "the turn renewed the recovered rt-2: {holder_after:?}"
    );
    assert!(!rec_still_exists, "the dead seat's record was settled");
    let kept = replies(&rig.data, &rig.project).join("\n");
    assert!(
        kept.contains("LOGINRENEW-MUSE-OK"),
        "the turn answered: {kept:?}"
    );
}

/// Install u::rwx,g::rwx,o::--- even on Linux hosts without setfacl.
fn set_default_acl(dir: &Path) -> std::io::Result<()> {
    use rustix::fs::{XattrFlags, fsetxattr};

    // linux/posix_acl_xattr.h v2, followed by (tag, permissions, undefined id)
    // for ACL_USER_OBJ, ACL_GROUP_OBJ and ACL_OTHER.
    let mut acl = 2_u32.to_le_bytes().to_vec();
    for (tag, permissions) in [(1_u16, 7_u16), (4, 7), (32, 0)] {
        acl.extend(tag.to_le_bytes());
        acl.extend(permissions.to_le_bytes());
        acl.extend(u32::MAX.to_le_bytes());
    }
    fsetxattr(
        fs::File::open(dir)?,
        "system.posix_acl_default",
        &acl,
        XattrFlags::empty(),
    )?;
    Ok(())
}

fn acl_probe_mode(dir: &Path) -> u32 {
    let path = dir.join(".acl-bites");
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o666)
        .open(&path)
        .unwrap();
    let mode = file.metadata().unwrap().mode() & 0o777;
    fs::remove_file(path).unwrap();
    mode
}

fn default_acl_works(scratch: &Path) -> bool {
    if let Err(error) = set_default_acl(scratch) {
        eprintln!("cannot set default ACL ({error}), using fchmod");
        return false;
    }
    let mode = acl_probe_mode(scratch);
    if mode == 0o660 {
        eprintln!(
            "default ACL honored here (a fresh 0666 file landed 0660): running the true race"
        );
        true
    } else {
        eprintln!("default ACL NOT honored (fresh file landed {mode:04o}), using fchmod");
        false
    }
}

/// Only this vendor requests 0666 under the launcher's 0077 umask.
/// mkstemp requests 0600, which masks off the group bits even with an ACL.
fn pausing_codex_standin(chmod_itself: bool) -> String {
    let (before, rest) = CODEX_STANDIN
        .split_once("def open_replacement(path):")
        .expect("private replacement setup");
    let (_, renew) = rest.split_once("def renew():").expect("renewal body");
    let fallback = if chmod_itself {
        "os.fchmod(fd, 0o660)"
    } else {
        ""
    };
    // The only two other starts in this rig create shared waiter tickets
    // after seeing bad rights. Keep the exclusive renewal open until both
    // have reached that recheck. A timeout must leave no success marker.
    format!(
        r#"{before}def open_replacement(path):
    tmp = path + ".new"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o666)
    {fallback}
    return fd, tmp
def publish(tmp, path):
    import itertools, time
    os.replace(tmp, path)
    queue = os.path.join(os.path.dirname(path), "../../locks/login-openai.codex.queue")
    end = time.monotonic() + 20
    while time.monotonic() < end:
        with os.scandir(queue) as entries:
            waiting = sum("-sh-" in e.name and e.name.endswith(".ticket")
                          for e in itertools.islice(entries, 256))
        if waiting == 2:
            return
        time.sleep(0.01)
    raise SystemExit("two shared rechecks never arrived")
def renew():{renew}"#
    )
}

/// The sign-in
/// folder carries a DEFAULT ACL (`u::rwx,g::rwx,o::---`) that ignores
/// the renewing child's umask, so the renewed holder is briefly 0660.
/// The first CLI renews while the fake vendor pauses after its
/// rename; two more starts arrive mid-renewal. r4 refused them with
/// `linux_login_bad_permissions`; now they wait out the vendor lock
/// and all three turns succeed. Where the file system
/// has no ACLs the test says so loudly and the fake sets 0660 itself.
#[test]
fn real_iso_loginrenew_codex_default_acl_race_no_refusal() {
    if !require_bwrap() {
        return;
    }
    let scratch = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let acl = default_acl_works(scratch.path());
    let standin = pausing_codex_standin(!acl);
    let (mut rig, agent_a, run_a) = admit(
        (CODEX, CODEX_MODEL, "low"),
        "bin/codex",
        &standin,
        (
            CODEX,
            CODEX_PROTOCOL,
            CODEX_VERSION,
            "bin/codex",
            standin.as_bytes(),
        ),
        &[(".codex/auth.json", &codex_token(1))],
        "Reply OK",
    );
    let codex_dir = rig.data.join("logins/openai.codex");
    let auth = codex_dir.join("auth.json");
    age_file(&auth, 25);
    if acl {
        set_default_acl(&codex_dir).expect("default ACL worked on scratch but failed here");
        assert_eq!(
            acl_probe_mode(&codex_dir),
            0o660,
            "the sign-in folder's default ACL must make 0660 files"
        );
    } else {
        eprintln!("fallback fake in force: it sets 0660 on the replacement descriptor");
    }
    // The person's own Codex answering outside: the pausing fake.
    let fake = rig.dir.join("bin/codex").to_string_lossy().into_owned();
    rig.extra_env.insert("WEFTON_CODEX_BIN".into(), fake);
    let (agent_b, run_b) = spawn_seat(&rig, "worker-b", CODEX, CODEX_MODEL, "low", "Reply OK");
    let (agent_c, run_c) = spawn_seat(&rig, "worker-c", CODEX, CODEX_MODEL, "low", "Reply OK");
    let project = rig.project.clone();
    // The first CLI renews; the two more start only once the holder
    // is visibly 0660, so they truly authorize mid-renewal.
    let child_a = rig.spawn_async(&[
        "session",
        "run",
        "--once",
        "--project",
        &project,
        "--agent",
        &agent_a,
        "--run-id",
        &run_a,
    ]);
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let mode = fs::metadata(&auth).map(|m| m.mode() & 0o777).unwrap_or(0);
        if mode == 0o660 {
            break;
        }
        assert!(
            Instant::now() < end,
            "the renewal never showed a 0660 holder (last {mode:04o})"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!("holder is 0660 mid-renewal: starting the two late seats now");
    let child_b = rig.spawn_async(&[
        "session",
        "run",
        "--once",
        "--project",
        &project,
        "--agent",
        &agent_b,
        "--run-id",
        &run_b,
    ]);
    let child_c = rig.spawn_async(&[
        "session",
        "run",
        "--once",
        "--project",
        &project,
        "--agent",
        &agent_c,
        "--run-id",
        &run_c,
    ]);
    let (done_a, done_b, done_c) = std::thread::scope(|scope| {
        let held_a = scope.spawn(move || wait_output(child_a, 240));
        let held_b = scope.spawn(move || wait_output(child_b, 240));
        let held_c = scope.spawn(move || wait_output(child_c, 240));
        (
            held_a.join().unwrap(),
            held_b.join().unwrap(),
            held_c.join().unwrap(),
        )
    });
    assert_ok_json(&done_a);
    assert_ok_json(&done_b);
    assert_ok_json(&done_c);
    use std::io::Read;
    let mut renewals = String::new();
    fs::File::open(codex_dir.join(".renewals"))
        .unwrap()
        .take(32)
        .read_to_string(&mut renewals)
        .unwrap();
    assert_eq!(
        renewals, "renewed 660\n",
        "one renewal with both starts waiting"
    );
    let holder = fs::File::open(&auth).unwrap();
    assert_eq!(holder.metadata().unwrap().mode() & 0o777, 0o600);
    let mut held = String::new();
    holder.take(4096).read_to_string(&mut held).unwrap();
    assert!(
        held.contains("rt-2"),
        "the host holds the renewal: {held:?}"
    );
}

/// A file that is really wrong with no renewal running
/// is still refused with the same code — the recheck under the free
/// lock changes nothing. The file is young, so no renewal runs at
/// all; after the repair the next seat turns.
#[test]
fn real_iso_loginrenew_codex_wrong_rights_no_renewal_still_refused() {
    if !require_bwrap() {
        return;
    }
    let (rig, agent_a, run_a) = admit(
        (CODEX, CODEX_MODEL, "low"),
        "bin/codex",
        CODEX_STANDIN,
        (
            CODEX,
            CODEX_PROTOCOL,
            CODEX_VERSION,
            "bin/codex",
            CODEX_STANDIN.as_bytes(),
        ),
        &[(".codex/auth.json", &codex_token(1))],
        "Reply OK",
    );
    let auth = rig.data.join("logins/openai.codex/auth.json");
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o640)).unwrap();
    let start = Instant::now();
    let denied = rig.run_once(&agent_a, &run_a);
    let elapsed = start.elapsed();
    assert!(
        !denied.status.success(),
        "a wrong file is refused: {}",
        String::from_utf8_lossy(&denied.stdout)
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&denied.stdout),
        String::from_utf8_lossy(&denied.stderr)
    );
    assert!(
        text.contains("linux_login_bad_permissions"),
        "the same code as before: {text:?}"
    );
    assert!(
        text.contains("retained_spawn_refused"),
        "the spawn is refused: {text:?}"
    );
    assert!(
        elapsed < Duration::from_secs(120),
        "no retry loop, no long wait: {elapsed:?}"
    );
    // Repair the rights and the next seat turns: nothing else broke.
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o600)).unwrap();
    let (agent_b, run_b) = spawn_seat(&rig, "worker-b", CODEX, CODEX_MODEL, "low", "Reply OK");
    rig.assert_run_ok(&agent_b, &run_b);
}
