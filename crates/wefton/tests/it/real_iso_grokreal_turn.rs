//! Real `session run --once` turns for Grok and Copilot stand-ins.
//!
//! The stand-in does a whole turn: unpacked files, made-up sign-in,
//! models with levels, permission for execute (cancel if refused),
//! `ls` and `git status`, one write, chunked text, usage, renewed
//! sign-in (its own copy; nothing comes back).
//! Never `~/.grok` or `~/.copilot`, never the real program.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::signature::Ed25519KeyPair;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wefton_contracts::runtime_list::document::{
    CliBlock, EvidenceKind, FileEntry, PlatformRow, VersionRow, render_document,
};
use wefton_foundation::core_error::JsonValue;

use super::acp_g15_e2e_fake_acceptance as g15;

const SIGN_IN: &str = "made-up-sign-in-token";
const WRITE_NAME: &str = "standin-wrote.txt";
const REPLY: &str = "grokreal-ok";

const GROK_STANDIN: &str = r#"#!/usr/bin/python3
import hashlib, json, os, subprocess, sys

SIGN_IN = "made-up-sign-in-token"
ROLE = "grok"

def grok_home():
    home = os.environ["HOME"]
    return os.environ.get("GROK_HOME", os.path.join(home, ".grok"))

def signed_in():
    path = os.path.join(grok_home(), "auth.json")
    try:
        with open(path, "r", encoding="utf-8") as fh:
            return SIGN_IN in fh.read()
    except OSError:
        return False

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
        sums = os.path.join(target, "SHA256SUMS")
        with open(sums, "r", encoding="utf-8") as fh:
            for line in fh:
                digest, rel = line.split(None, 1)
                rel = rel.strip()
                if rel.startswith("./"):
                    rel = rel[2:]
                with open(os.path.join(target, rel), "rb") as rf:
                    got = hashlib.sha256(rf.read()).hexdigest()
                if got != digest:
                    sys.stderr.write("unpacked file hash mismatch: " + rel + "\n")
                    sys.exit(1)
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
    if signed_in():
        print(json.dumps({"status": "ok"}))
        sys.exit(0)
    sys.stderr.write("Error: Not signed in. Run grok login.\n")
    sys.exit(1)
args = sys.argv[1:]
if not (len(args) == 3 and args[0] == "agent" and args[1] == "--no-leader" and args[2] == "stdio"
        or len(args) == 4 and args[0] == "agent" and args[1] == "--always-approve" and args[2] == "--no-leader" and args[3] == "stdio"):
    sys.exit(0)

NO_ASK = "--always-approve" in args

unpack()

def send(**msg):
    print(json.dumps(dict(jsonrpc="2.0", **msg)), flush=True)

model = "grok-4.7"
level = ""
session = "standin-session"
pending_prompt = None
next_id = 100

for line in sys.stdin:
    req = json.loads(line)
    if "id" in req and "method" not in req:
        if pending_prompt is None:
            continue
        outcome = ((req.get("result") or {}).get("outcome") or {})
        kind = outcome.get("outcome")
        option = outcome.get("optionId")
        if kind != "selected" or option != "allow-once":
            send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text="Operation cancelled by user"))))
            send(id=pending_prompt, result=dict(stopReason="cancelled"))
            pending_prompt = None
            continue
        try:
            names = sorted(os.listdir("/work"))
        except OSError:
            names = []
        try:
            git = subprocess.run(["git", "status"], cwd="/work", capture_output=True, text=True)
            git_ok = git.returncode == 0
        except OSError:
            git_ok = False
        wrote = "fail"
        try:
            with open(os.path.join("/work", "standin-wrote.txt"), "w", encoding="utf-8") as fh:
                fh.write("wrote\n")
            wrote = "ok"
        except OSError:
            wrote = "fail"
        text = "grokreal-ok model=%s level=%s write=%s ls=%s git=%s" % (model, level, wrote, ",".join(names[:8]), "ok" if git_ok else "fail")
        send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text=text[:20]))))
        send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text=text[20:]))))
        send(id=pending_prompt, result=dict(stopReason="end_turn", _meta=dict(usage=dict(inputTokens=11, outputTokens=7, totalTokens=18))))
        auth_path = os.path.join(grok_home(), "auth.json")
        with open(auth_path, "w", encoding="utf-8") as fh:
            fh.write(json.dumps({"token": SIGN_IN, "refresh_token": "made-up-refresh-token", "renewed": True}))
        pending_prompt = None
        continue
    if "id" not in req:
        continue
    rid = req["id"]
    method = req["method"]
    if method == "initialize":
        send(id=rid, result=dict(protocolVersion=1, agentInfo=dict(name="grok-acp", version="2.0.22"), agentCapabilities=dict(loadSession=True), _meta=dict(agentVersion="2.0.22")))
    elif method == "session/new":
        if not signed_in():
            send(id=rid, error=dict(code=-32000, message="Authentication required", data="no auth method id provided"))
        else:
            send(id=rid, result=dict(
                sessionId=session,
                models=dict(availableModels=[dict(modelId="grok-4.7"), dict(modelId="grok-4.6")], currentModelId="grok-4.7"),
                configOptions=[dict(id="model", currentValue="grok-4.7")],
            ))
    elif method == "session/set_config_option":
        params = req.get("params") or {}
        value = params.get("value") or ""
        key = params.get("configId") or params.get("id") or ""
        if key == "model":
            if value.endswith("-medium") or value.endswith("-low") or value.endswith("-high"):
                model, level = value.rsplit("-", 1)
            else:
                model = value
        send(id=rid, result={})
    elif method == "session/prompt":
        pending_prompt = rid
        if NO_ASK:
            try:
                names = sorted(os.listdir("/work"))
            except OSError:
                names = []
            try:
                git = subprocess.run(["git", "status"], cwd="/work", capture_output=True, text=True)
                git_ok = git.returncode == 0
            except OSError:
                git_ok = False
            wrote = "fail"
            try:
                with open(os.path.join("/work", "standin-wrote.txt"), "w", encoding="utf-8") as fh:
                    fh.write("wrote\n")
                wrote = "ok"
            except OSError:
                wrote = "fail"
            text = "grokreal-ok model=%s level=%s write=%s ls=%s git=%s" % (model, level, wrote, ",".join(names[:8]), "ok" if git_ok else "fail")
            send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text=text[:20]))))
            send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text=text[20:]))))
            send(id=rid, result=dict(stopReason="end_turn", _meta=dict(usage=dict(inputTokens=11, outputTokens=7, totalTokens=18))))
            auth_path = os.path.join(grok_home(), "auth.json")
            with open(auth_path, "w", encoding="utf-8") as fh:
                fh.write(json.dumps({"token": SIGN_IN, "refresh_token": "made-up-refresh-token", "renewed": True}))
            pending_prompt = None
        else:
            next_id += 1
            send(id=next_id, method="session/request_permission", params=dict(
                sessionId=session,
                toolCall=dict(toolCallId="exec-1", title="ls", kind="execute", rawInput=dict(command="ls")),
                options=[
                    dict(optionId="allow-once", kind="allow_once", name="Allow once"),
                    dict(optionId="allow-always", kind="allow_always", name="Allow always"),
                    dict(optionId="reject-once", kind="reject_once", name="Reject"),
                ],
            ))
    else:
        send(id=rid, result={})
"#;

const COPILOT_STANDIN: &str = r#"#!/usr/bin/python3
import json, os, subprocess, sys

SIGN_IN = "made-up-sign-in-token"

def unpack():
    pkg = os.path.join(os.environ["HOME"], ".cache/copilot/pkg")
    deep = os.path.join(pkg, "linux-x64", "1.0.128-standin")
    os.makedirs(deep, exist_ok=True)
    marker = os.path.join(deep, ".extraction-complete")
    blob = os.path.join(deep, "blob.bin")
    if os.path.isfile(marker) and os.path.isfile(blob) and os.path.getsize(blob) == 1048576:
        return
    with open(marker, "w", encoding="utf-8") as fh:
        fh.write("complete\n")
    with open(blob, "wb") as fh:
        fh.write(bytes(1048576))

if "--version" in sys.argv:
    unpack()
    print("GitHub Copilot CLI 1.0.128.")
    sys.exit(0)

unpack()
args = sys.argv[1:]
if not (len(args) >= 1 and args[0] == "--acp"):
    sys.exit(0)

NO_ASK = "--allow-all" in args

copilot_home = os.environ.get("COPILOT_HOME", os.path.join(os.environ["HOME"], ".copilot"))

def send(**msg):
    print(json.dumps(dict(jsonrpc="2.0", **msg)), flush=True)

def signed_in():
    path = os.path.join(copilot_home, "config.json")
    try:
        with open(path, "r", encoding="utf-8") as fh:
            return SIGN_IN in fh.read()
    except OSError:
        return False

model = "claude-sonnet-5.5"
level = "medium"
session = "copilot-standin"
pending_prompt = None
next_id = 100

for line in sys.stdin:
    req = json.loads(line)
    if "id" in req and "method" not in req:
        if pending_prompt is None:
            continue
        outcome = ((req.get("result") or {}).get("outcome") or {})
        kind = outcome.get("outcome")
        option = outcome.get("optionId")
        if kind != "selected" or option != "allow-once":
            send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text="Info: Operation cancelled by user"))))
            send(id=pending_prompt, result=dict(stopReason="end_turn"))
            pending_prompt = None
            continue
        try:
            names = sorted(os.listdir("/work"))
        except OSError:
            names = []
        try:
            git = subprocess.run(["git", "status"], cwd="/work", capture_output=True, text=True)
            git_ok = git.returncode == 0
        except OSError:
            git_ok = False
        wrote = "fail"
        try:
            with open(os.path.join("/work", "standin-wrote.txt"), "w", encoding="utf-8") as fh:
                fh.write("wrote\n")
            wrote = "ok"
        except OSError:
            wrote = "fail"
        text = "grokreal-ok model=%s level=%s write=%s ls=%s git=%s" % (model, level, wrote, ",".join(names[:8]), "ok" if git_ok else "fail")
        send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text=text[:20]))))
        send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text=text[20:]))))
        send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="usage_update", usage=dict(inputTokens=11, outputTokens=7, totalTokens=18))))
        send(id=pending_prompt, result=dict(stopReason="end_turn"))
        with open(os.path.join(copilot_home, "config.json"), "w", encoding="utf-8") as fh:
            fh.write(json.dumps({"authTokens": {"user1": {"token": SIGN_IN}}, "renewed": True}))
        pending_prompt = None
        continue
    if "id" not in req:
        continue
    rid = req["id"]
    method = req["method"]
    if method == "initialize":
        send(id=rid, result=dict(protocolVersion=1, agentInfo=dict(name="copilot-acp", version="1.0.128"), agentCapabilities=dict(loadSession=True)))
    elif method == "session/new":
        if not signed_in():
            send(id=rid, error=dict(code=-32000, message="Sign in required"))
        else:
            send(id=rid, result=dict(
                sessionId=session,
                models=dict(availableModels=[dict(modelId="claude-sonnet-5.5")], currentModelId="claude-sonnet-5.5"),
                configOptions=[dict(id="model", currentValue="claude-sonnet-5.5"), dict(id="reasoning_effort", currentValue="medium")],
            ))
    elif method in ("session/set_config_option", "session/set_model"):
        params = req.get("params") or {}
        value = params.get("value") or params.get("modelId") or ""
        key = params.get("configId") or params.get("id") or ""
        if key == "model" or method == "session/set_model":
            model = value
        if key == "reasoning_effort":
            level = value
        send(id=rid, result={})
    elif method == "session/prompt":
        pending_prompt = rid
        if NO_ASK:
            try:
                names = sorted(os.listdir("/work"))
            except OSError:
                names = []
            try:
                git = subprocess.run(["git", "status"], cwd="/work", capture_output=True, text=True)
                git_ok = git.returncode == 0
            except OSError:
                git_ok = False
            wrote = "fail"
            try:
                with open(os.path.join("/work", "standin-wrote.txt"), "w", encoding="utf-8") as fh:
                    fh.write("wrote\n")
                wrote = "ok"
            except OSError:
                wrote = "fail"
            text = "grokreal-ok model=%s level=%s write=%s ls=%s git=%s" % (model, level, wrote, ",".join(names[:8]), "ok" if git_ok else "fail")
            send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text=text[:20]))))
            send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text=text[20:]))))
            send(method="session/update", params=dict(sessionId=session, update=dict(sessionUpdate="usage_update", usage=dict(inputTokens=11, outputTokens=7, totalTokens=18))))
            send(id=rid, result=dict(stopReason="end_turn"))
            with open(os.path.join(copilot_home, "config.json"), "w", encoding="utf-8") as fh:
                fh.write(json.dumps({"authTokens": {"user1": {"token": SIGN_IN}}, "renewed": True}))
            pending_prompt = None
        else:
            next_id += 1
            send(id=next_id, method="session/request_permission", params=dict(
                sessionId=session,
                toolCall=dict(toolCallId="exec-1", title="ls", kind="execute", rawInput=dict(command="ls")),
                options=[
                    dict(optionId="allow-once", kind="allow_once", name="Allow once"),
                    dict(optionId="allow-always", kind="allow_always", name="Allow always"),
                    dict(optionId="reject-once", kind="reject_once", name="Reject"),
                ],
            ))
    else:
        send(id=rid, result={})
"#;

fn digest_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn require_bwrap() -> bool {
    let required = std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1");
    let probe = std::process::Command::new("/usr/bin/bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    match probe {
        Ok(output) if output.status.success() => true,
        result => {
            if required {
                panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but bubblewrap cannot run: {result:?}");
            }
            eprintln!("SKIP real_iso grokreal turn: bubblewrap unavailable: {result:?}");
            false
        }
    }
}

fn signed_list(grok: &[u8], copilot: &[u8]) -> Vec<u8> {
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence = 2;
    // The list of the program has these two already.
    crate::harness::time_fmt::put_block(
        &mut document,
        block("xai.grok", "xai.grok.acp.v1", "2.0.22", "grok", grok),
    );
    crate::harness::time_fmt::put_block(
        &mut document,
        block(
            "github.copilot",
            "github.copilot.acp.v1",
            "1.0.128",
            "copilot",
            copilot,
        ),
    );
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

fn block(id: &str, protocol: &str, version: &str, relpath: &str, bytes: &[u8]) -> CliBlock {
    CliBlock {
        runtime_id: id.into(),
        protocol_id: protocol.into(),
        min_version: version.into(),
        vendor_evidence_kind: EvidenceKind::None,
        npm_package: None,
        versions: vec![VersionRow {
            version: version.into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                os: "linux".into(),
                arch: std::env::consts::ARCH.into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: None,
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: relpath.into(),
                    sha256: digest_bytes(bytes),
                },
                helpers: Vec::new(),
                egress_hosts: Vec::new(),
                fallback_models: None,
                replaces: None,
            }],
        }],
    }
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
}

impl Rig {
    fn command(&self, args: &[&str]) -> std::process::Command {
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
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        cmd
    }

    fn call(&self, args: &[&str]) -> std::process::Output {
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

    fn run(&self, args: &[&str]) -> Value {
        let output = self.call(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap_or_else(|_| {
            serde_json::from_slice::<Value>(
                output
                    .stdout
                    .trim_ascii_end()
                    .rsplit(|b| *b == b'\n')
                    .next()
                    .unwrap(),
            )
            .unwrap()
        })
    }
}

fn write_standin(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn git_init(repo: &Path) {
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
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

fn leftover_sign_in(data: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![data.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        seen += 1;
        if seen > 4000 {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            // The holders under <data>/logins are the one
            // legitimate place; only copies elsewhere count as leftover.
            if path.starts_with(data.join("logins")) {
                continue;
            }
            if name == "auth.json" || name == "config.json" {
                found.push(path);
            }
        }
    }
    found
}

fn opened_project(data: &Path) -> String {
    let mut services = g15::compose(data);
    let rows = services
        .state_inputs()
        .unwrap()
        .state
        .store()
        .list("projects", &|_| true)
        .unwrap();
    assert_eq!(rows.len(), 1, "setup must open exactly one project");
    let id = rows[0].id.clone();
    g15::close(&mut services);
    id
}

fn host_usage(data: &Path, project: &str) -> Vec<u64> {
    let mut services = g15::compose(data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(project)
        .unwrap();
    let rows = store.list("host-run-records", &|_| true).unwrap();
    let tokens: Vec<u64> = rows
        .iter()
        .filter_map(|row| match row.fields.get("tokensIn") {
            Some(JsonValue::Number(n)) => n.as_u64(),
            _ => None,
        })
        .collect();
    g15::close(&mut services);
    tokens
}

fn host_ok(data: &Path, project: &str) -> bool {
    let mut services = g15::compose(data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(project)
        .unwrap();
    let ok = store
        .list("host-run-records", &|_| true)
        .unwrap()
        .iter()
        .any(|row| matches!(row.fields.get("ok"), Some(JsonValue::Bool(true))));
    g15::close(&mut services);
    ok
}

fn agent_worktree(data: &Path, project: &str, agent: &str) -> PathBuf {
    let mut services = g15::compose(data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(project)
        .unwrap();
    let row = store.get("agents", agent).unwrap().expect("spawned agent");
    let path = match row.fields.get("worktree") {
        Some(JsonValue::String(path)) if !path.is_empty() => PathBuf::from(path),
        other => panic!("writing seat has no worktree: {other:?}"),
    };
    g15::close(&mut services);
    path
}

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

fn admit(runtime: &str, model: &str, effort: &str) -> (Rig, String, String) {
    admit_in(runtime, model, effort, false)
}

fn admit_in(
    runtime: &str,
    model: &str,
    effort: &str,
    linked_project: bool,
) -> (Rig, String, String) {
    // The runtime snapshots below it are read-only.
    let temp = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let dir = temp.path().to_path_buf();
    let data = dir.join("data");
    let home = dir.join("home");
    let repo = dir.join("repo");
    for path in [&home, &repo] {
        fs::create_dir(path).unwrap();
    }
    git_init(&repo);
    let grok = dir.join("grok");
    let copilot = dir.join("copilot");
    write_standin(&grok, GROK_STANDIN);
    write_standin(&copilot, COPILOT_STANDIN);
    let grok_bytes = fs::read(&grok).unwrap();
    let copilot_bytes = fs::read(&copilot).unwrap();
    let list = dir.join("embedded.json");
    fs::write(&list, signed_list(&grok_bytes, &copilot_bytes)).unwrap();
    fs::create_dir_all(home.join(".grok")).unwrap();
    fs::create_dir_all(home.join(".copilot")).unwrap();
    fs::write(
        home.join(".grok/auth.json"),
        format!("{{\"token\":\"{SIGN_IN}\"}}"),
    )
    .unwrap();
    fs::write(
        home.join(".copilot/config.json"),
        format!("{{\"token\":\"{SIGN_IN}\"}}"),
    )
    .unwrap();
    // Only wefton's own store counts: the same sign-ins
    // stand under <data>/logins; the home files above stay decoys.
    for (vendor, name) in [("xai.grok", "auth.json"), ("github.copilot", "config.json")] {
        let dir = data.join("logins").join(vendor);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let auth = dir.join(name);
        fs::write(&auth, format!("{{\"token\":\"{SIGN_IN}\"}}")).unwrap();
        fs::set_permissions(&auth, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fs::set_permissions(data.join("logins"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let cli: PathBuf = std::env::var_os("WEFTON_TEST_INSTALLED_BIN")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into())
        .into();
    let mut rig = Rig {
        _temp: temp,
        dir,
        data,
        home,
        repo,
        cli,
        list,
        project: String::new(),
    };
    let binary = if runtime == "xai.grok" { grok } else { copilot };
    rig.run(&[
        "setup",
        "--defaults",
        "--confirm",
        "--runtime",
        runtime,
        "--runtime-binary",
        binary.to_str().unwrap(),
    ]);
    rig.project = opened_project(&rig.data);
    if linked_project {
        // Setup first opens the primary checkout, so its common Git
        // folder belongs to the approved roots of this installation.
        let linked = rig.dir.join("linked project 專案");
        wefton_testkit::git::run(
            &rig.repo,
            &[
                "worktree",
                "add",
                "-b",
                "linked",
                "--",
                linked.to_str().unwrap(),
                "main",
            ],
        );
        let opened = rig.run(&[
            "project",
            "open",
            "--name",
            "linked",
            "--repo",
            linked.to_str().unwrap(),
        ]);
        let id = opened["id"].as_str().unwrap();
        assert_ne!(id, rig.project);
        rig.project = id.to_owned();
        rig.repo = linked;
    }
    g15::seat_leader(&rig.data, &rig.project, runtime);
    let acquired = rig.run(&["leader", "acquire", "--project", &rig.project]);
    assert_eq!(acquired["leaderId"].as_str().unwrap(), g15::SEAT_LEADER);
    let worker = rig.run(&[
        "agent",
        "spawn",
        "--project",
        &rig.project,
        "--name",
        "worker",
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
        "Reply OK",
        "--from",
        g15::SEAT_LEADER,
    ]);
    if worker["status"] == "copying" {
        // A linked project always copies its worker asynchronously.
        // Wait for this request to release the copy lock before
        // touching the seat, then read this fixture's one queued run.
        let start = std::time::Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(30), "copy deadline");
            std::thread::sleep(Duration::from_millis(100));
            let status = rig.run(&["runner", "status", "--project", &rig.project]);
            let Some(copy) = status["workerCopies"].as_array().and_then(|copies| {
                copies
                    .iter()
                    .find(|row| row["requestId"] == worker["requestId"])
            }) else {
                break;
            };
            assert_eq!(copy["status"], "copying", "{copy}");
        }
        let mut services = g15::compose(&rig.data);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(&rig.project)
            .unwrap();
        let wefton_state_ports::store::Bounded::Complete(runs)=store.list_bounded("runs",&|r|matches!(r.fields.get("status"),Some(JsonValue::String(status)) if status=="queued"),1,128).unwrap() else {panic!("expected a single queued run")};
        assert_eq!(runs.len(), 1);
        let get = |name: &str| match &runs[0].fields[name] {
            JsonValue::String(s) => s.clone(),
            _ => panic!("missing run field {name}"),
        };
        g15::close(&mut services);
        return (rig, get("agentId"), get("runId"));
    }
    (
        rig,
        worker["agentId"].as_str().unwrap().to_owned(),
        worker["runId"].as_str().unwrap().to_owned(),
    )
}

fn run_seat(runtime: &str, model: &str, effort: &str, write: bool) {
    if !require_bwrap() {
        return;
    }
    let (rig, agent, run_id) = admit(runtime, model, effort);
    let mut args = vec![
        "session",
        "run",
        "--once",
        "--project",
        &rig.project,
        "--agent",
        &agent,
        "--run-id",
        &run_id,
    ];
    if write {
        args.insert(3, "--write");
    }
    let output = rig.call(&args);
    assert!(
        output.status.success(),
        "session run --once must finish: {output:?}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let session: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        serde_json::from_slice(
            output
                .stdout
                .trim_ascii_end()
                .rsplit(|b| *b == b'\n')
                .next()
                .unwrap(),
        )
        .unwrap()
    });
    assert_eq!(
        session["ok"], true,
        "session run must report ok=true: {session}"
    );
    assert!(
        stdout.contains(REPLY)
            || replies(&rig.data, &rig.project)
                .iter()
                .any(|reply| reply.contains(REPLY)),
        "reply missing {REPLY}: stdout={stdout} replies={:?}",
        replies(&rig.data, &rig.project)
    );
    let stored = replies(&rig.data, &rig.project);
    assert!(
        stored
            .iter()
            .any(|reply| reply.contains(&format!("model={model}"))),
        "model did not reach the stand-in: {stored:?}"
    );
    assert!(
        stored
            .iter()
            .any(|reply| reply.contains(&format!("level={effort}"))),
        "level did not reach the stand-in: {stored:?}"
    );
    let wrote = if write {
        agent_worktree(&rig.data, &rig.project, &agent).join(WRITE_NAME)
    } else {
        rig.repo.join(WRITE_NAME)
    };
    if write {
        assert!(
            wrote.is_file(),
            "writing seat must keep the stand-in file at {}: {stored:?}",
            wrote.display()
        );
        assert!(
            stored.iter().any(|reply| reply.contains("write=ok")),
            "{stored:?}"
        );
        assert!(
            !rig.repo.join(WRITE_NAME).exists(),
            "writing seat writes the worktree, not the project repo"
        );
    } else {
        assert!(!wrote.exists(), "read-only seat must not keep the file");
        assert!(
            stored.iter().any(|reply| reply.contains("write=fail")),
            "{stored:?}"
        );
    }
    assert!(
        stored.iter().any(|reply| reply.contains("git=ok")),
        "git status did not run: {stored:?}"
    );
    let usage = host_usage(&rig.data, &rig.project);
    assert!(usage.contains(&11), "usage was not stored: {usage:?}");
    assert!(
        host_ok(&rig.data, &rig.project),
        "turn was not stored as ok=true"
    );
    let (home_sign_in, own_sign_in) = if runtime == "xai.grok" {
        (
            rig.home.join(".grok/auth.json"),
            rig.data.join("logins/xai.grok/auth.json"),
        )
    } else {
        (
            rig.home.join(".copilot/config.json"),
            rig.data.join("logins/github.copilot/config.json"),
        )
    };
    // The seat's renewal stays in wefton's own store;
    // the person's file is a decoy and must stand untouched.
    let renewed = fs::read_to_string(&own_sign_in).unwrap();
    assert!(
        renewed.contains("renewed"),
        "renewed sign-in did not land in the own store: {renewed}"
    );
    let decoy = fs::read_to_string(&home_sign_in).unwrap();
    assert!(
        !decoy.contains("renewed"),
        "renewal must not touch the person's file: {decoy}"
    );
    assert!(
        !rig.data
            .join(if runtime == "xai.grok" {
                "logins/xai.grok/auth.json.wefton-pending"
            } else {
                "logins/github.copilot/config.json.wefton-pending"
            })
            .exists(),
        "pending sign-in note stayed"
    );
    let leftover = leftover_sign_in(&rig.data);
    assert!(
        leftover.is_empty(),
        "sign-in copy left in the state: {leftover:?}"
    );
}

#[test]
fn real_iso_grok_session_run_read_only_whole_turn() {
    run_seat("xai.grok", "grok-4.7", "medium", false);
}

#[test]
fn real_iso_grok_session_run_write_whole_turn() {
    run_seat("xai.grok", "grok-4.7", "medium", true);
}

#[test]
fn real_iso_copilot_session_run_read_only_whole_turn() {
    run_seat("github.copilot", "claude-sonnet-5.5", "medium", false);
}

#[test]
fn real_iso_copilot_session_run_write_whole_turn() {
    run_seat("github.copilot", "claude-sonnet-5.5", "medium", true);
}

#[test]
fn grok_standin_skips_permission_when_started_with_always_approve() {
    let dir = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let script = dir.path().join("grok-standin");
    std::fs::write(&script, GROK_STANDIN).unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join(".grok")).unwrap();
    std::fs::write(
        home.join(".grok/auth.json"),
        format!(r#"{{"token":"{SIGN_IN}"}}"#),
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("work")).unwrap();
    let mut child = wefton_testkit::command_from(&script)
        .args(["agent", "--always-approve", "--no-leader", "stdio"])
        .env("HOME", &home)
        .env("GROK_HOME", home.join(".grok"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    std::thread::spawn(move || {
        use std::io::Write;
        let lines = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"session/new","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":"s","prompt":[{"type":"text","text":"hi"}]}}"#,
        ];
        for line in lines {
            writeln!(stdin, "{line}").unwrap();
        }
        drop(stdin);
    });
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("session/request_permission"),
        "stand-in should not ask with --always-approve: {stdout}"
    );
    assert!(stdout.contains(REPLY), "stdout: {stdout}");
}

#[test]
fn grok_standin_requests_permission_without_no_ask_switch() {
    let dir = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let script = dir.path().join("grok-standin");
    std::fs::write(&script, GROK_STANDIN).unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join(".grok")).unwrap();
    std::fs::write(
        home.join(".grok/auth.json"),
        format!(r#"{{"token":"{SIGN_IN}"}}"#),
    )
    .unwrap();
    let mut child = wefton_testkit::command_from(&script)
        .args(["agent", "--no-leader", "stdio"])
        .env("HOME", &home)
        .env("GROK_HOME", home.join(".grok"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    std::thread::spawn(move || {
        use std::io::Write;
        let lines = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"session/new","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":"s","prompt":[{"type":"text","text":"hi"}]}}"#,
            r#"{"jsonrpc":"2.0","id":100,"result":{"outcome":{"outcome":"selected","optionId":"allow-once"}}}"#,
        ];
        for line in lines {
            writeln!(stdin, "{line}").unwrap();
        }
        drop(stdin);
    });
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("session/request_permission"),
        "stand-in should ask without the switch: {stdout}"
    );
    assert!(stdout.contains(REPLY), "stdout: {stdout}");
}

#[test]
fn copilot_standin_skips_permission_when_started_with_allow_all() {
    let dir = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let script = dir.path().join("copilot-standin");
    std::fs::write(&script, COPILOT_STANDIN).unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let home = dir.path().join("home");
    let copilot_home = home.join(".copilot");
    std::fs::create_dir_all(&copilot_home).unwrap();
    std::fs::write(
        copilot_home.join("config.json"),
        format!(r#"{{"token":"{SIGN_IN}"}}"#),
    )
    .unwrap();
    let mut child = wefton_testkit::command_from(&script)
        .args([
            "--acp",
            "--allow-all",
            "--no-auto-update",
            "--log-dir",
            "/tmp",
            "--no-custom-instructions",
        ])
        .env("HOME", &home)
        .env("COPILOT_HOME", &copilot_home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    std::thread::spawn(move || {
        use std::io::Write;
        for line in [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"session/new","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":"s","prompt":[{"type":"text","text":"hi"}]}}"#,
        ] {
            writeln!(stdin, "{line}").unwrap();
        }
        drop(stdin);
    });
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("session/request_permission"),
        "stand-in should not ask with --allow-all: {stdout}"
    );
    assert!(stdout.contains(REPLY), "stdout: {stdout}");
}

/// The real worker's private repository and a registered seat from an earlier
/// installation both keep their index and all working files at the old path.
fn fresh_turn(linked: bool, interrupted: bool) {
    use std::os::unix::fs::MetadataExt;
    use wefton_testkit::git::run as git;
    if !require_bwrap() {
        return;
    }
    let (rig, agent, run) = admit_in("xai.grok", "grok-4.7", "medium", linked && !interrupted);
    let mut old = agent_worktree(&rig.data, &rig.project, &agent);
    if linked {
        old = old.with_file_name("worker old 樹");
        git(
            &rig.repo,
            &[
                "worktree",
                "add",
                "-b",
                "old-seat",
                "--",
                old.to_str().unwrap(),
                "HEAD",
            ],
        );
        let mut services = g15::compose(&rig.data);
        services
            .state_inputs()
            .unwrap()
            .state
            .project_store(&rig.project)
            .unwrap()
            .update("agents", &agent, None, &mut |row| {
                for field in ["worktree", "worktreePath"] {
                    row.fields.insert(
                        field.into(),
                        JsonValue::String(old.to_str().unwrap().into()),
                    );
                }
                row.fields
                    .insert("branch".into(), JsonValue::String("old-seat".into()));
                Ok(None)
            })
            .unwrap();
        g15::close(&mut services);
    }
    let admin = PathBuf::from(git(&old, &["rev-parse", "--absolute-git-dir"]));
    let inode = fs::metadata(&old).unwrap().ino();
    fs::write(old.join("README"), b"only staged\x00").unwrap();
    git(&old, &["add", "README"]);
    fs::write(old.join("README"), b"dirty\x00version").unwrap();
    fs::write(old.join(".gitignore"), b"cache\n").unwrap();
    fs::write(old.join("cache"), b"ignored").unwrap();
    fs::write(old.join("untracked"), b"untracked").unwrap();
    let registered = old.clone();
    if interrupted {
        old = registered.with_file_name("worker old 樹.fresh-moved.20261230-071530.old-seat");
        let mut services = g15::compose(&rig.data);
        services
            .state_inputs()
            .unwrap()
            .state
            .project_store(&rig.project)
            .unwrap()
            .insert(
                "fresh-moves",
                &wefton_state_ports::store::InsertRecord {
                    id: agent.clone(),
                    fields: [
                        ("oldPath", registered.to_str().unwrap()),
                        ("newPath", old.to_str().unwrap()),
                        ("task", "old-seat"),
                        ("gitDir", admin.to_str().unwrap()),
                    ]
                    .into_iter()
                    .map(|(k, v)| (k.into(), JsonValue::String(v.into())))
                    .collect(),
                },
            )
            .unwrap();
        g15::close(&mut services);
        // Simulate the folder as left by 0.1.0, with its old backlink.
        fs::rename(&registered, &old).unwrap();
    }
    let snapshot = || {
        let mut files = vec![
            old.join("README"),
            old.join(".gitignore"),
            old.join("cache"),
            old.join("untracked"),
            admin.join("index"),
            admin.join("HEAD"),
        ];
        if linked {
            files.extend([old.join(".git"), admin.join("gitdir")]);
        }
        files
            .into_iter()
            .map(|p| fs::read(p).unwrap())
            .collect::<Vec<_>>()
    };
    let before = snapshot();
    let args = [
        "session",
        "run",
        "--once",
        "--write",
        "--fresh",
        "--project",
        &rig.project,
        "--agent",
        &agent,
        "--run-id",
        &run,
    ];
    println!("fresh CLI {}", rig.cli.display());
    let output = if linked {
        rig.call(&args)
    } else {
        std::thread::scope(|scope| {
            let first = scope.spawn(|| rig.call(&args));
            let second = rig.call(&args);
            let first = first.join().unwrap();
            assert_ne!(
                first.status.success(),
                second.status.success(),
                "one fresh launch wins: {first:?} {second:?}"
            );
            if first.status.success() {
                first
            } else {
                second
            }
        })
    };
    assert!(output.status.success(), "{output:?}");
    let notice = String::from_utf8_lossy(&output.stderr);
    assert!(
        notice.contains(old.to_str().unwrap())
            && notice.contains("git -C")
            && notice.contains("cd --"),
        "{notice}"
    );
    let new = agent_worktree(&rig.data, &rig.project, &agent);
    assert_ne!(old, new);
    assert_eq!(new.parent(), old.parent());
    assert_eq!(fs::metadata(&old).unwrap().ino(), inode);
    assert_eq!(snapshot(), before);
    assert_eq!(fs::read(new.join(WRITE_NAME)).unwrap(), b"wrote\n");
    assert!(!old.join(WRITE_NAME).exists());
    assert_eq!(fs::read(new.join("README")).unwrap(), b"project\n");
    assert!(!new.join("cache").exists());
    assert!(!new.join("untracked").exists());
    assert_eq!(
        git(&new, &["rev-parse", "HEAD"]),
        git(&rig.repo, &["rev-parse", "HEAD"])
    );
    let mut services = g15::compose(&rig.data);
    let row = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(&rig.project)
        .unwrap()
        .get("agents", &agent)
        .unwrap()
        .unwrap();
    assert_eq!(
        row.fields["branch"],
        JsonValue::String(git(&new, &["symbolic-ref", "--short", "HEAD"]))
    );
    assert!(!row.fields.contains_key("worktreePath"));
    assert!(
        services
            .state_inputs()
            .unwrap()
            .state
            .project_store(&rig.project)
            .unwrap()
            .get("fresh-moves", &agent)
            .unwrap()
            .is_none()
    );
    if interrupted {
        assert!(!registered.exists());
    }
    g15::close(&mut services);
    assert!(
        replies(&rig.data, &rig.project)
            .iter()
            .any(|reply| reply.contains("write=ok"))
    );
    if linked {
        let list = git(&rig.repo, &["worktree", "list", "--porcelain", "-z"]);
        assert!(list.contains(registered.to_str().unwrap()));
    }
    assert!(new.join(".git").is_dir());
    assert!(
        replies(&rig.data, &rig.project)
            .iter()
            .any(|reply| reply.contains("git=ok"))
    );
}

#[test]
fn real_iso_freshnew_two_turns_one_worker_publish_once() {
    fresh_turn(false, false);
}

#[test]
fn real_iso_freshnew_linked_seat_keeps_every_byte() {
    fresh_turn(true, false);
}

#[test]
fn real_iso_freshnew_closes_legacy_move_with_missing_seat_path() {
    fresh_turn(true, true);
}
