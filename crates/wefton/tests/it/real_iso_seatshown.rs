//! Real-entry end-to-end tests for SEATSHOWN:
//! 1. `SEATS_NEEDED` with `; tier` routes via the rule router, stores proposals,
//!    notifies the leader with runtime, model, level, reason, cross-vendor
//!    reviewer, and complete `wefton agent spawn --seat ...` commands that work
//!    verbatim when executed.
//! 2. Old `SEATS_NEEDED` form without `; tier` falls back to the brief's tier,
//!    then `T2`.
//! 3. One vendor only announces same-vendor fallback (T2) or holds (T3); router
//!    hold reports reason and end time.
//! 4. Dispatcher pack lists every live seat with role, runtime, model, level,
//!    free/busy, and `CAN START` or `CANNOT` with the reason from the same
//!    startability function a turn asks at start (all 5 CANNOT reasons).
//! 5. `DISPATCH` to a `CANNOT` seat is refused: dispatcher gets the reason for
//!    one retry (busy healthy seat succeeds), and a second refusal returns the
//!    task to the leader with both reasons.
//!
//! Uses only stand-in Python programs inside real bubblewrap sandboxes; never
//! starts a real vendor program.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use base64::Engine as _;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::runtime_list::admissions::{
    AdmittedHelper, LocalAdmission, LocalKind, VendorEvidence,
};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_usage::runtime_holds::{self, HoldKind, RuntimeHold};

const PROJECT: &str = "project_5ea75401000000000000000000000001";
const CODEX: &str = "openai.codex";
const CODEX_VER: &str = "0.171.0";
const CODEX_MODEL: &str = "gpt-5.6-terra";
const CODEX_LIGHT: &str = "gpt-5.6-ember";
const CODEX_TOP: &str = "gpt-5.6-astra";
/// Stored by its label; the program's own id has hyphens.
const CODEX_LABEL: &str = "gpt 5.6 mini";
const MUSE: &str = "meta.muse";
const MUSE_VER: &str = "1.4.29";
const MUSE_MODEL: &str = "muse-spark-1.3";
const MUSE_TOP: &str = "muse-wonder-1.3";

const COPILOT: &str = "github.copilot";
const COPILOT_MODEL: &str = "m-a";
const COPILOT_FOLLOWER: &str = "m-b";
const COPILOT_VER: &str = "1.0.104";
const COPILOT_FIXTURE: &str = include_str!("fixtures/reviewed_acp_copilot.py");

#[path = "real_iso_seatshown/tierflag.rs"]
mod tierflag;

#[cfg(feature = "test-runtime")]
#[path = "real_iso_seatshown/runner_conversation.rs"]
mod runner_conversation;

const MUSE_CAPTURE: &str =
    include_str!("../../../transports/tests/it/fixtures/rt24/muse_tool_turn_capture.jsonl");

/// RFC 8032 section 7.1, test 1: debug-only test signing key for runtime lists.
const LIST_SEED: [u8; 32] = [
    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4,
    0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
];

const VENDOR_PY: &str = r#"#!/usr/bin/python3 -S
import sys

if sys.argv[1:] == ["--version"]:
    print(VERSION_LINE)
    sys.exit(0)

import json
import os
import re

def send(value):
    print(json.dumps(value, separators=(",", ":")), flush=True)

def choose_reply(turn):
    err = re.search(r"Your dispatch decision for task \S+ could not be applied: ([^\n]+)", turn)
    if err:
        why = err.group(1)
        if "paused after failures" in why:
            return "BRIEF: PASS\nDONE: retry on busy healthy seat\nDISPATCH: seat busy-ok; tier T2; review full; reviewer any"
        if "runtime held" in why:
            return "BRIEF: PASS\nDONE: second bad seat\nDISPATCH: seat bad-model; tier T2; review full; reviewer any"
        return "BRIEF: PASS\nDONE: unknown retry\nRETURN: unknown retry"
    m = re.search(r"SEATSHOWN_REPLY:\s*(.+)", turn)
    if not m and os.path.isfile("brief.md"):
        with open("brief.md", encoding="utf-8") as source:
            m = re.search(r"SEATSHOWN_REPLY:\s*(.+)", source.read(8192))
    if m:
        line = m.group(1).strip()
        return "BRIEF: PASS\nDONE: checked\n" + line
    return "BRIEF: PASS\nDONE: noop\nRETURN: no fake reply directive"

def muse():
    import uuid
    frames = MUSE_FRAMES
    with open(sys.argv[sys.argv.index("--prompt-file") + 1], encoding="utf-8") as fh:
        turn = fh.read()
    text = choose_reply(turn)
    session = str(uuid.uuid4())
    said = False
    for frame in frames:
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

def app_server():
    thread = None
    for line in sys.stdin:
        request = json.loads(line)
        method = request.get("method")
        params = request.get("params") or {}
        if method == "initialize":
            result = {"codexHome": "/fixture", "platformFamily": "unix",
                      "platformOs": "linux", "userAgent": "fixture"}
        elif method == "account/read":
            result = {"account": {"type": "chatgpt"}}
        elif method in ("thread/start", "thread/resume"):
            if thread is None:
                import uuid
                thread = "runtime-" + uuid.uuid4().hex
            thread = params.get("threadId", thread)
            result = {"thread": {"id": thread}}
        elif method == "turn/start":
            result = {"turn": {"id": "runtime-turn"}}
        else:
            result = {}
        if "id" in request:
            send({"jsonrpc": "2.0", "id": request["id"], "result": result})
        if method == "turn/start":
            turn = "\n".join(str(part.get("text", "")) for part in params.get("input", []))
            text = choose_reply(turn)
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

if sys.argv[1:2] == ["usage"]:
    try:
        with open("/tmp/.config/muse/auth.json", encoding="utf-8") as fh:
            print("Not logged in" if "signed-out" in fh.read() else '{"authenticated":true}')
    except OSError:
        print("Not logged in")
elif "exec" in sys.argv[1:]:
    muse()
else:
    app_server()
"#;

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn s(v: &str) -> JsonValue {
    JsonValue::String(v.into())
}

fn num(v: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(v))
}

fn obj<const N: usize>(pairs: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

fn put(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: impl IntoIterator<Item = (&'static str, JsonValue)>,
) {
    let fields: std::collections::BTreeMap<String, JsonValue> =
        fields.into_iter().map(|(k, v)| (k.into(), v)).collect();
    if store.get(collection, id).unwrap().is_some() {
        store
            .update(collection, id, None, &mut |row| {
                row.fields = fields.clone();
                Ok(None)
            })
            .unwrap();
    } else {
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }
}

fn compose(root: &Path) -> wefton_cli::compose::ServiceSet {
    let context = GlobalContext {
        data_dir: root.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".into(),
    };
    wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|error| panic!("compose failed: {:?}", error.cause))
}

fn close(services: &mut wefton_cli::compose::ServiceSet) {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    wefton_cli::compose::close_service_set(
        services,
        &PlatformDeadline {
            operation_id: "close-fixture".into(),
            phase: "close".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    )
    .unwrap();
}

fn signed_list(muse_digest: &str, retirement: Option<(&LocalAdmission, &str, bool)>) -> Vec<u8> {
    use wefton_contracts::runtime_list::document::{FileEntry, PlatformRow, VersionRow};
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence += 10;
    if document.block(MUSE).is_none() {
        document.clis.extend(
            wefton_contracts::runtime_list::document::parse_document(include_bytes!(
                "fixtures/lnx_d47_muse_floor.json"
            ))
            .unwrap()
            .clis,
        );
    }
    let block = document
        .clis
        .iter_mut()
        .find(|b| b.runtime_id == MUSE)
        .expect("muse block");
    block.versions.push(VersionRow {
        version: MUSE_VER.into(),
        admission: "signed".into(),
        platforms: vec![PlatformRow {
            download: None,
            os: "linux".into(),
            arch: std::env::consts::ARCH.into(),
            npm_platform_version: None,
            archive_sri: None,
            package_root: None,
            manifest_sha256: Some(muse_digest.into()),
            manifest_url: Some(
                "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.28&file=manifest.json"
                    .into(),
            ),
            executable: FileEntry {
                relpath: "muse".into(),
                sha256: muse_digest.into(),
            },
            helpers: Vec::new(),
            egress_hosts: Vec::new(),
            fallback_models: None,
            replaces: None,
        }],
    });
    if let Some((codex, copilot_digest, use_followers)) = retirement {
        let follower = |id: &str| {
            use_followers.then(
                || wefton_contracts::runtime_list::document::FallbackModels {
                    default: id.into(),
                    ids: vec![id.into()],
                },
            )
        };
        block.versions.last_mut().unwrap().platforms[0].fallback_models = follower(MUSE_MODEL);
        let copilot = document
            .clis
            .iter_mut()
            .find(|block| block.runtime_id == COPILOT)
            .unwrap();
        let platform = copilot
            .versions
            .iter_mut()
            .find(|row| row.version == COPILOT_VER)
            .unwrap()
            .platforms
            .iter_mut()
            .find(|row| row.os == "linux" && row.arch == "x86_64")
            .unwrap();
        platform.executable.sha256 = copilot_digest.into();
        platform.fallback_models = follower(COPILOT_FOLLOWER);
        if use_followers {
            let codex_block = document
                .clis
                .iter_mut()
                .find(|block| block.runtime_id == CODEX)
                .unwrap();
            let mut platform = codex_block
                .versions
                .iter()
                .flat_map(|row| &row.platforms)
                .find(|row| row.os == "linux" && row.arch == "x86_64")
                .unwrap()
                .clone();
            platform.npm_platform_version = Some(format!("{CODEX_VER}-linux-x64"));
            platform.executable.sha256 = codex.executable_sha256.clone();
            for helper in &mut platform.helpers {
                helper.sha256 = codex
                    .helpers
                    .iter()
                    .find(|entry| entry.name == helper.name)
                    .unwrap()
                    .sha256
                    .clone();
            }
            platform.fallback_models = follower(CODEX_MODEL);
            codex_block.versions.push(VersionRow {
                version: CODEX_VER.into(),
                admission: "signed".into(),
                platforms: vec![platform],
            });
        }
    }
    let payload = wefton_contracts::runtime_list::document::render_document(&document);
    wefton_contracts::runtime_list::document::parse_document(&payload).unwrap();
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&LIST_SEED).unwrap();
    let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    serde_json::to_vec(&json!({
        "key_id": "sr-rp-05-fixture",
        "payload": encode(&payload),
        "signature": encode(signer.sign(&payload).as_ref()),
    }))
    .unwrap()
}

struct Rig {
    _dirs: [wefton_testkit::ForceTempDir; 3],
    root: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    lead: String,
    disp: String,
}

impl Rig {
    fn new(two_vendors: bool) -> Self {
        Self::with_retirement_fixtures(two_vendors, None)
    }

    fn with_retirement_fixtures(two_vendors: bool, followers: Option<bool>) -> Self {
        Self::with_vendor(two_vendors, followers, VENDOR_PY)
    }

    fn with_vendor(two_vendors: bool, followers: Option<bool>, vendor: &str) -> Self {
        let bwrap = fs::canonicalize("/usr/bin/bwrap").expect("bwrap installed");
        let dirs = [(); 3].map(|()| wefton_testkit::ForceTempDir::named("seatshown").unwrap());
        let [root, home, repo] = dirs.each_ref().map(|d| d.path().canonicalize().unwrap());

        fs::write(repo.join("README.md"), "seatshown fixture\n").unwrap();
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["add", "-A"],
            [&who[..], &["commit", "-qm", "init"]].concat(),
        ] {
            let st = wefton_testkit::command_from("git")
                .current_dir(&repo)
                .args(args)
                .status()
                .unwrap();
            assert!(st.success());
        }

        let frames: Vec<&str> = MUSE_CAPTURE
            .lines()
            .filter(|line| line.starts_with('{'))
            .collect();
        let program = vendor.replace(
            "MUSE_FRAMES",
            &format!(
                "[json.loads(l) for l in r\"\"\"\n{}\n\"\"\".split(\"\\n\") if l]",
                frames.join("\n")
            ),
        );

        let codex_dir = root.join("runtimes/codex");
        let codex_bin = codex_dir.join("bin/codex");
        fs::create_dir_all(codex_bin.parent().unwrap()).unwrap();
        fs::write(codex_dir.join("codex-package.json"), "{}").unwrap();
        let codex_src = program.replace("VERSION_LINE", "\"codex-cli 0.171.0\"");
        wefton_testkit::exec_fixture::write_executable(&codex_bin, codex_src.as_bytes(), 0o700)
            .unwrap();
        let codex_digest = sha256_hex(codex_src.as_bytes());
        let helpers = [
            ("codex-code-mode-host", "bin/codex-code-mode-host"),
            ("bwrap", "codex-resources/bwrap"),
            ("rg", "codex-path/rg"),
        ]
        .map(|(name, relpath)| {
            let p = codex_dir.join(relpath);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            wefton_testkit::exec_fixture::write_executable(&p, b"#!/bin/sh\nexit 0\n", 0o700)
                .unwrap();
            AdmittedHelper {
                name: name.into(),
                relpath: relpath.into(),
                sha256: sha256_hex(b"#!/bin/sh\nexit 0\n"),
            }
        });

        let muse_bin = root.join("runtimes/muse/bin/muse");
        fs::create_dir_all(muse_bin.parent().unwrap()).unwrap();
        let muse_src = program.replace("VERSION_LINE", "\"Muse Code 1.4.29 (1.4.29)\"");
        wefton_testkit::exec_fixture::write_executable(&muse_bin, muse_src.as_bytes(), 0o700)
            .unwrap();
        let muse_digest = sha256_hex(muse_src.as_bytes());

        fs::write(
            root.join("sandbox.json"),
            json!({"runtime": "bubblewrap", "executable": bwrap}).to_string(),
        )
        .unwrap();

        let mut runtimes = vec![json!({
            "id": CODEX, "state": "READY", "path": codex_bin,
            "plugin_version": CODEX_VER, "digest": codex_digest,
            "schema_hash": format!("sha256:{codex_digest}"),
        })];
        if two_vendors {
            runtimes.push(json!({
                "id": MUSE, "state": "READY", "path": muse_bin,
                "plugin_version": MUSE_VER, "digest": muse_digest,
                "schema_hash": format!("sha256:{muse_digest}"),
            }));
        }
        let copilot_program = COPILOT_FIXTURE
            .replace("1.0.0", COPILOT_VER)
            .replace("import os\n", "import os\nimport uuid\n")
            .replace("loaded=False", "session = uuid.uuid4().hex\nloaded=False")
            .replace("sessionId=name", "sessionId=session")
            .replace(
                "assert request[\"params\"][\"sessionId\"] == name",
                "session = request[\"params\"][\"sessionId\"]",
            );
        let copilot_digest = sha256_hex(copilot_program.as_bytes());
        if followers.is_some() {
            let copilot_bin = root.join("runtimes/copilot/copilot");
            fs::create_dir_all(copilot_bin.parent().unwrap()).unwrap();
            wefton_testkit::exec_fixture::write_executable(
                &copilot_bin,
                copilot_program.as_bytes(),
                0o700,
            )
            .unwrap();
            runtimes.push(json!({
                "id": COPILOT, "state": "READY", "path": copilot_bin,
                "plugin_version": COPILOT_VER, "digest": copilot_digest,
                "schema_hash": "a".repeat(64),
            }));
            let login = home.join(".copilot/config.json");
            fs::create_dir_all(login.parent().unwrap()).unwrap();
            fs::write(&login, r#"{"token":"fixture"}"#).unwrap();
            fs::set_permissions(login, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::write(
            root.join("runtimes/registry.json"),
            json!({"version": 1, "runtimes": runtimes}).to_string(),
        )
        .unwrap();

        let protocol = "openai.codex.app-server.v2";
        let machine_id = fs::read_to_string("/etc/machine-id").unwrap();
        let admission = LocalAdmission {
            runtime_id: CODEX.into(),
            version: CODEX_VER.into(),
            os: "linux".into(),
            arch: std::env::consts::ARCH.into(),
            admission: LocalKind::LocalVerified,
            executable_sha256: codex_digest,
            helpers: helpers.into(),
            protocol_id: protocol.into(),
            contract_digest: sha256_hex(protocol.as_bytes()),
            vendor_evidence: Some(VendorEvidence {
                kind: "npm-registry-signature".into(),
                package: "@openai/codex".into(),
                npm_platform_version: format!("{CODEX_VER}-linux-fixture"),
                integrity: "sha512-fixture".into(),
                keyid: "fixture".into(),
                signature: "fixture".into(),
            }),
            data_dir_identity: root.to_str().unwrap().into(),
            machine_id: Some(machine_id.trim().to_ascii_lowercase()),
            actor: "human:test".into(),
            confirmed_warning: None,
            snapshot: None,
            admitted_at: "2026-01-01T00:00:00Z".into(),
        };
        fs::write(
            root.join("runtimes/local-admissions.json"),
            wefton_contracts::runtime_list::admissions::render_admissions(std::slice::from_ref(
                &admission,
            )),
        )
        .unwrap();
        fs::write(
            root.join("list.json"),
            signed_list(
                &muse_digest,
                followers.map(|enabled| (&admission, copilot_digest.as_str(), enabled)),
            ),
        )
        .unwrap();

        // Vendor stand-ins use only the private holders below this data root.
        let logins = root.join("logins");
        for folder in [
            "",
            "openai.codex",
            "meta.muse",
            "meta.muse/muse",
            "github.copilot",
        ] {
            let path = logins.join(folder);
            fs::create_dir_all(&path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        for name in [
            "openai.codex/auth.json",
            "meta.muse/muse/auth.json",
            "github.copilot/config.json",
        ] {
            if name.starts_with("github.") && followers.is_none() {
                continue;
            }
            let path = logins.join(name);
            // Several Muse seats can launch at once with a static fixture.
            let value = if name.starts_with("meta.") {
                r#"{"apiKey":"fixture"}"#
            } else {
                "{}"
            };
            fs::write(&path, value).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let mut services = compose(&root);
        wefton::n01_commands::imp::ensure_bootstrap_directories(&services, None).unwrap();
        let state = &services.state_inputs().unwrap().state;
        put(
            state.store(),
            "effect-authorization",
            "current",
            [("authorizationRevision", num(1)), ("roleGrants", obj([]))],
        );
        let entry = |model: &str, cli: &str, efforts: &[&str], tier: &str| {
            obj([
                ("model", s(model)),
                ("cli", s(cli)),
                ("cliId", s(&model.replace(' ', "-"))),
                (
                    "efforts",
                    JsonValue::Array(efforts.iter().map(|e| s(e)).collect()),
                ),
                (
                    "tier_override",
                    obj([
                        ("tier", s(tier)),
                        ("actor", s("human:tester")),
                        ("changed_at", s("2026-01-01T00:00:00.000Z")),
                        ("reason", s("fixture capability")),
                        ("policy_revision", num(1)),
                        ("event_id", s(model)),
                    ]),
                ),
            ])
        };
        let mut catalog = vec![
            entry(CODEX_MODEL, CODEX, &["low", "medium", "high"], "working"),
            entry(CODEX_LIGHT, CODEX, &["low", "medium"], "light"),
            entry(CODEX_TOP, CODEX, &["high", "xhigh"], "top"),
            entry(CODEX_LABEL, CODEX, &["low"], "light"),
        ];
        if two_vendors {
            catalog.push(entry(MUSE_MODEL, MUSE, &["high"], "working"));
            catalog.push(entry(MUSE_TOP, MUSE, &["high", "xhigh"], "top"));
        }
        if followers.is_some() {
            catalog.push(entry(COPILOT_MODEL, COPILOT, &["high"], "working"));
            catalog.push(entry(COPILOT_FOLLOWER, COPILOT, &["high"], "working"));
        }
        put(
            state.store(),
            "model-policy",
            "policy",
            [("catalog", JsonValue::Array(catalog))],
        );
        let disk_limits = obj([
            ("disk_floor_gb", JsonValue::Number(JsonNumber::Float(1e-9))),
            ("disk_warn_gb", JsonValue::Number(JsonNumber::Float(2e-9))),
            (
                "disk_floor_percent",
                JsonValue::Number(JsonNumber::Float(1e-12)),
            ),
            (
                "disk_warn_percent",
                JsonValue::Number(JsonNumber::Float(2e-12)),
            ),
        ]);
        let sandbox = obj([
            ("runtime", s("bubblewrap")),
            ("executable", s(bwrap.to_str().unwrap())),
            ("image", s("name:tag")),
            ("network", s("none")),
        ]);
        put(
            state.store(),
            "projects",
            PROJECT,
            [
                ("name", s("seatshown")),
                ("repo", s(repo.to_str().unwrap())),
                ("policyRevision", num(1)),
                (
                    "policy",
                    obj([
                        ("sandbox", sandbox),
                        (
                            "limits",
                            obj([
                                ("retention", disk_limits),
                                (
                                    "usage",
                                    obj([("pacing", obj([("enabled", JsonValue::Bool(false))]))]),
                                ),
                            ]),
                        ),
                    ]),
                ),
                ("createdAt", s("2026-01-01T00:00:00.000Z")),
            ],
        );
        close(&mut services);

        let mut rig = Self {
            _dirs: dirs,
            root,
            home,
            repo,
            lead: String::new(),
            disp: String::new(),
        };
        let lead_out = rig.ok(&[
            "agent",
            "spawn",
            "--seat",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--name",
            "lead",
            "--role",
            "leader",
            "--runtime",
            CODEX,
            "--model",
            CODEX_MODEL,
            "--effort",
            "low",
        ]);
        rig.lead = extract_id(&lead_out, "agent_");
        rig.ok(&[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--agent",
            &rig.lead,
            "--ttl",
            "7200",
        ]);
        let disp_out = rig.ok(&[
            "agent",
            "spawn",
            "--seat",
            "--project",
            PROJECT,
            "--actor",
            &rig.lead_actor(),
            "--name",
            "disp",
            "--role",
            "dispatcher",
            "--runtime",
            CODEX,
            "--model",
            CODEX_MODEL,
            "--effort",
            "low",
        ]);
        rig.disp = extract_id(&disp_out, "agent_");
        rig
    }

    fn lead_actor(&self) -> String {
        format!("agent:{}", self.lead)
    }

    fn cmd(&self, args: &[&str]) -> (bool, String) {
        let mut cmd = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        cmd.args(args)
            .arg("--data-dir")
            .arg(&self.root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home)
            .env("WEFTON_LANG", "en")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
            .env(
                "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
                self.root.join("list.json"),
            )
            .current_dir(&self.repo);
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        let out = cmd.output().expect("run wefton");
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), combined)
    }

    fn ok(&self, args: &[&str]) -> String {
        let (ok, out) = self.cmd(args);
        assert!(ok, "command failed {args:?}:\n{out}");
        out
    }

    fn run_printed_shell(&self, line: &str) -> (bool, String) {
        let bin_dir = Path::new(env!("CARGO_BIN_EXE_wefton")).parent().unwrap();
        let path_env = format!("{}:/usr/bin:/bin", bin_dir.display());
        let mut cmd = wefton_testkit::command_from("sh");
        cmd.args(["-c", line])
            .env_clear()
            .env("PATH", path_env)
            .env("HOME", &self.home)
            .env("WEFTON_DATA_DIR", &self.root)
            .env("WEFTON_LANG", "en")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
            .env(
                "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
                self.root.join("list.json"),
            )
            .current_dir(&self.repo);
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        let out = cmd.output().expect("run printed command");
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), combined)
    }

    fn spawn_seat(
        &self,
        name: &str,
        role: &str,
        runtime: &str,
        model: &str,
        effort: &str,
    ) -> String {
        let out = self.ok(&[
            "agent",
            "spawn",
            "--seat",
            "--project",
            PROJECT,
            "--actor",
            &self.lead_actor(),
            "--name",
            name,
            "--role",
            role,
            "--runtime",
            runtime,
            "--model",
            model,
            "--effort",
            effort,
        ]);
        extract_id(&out, "agent_")
    }

    fn create_and_run_dispatcher(&self, reply_directive: &str, task_tier: Option<&str>) -> String {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let brief = self.root.join(format!("brief-{nonce}.md"));
        fs::write(
            &brief,
            format!(
                "goal: Test seatshown.\nacceptance: verified.\nconstraints: local.\nSEATSHOWN_REPLY: {reply_directive}\n"
            ),
        )
        .unwrap();
        let actor = self.lead_actor();
        let req_id = format!("req-{nonce}");
        let created = self.ok(&[
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--request-id",
            &req_id,
            "--brief-file",
            brief.to_str().unwrap(),
        ]);
        let task_id = extract_id(&created, "task_");
        let _ = fs::remove_file(&brief);
        if let Some(tier) = task_tier {
            self.with_project_store(|store| {
                store
                    .update("tasks", &task_id, None, &mut |row| {
                        row.fields.insert("tier".into(), s(tier));
                        Ok(None)
                    })
                    .unwrap();
            });
        }
        self.ok(&[
            "agent",
            "ask",
            "--agent",
            &self.disp,
            "--task",
            &task_id,
            "--project",
            PROJECT,
            "--actor",
            &actor,
        ]);
        self.ok(&[
            "session",
            "run",
            "--agent",
            &self.disp,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--once",
        ]);
        task_id
    }

    fn with_project_store<T>(&self, f: impl FnOnce(&dyn StorePort) -> T) -> T {
        let mut services = compose(&self.root);
        let out = f(services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap());
        close(&mut services);
        out
    }

    fn with_root_store<T>(&self, f: impl FnOnce(&dyn StorePort) -> T) -> T {
        let mut services = compose(&self.root);
        let out = f(services.state_inputs().unwrap().state.store());
        close(&mut services);
        out
    }

    fn task_record(&self, task_id: &str) -> wefton_state_ports::store::StoredRecord {
        self.with_project_store(|store| store.get("tasks", task_id).unwrap().unwrap())
    }

    fn agent_record(&self, agent_id: &str) -> wefton_state_ports::store::StoredRecord {
        self.with_project_store(|store| store.get("agents", agent_id).unwrap().unwrap())
    }

    fn leader_notices(&self, task_id: &str) -> Vec<String> {
        self.with_project_store(|store| {
            let mut rows = store
                .list("messages", &|r| {
                    r.fields.get("to") == Some(&s(&self.lead))
                        && r.fields.get("task_id") == Some(&s(task_id))
                })
                .unwrap();
            rows.sort_by_key(|r| r.id.clone());
            rows.into_iter()
                .filter_map(|r| match r.fields.get("body") {
                    Some(JsonValue::Object(body)) => match body.get("text") {
                        Some(JsonValue::String(text)) => Some(text.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect()
        })
    }

    fn live_agent_count(&self) -> usize {
        self.with_project_store(|store| {
            store
                .list("agents", &|r| r.fields.get("status") != Some(&s("RETIRED")))
                .unwrap()
                .len()
        })
    }

    fn pack_text(&self) -> String {
        let path = self
            .root
            .join("dispatch-packs")
            .join(PROJECT)
            .join(&self.disp)
            .join("pack.md");
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
    }
}

fn extract_id(text: &str, prefix: &str) -> String {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .find(|w| w.starts_with(prefix) && w.len() > prefix.len() + 8)
        .unwrap_or_else(|| panic!("no {prefix} id in:\n{text}"))
        .to_owned()
}

fn printed_commands(notice: &str) -> Vec<String> {
    notice
        .lines()
        .filter_map(|line| line.trim().strip_prefix("command: ").map(str::to_owned))
        .collect()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn no_relay() -> Result<(), wefton_foundation::core_error::WeftonError> {
    Ok(())
}

#[test]
fn real_iso_seatshown_seats_needed_commands_run_and_old_form() {
    let rig = Rig::new(true);
    let before = rig.live_agent_count();

    let task = rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1, reviewer x1; tier T2", None);
    assert_eq!(rig.live_agent_count(), before, "host must open no seats");

    let rec = rig.task_record(&task);
    assert_eq!(rec.fields.get("seatsNeededTier"), Some(&s("T2")));
    let Some(JsonValue::Array(proposals)) = rec.fields.get("seatsNeededProposals") else {
        panic!("missing seatsNeededProposals: {:?}", rec.fields);
    };
    assert_eq!(proposals.len(), 2, "{proposals:?}");

    let notices = rig.leader_notices(&task);
    assert_eq!(notices.len(), 1, "{notices:?}");
    let notice = &notices[0];
    let commands = printed_commands(notice);
    assert_eq!(commands.len(), 2, "expected 2 spawn commands:\n{notice}");

    // Extract proposed (role, runtime, model, effort) from record and prove
    // cross-vendor + that each printed command works verbatim as printed.
    let mut runtimes = Vec::new();
    for (proposal, cmd) in proposals.iter().zip(&commands) {
        let JsonValue::Object(m) = proposal else {
            panic!("proposal not object: {proposal:?}");
        };
        assert_eq!(m.get("status"), Some(&s("proposed")), "{m:?}");
        let runtime = match m.get("runtime") {
            Some(JsonValue::String(v)) => v.clone(),
            other => panic!("bad runtime: {other:?}"),
        };
        let model = match m.get("model") {
            Some(JsonValue::String(v)) => v.clone(),
            other => panic!("bad model: {other:?}"),
        };
        let effort = match m.get("effort") {
            Some(JsonValue::String(v)) => Some(v.clone()),
            _ => None,
        };
        assert!(notice.contains(&runtime), "{notice}");
        assert!(notice.contains(&model), "{notice}");
        runtimes.push(runtime.clone());

        let (ok, out) = rig.run_printed_shell(cmd);
        assert!(ok, "printed command failed:\n{cmd}\n{out}");
        let spawned_id = extract_id(&out, "agent_");
        let spawned = rig.agent_record(&spawned_id);
        assert_eq!(spawned.fields.get("runtimePluginId"), Some(&s(&runtime)));
        assert_eq!(spawned.fields.get("modelId"), Some(&s(&model)));
        if let Some(level) = effort {
            assert_eq!(spawned.fields.get("effort"), Some(&s(&level)));
        }
    }
    assert_ne!(
        runtimes[0], runtimes[1],
        "reviewer must come from another vendor when one can start: {notice}"
    );

    // Old form without `; tier` uses brief's stored tier when present, else T2.
    // Retire a seat whose mixed-case name collides with the task's generated `-1` name.
    let lead = rig.lead_actor();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let brief = rig.root.join(format!("brief-collide-{nonce}.md"));
    fs::write(
        &brief,
        "goal: colliding seat name check.\nacceptance: verified.\nconstraints: local.\nSEATSHOWN_REPLY: SEATS_NEEDED: worker x1\n",
    )
    .unwrap();
    let created = rig.ok(&[
        "task",
        "create",
        "--project",
        PROJECT,
        "--actor",
        &lead,
        "--request-id",
        &format!("req-collide-{nonce}"),
        "--tier",
        "T1",
        "--brief-file",
        brief.to_str().unwrap(),
    ]);
    let old_brief_tier = extract_id(&created, "task_");
    let _ = fs::remove_file(&brief);
    let tag = old_brief_tier.strip_prefix("task_").unwrap();
    assert_eq!(tag.len(), 32);
    let colliding = format!("Worker-{tag}-1");
    let retired = rig.spawn_seat(&colliding, "worker", CODEX, CODEX_MODEL, "high");
    rig.ok(&[
        "agent",
        "retire",
        &retired,
        "--project",
        PROJECT,
        "--actor",
        &lead,
    ]);
    rig.ok(&[
        "agent",
        "ask",
        "--agent",
        &rig.disp,
        "--task",
        &old_brief_tier,
        "--project",
        PROJECT,
        "--actor",
        &lead,
    ]);
    rig.ok(&[
        "session",
        "run",
        "--agent",
        &rig.disp,
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--once",
    ]);
    assert_eq!(
        rig.task_record(&old_brief_tier)
            .fields
            .get("seatsNeededTier"),
        Some(&s("T1"))
    );
    let collide_notice = &rig.leader_notices(&old_brief_tier)[0];
    assert!(
        collide_notice.contains(&format!("worker-{tag}-2")),
        "expected next free seat name after colliding retired {colliding}:\n{collide_notice}"
    );
    let old_default = rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1", None);
    assert_eq!(
        rig.task_record(&old_default).fields.get("seatsNeededTier"),
        Some(&s("T2"))
    );
    // Both tasks waited at once, and a retired seat keeps its colliding name.
    for task in [&old_brief_tier, &old_default] {
        for cmd in printed_commands(&rig.leader_notices(task)[0]) {
            let (ok, out) = rig.run_printed_shell(&cmd);
            assert!(ok, "printed command failed:\n{cmd}\n{out}");
        }
    }
}

#[test]
fn real_iso_seatshown_one_vendor_and_router_hold() {
    let rig = Rig::new(true);

    // Hold the whole vendor, including its working-class T3 fallback.
    // The 5-min hold is within the 10-min review wait:
    // same vendor reviews (no HOLD), and notice says "better reviewer free at HH:MMZ".
    let soon_hold_until = now_ms() + 5 * 60 * 1000;
    rig.with_root_store(|store| {
        let set = runtime_holds::set(
            store,
            RuntimeHold {
                key: runtime_holds::HoldKey::for_model(MUSE, None).unwrap(),
                set_at: now_ms(),
                reason: "rate".into(),
                kind: HoldKind::Rate {
                    attempt: 1,
                    next_eligible: soon_hold_until,
                    retry_after: Some(soon_hold_until),
                },
                notice_sent: false,
            },
            "system",
            &mut no_relay,
        )
        .unwrap();
        assert!(set, "expected 5-min hold to be set");
    });
    let t3_soon =
        rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1, reviewer x1; tier T3", None);
    let n3_soon = &rig.leader_notices(&t3_soon)[0];
    let soon_minute = soon_hold_until.div_ceil(60_000);
    let soon_free = format!(
        "better reviewer free at {:02}:{:02}Z",
        soon_minute / 60 % 24,
        soon_minute % 60
    );
    assert!(
        n3_soon.contains("no other vendor can start; same-vendor reviewer proposed")
            && n3_soon.contains(&soon_free),
        "expected same-vendor fallback with soon-free time:\n{n3_soon}"
    );
    assert!(!n3_soon.contains("HOLD"), "must not HOLD:\n{n3_soon}");

    // Held for 30 min (> 10-min review wait): clear the active 5-min hold first
    // because runtime_holds::set keeps an active Rate hold instead of replacing it.
    let later_hold_until = now_ms() + 30 * 60 * 1000;
    rig.with_root_store(|store| {
        let key = runtime_holds::HoldKey::for_model(MUSE, None).unwrap();
        let cleared = runtime_holds::clear(
            store,
            &wefton_contracts::model_ids::SeatPool::new(MUSE, None, None, None),
            now_ms(),
            "system",
            false,
            true,
            &mut no_relay,
        )
        .unwrap();
        assert!(cleared, "expected 5-min hold to be cleared");
        let set = runtime_holds::set(
            store,
            RuntimeHold {
                key,
                set_at: now_ms(),
                reason: "rate".into(),
                kind: HoldKind::Rate {
                    attempt: 1,
                    next_eligible: later_hold_until,
                    retry_after: Some(later_hold_until),
                },
                notice_sent: false,
            },
            "system",
            &mut no_relay,
        )
        .unwrap();
        assert!(set, "expected 30-min hold to be set");
    });
    let t3_later =
        rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1, reviewer x1; tier T3", None);
    let n3_later = &rig.leader_notices(&t3_later)[0];
    assert!(
        n3_later.contains("no other vendor can start; same-vendor reviewer proposed")
            && !n3_later.contains("better reviewer free at "),
        "expected same-vendor fallback without soon-free time:\n{n3_later}"
    );
    rig.with_root_store(|store| {
        let cleared = runtime_holds::clear(
            store,
            &wefton_contracts::model_ids::SeatPool::new(MUSE, None, None, None),
            now_ms(),
            "system",
            false,
            true,
            &mut no_relay,
        )
        .unwrap();
        assert!(cleared, "expected 30-min hold to be cleared");
    });

    // Signed out: wefton's own sign-in file is gone (the vendor's
    // folder is never read).
    fs::remove_file(rig.root.join("logins/meta.muse/muse/auth.json")).unwrap();

    // T2 with one vendor only: reviewer falls back to same vendor AND says so.
    let t2 = rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1, reviewer x1; tier T2", None);
    let n2 = &rig.leader_notices(&t2)[0];
    assert!(
        n2.contains("no other vendor can start; same-vendor reviewer proposed"),
        "expected same-vendor note:\n{n2}"
    );
    let cmds = printed_commands(n2);
    assert_eq!(cmds.len(), 2, "{n2}");
    for cmd in &cmds {
        let (ok, out) = rig.run_printed_shell(cmd);
        assert!(ok, "printed command failed:\n{cmd}\n{out}");
    }

    // T3 with one vendor only: the same vendor reviews too AND it says so.
    let t3 = rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1, reviewer x1; tier T3", None);
    let n3 = &rig.leader_notices(&t3)[0];
    assert!(
        n3.contains("no other vendor can start; same-vendor reviewer proposed"),
        "expected same-vendor note on T3:\n{n3}"
    );

    // Hold every working/top model while leaving a light model for the
    // dispatcher. Its medium effort can serve both T2 legs. T3 has no
    // allowed effort on that light model, so advice must name the hold.
    rig.with_project_store(|store| {
        store
            .update("agents", &rig.disp, None, &mut |row| {
                row.fields.insert("modelId".into(), s(CODEX_LIGHT));
                Ok(None)
            })
            .unwrap();
    });
    // The hold of the signed-out runtime ends first: that frees nothing.
    let (soon, year_2100) = (now_ms() + 3_600_000, 4_102_444_800_000);
    rig.with_root_store(|store| {
        for (runtime, model, reset_at) in [
            (CODEX, CODEX_MODEL, year_2100),
            (CODEX, CODEX_TOP, year_2100),
            (MUSE, MUSE_MODEL, soon),
        ] {
            runtime_holds::set(
                store,
                RuntimeHold {
                    key: runtime_holds::HoldKey::for_model(runtime, Some(model)).unwrap(),
                    set_at: now_ms(),
                    reason: "quota".into(),
                    kind: HoldKind::Quota {
                        reset_at: Some(reset_at),
                    },
                    notice_sent: false,
                },
                "system",
                &mut no_relay,
            )
            .unwrap();
        }
    });
    let light =
        rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1, reviewer x1; tier T2", None);
    let light_notice = &rig.leader_notices(&light)[0];
    for role in ["worker", "reviewer"] {
        assert!(
            light_notice.lines().any(|line| {
                line.starts_with(&format!("- {role}"))
                    && line.contains(&format!("model={CODEX_LIGHT} "))
            }),
            "expected the {role} to degrade to light:\n{light_notice}"
        );
    }
    assert!(
        light_notice.contains("no T2 reviewer can start;"),
        "expected the reviewer tier fallback to be announced:\n{light_notice}"
    );
    let th = rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1, reviewer x1; tier T3", None);
    let nh = &rig.leader_notices(&th)[0];
    assert!(
        nh.lines()
            .any(|line| line.contains("- reviewer") && line.contains("HOLD")),
        "expected a reviewer hold notice:\n{nh}"
    );
    assert!(
        nh.contains("quota") || nh.contains("short window"),
        "expected hold reason:\n{nh}"
    );
    assert!(
        nh.contains("ends: 2100-01-01T00:00:00Z"),
        "expected ISO end timestamp in hold notice:\n{nh}"
    );
}

#[test]
fn real_iso_seatshown_pack_lists_all_cannot_reasons_and_turn_agrees() {
    let rig = Rig::new(true);
    let ok_idle = rig.spawn_seat("ok-idle", "worker", CODEX, CODEX_MODEL, "high");
    let ok_busy = rig.spawn_seat("ok-busy", "worker", CODEX, CODEX_MODEL, "high");
    let paused = rig.spawn_seat("seat-paused", "worker", CODEX, CODEX_MODEL, "high");
    let bad_model = rig.spawn_seat("seat-badmodel", "worker", CODEX, CODEX_MODEL, "high");
    let rate_held = rig.spawn_seat("seat-rateheld", "worker", CODEX, CODEX_LIGHT, "low");
    let quota_held = rig.spawn_seat("seat-quota", "worker", CODEX, CODEX_TOP, "high");
    let label_held = rig.spawn_seat("seat-label", "worker", CODEX, CODEX_LABEL, "low");
    let signed_out = rig.spawn_seat("seat-signout", "worker", MUSE, MUSE_MODEL, "high");

    // Mutate seat/hold/sign-in state to cover every CANNOT reason.
    rig.with_project_store(|store| {
        store
            .update("agents", &ok_busy, None, &mut |row| {
                row.fields.insert("status".into(), s("BUSY"));
                Ok(None)
            })
            .unwrap();
        store
            .update("agents", &paused, None, &mut |row| {
                row.fields.insert("paused".into(), JsonValue::Bool(true));
                row.fields.insert("consecutiveFailures".into(), num(3));
                Ok(None)
            })
            .unwrap();
        store
            .update("agents", &bad_model, None, &mut |row| {
                row.fields.insert("modelId".into(), s("gpt-99-removed"));
                Ok(None)
            })
            .unwrap();
    });

    let rate_until = now_ms() + 1_800_000;
    let quota_until = now_ms() + 7_200_000;
    rig.with_root_store(|store| {
        for model in [CODEX_LIGHT, "gpt-5.6-mini"] {
            let hold = RuntimeHold {
                key: runtime_holds::HoldKey::for_model(CODEX, Some(model)).unwrap(),
                set_at: now_ms(),
                reason: "rate".into(),
                kind: HoldKind::Rate {
                    attempt: 2,
                    next_eligible: rate_until,
                    retry_after: Some(rate_until),
                },
                notice_sent: false,
            };
            runtime_holds::set(store, hold, "system", &mut no_relay).unwrap();
        }
        runtime_holds::set(
            store,
            RuntimeHold {
                key: runtime_holds::HoldKey::for_model(CODEX, Some(CODEX_TOP)).unwrap(),
                set_at: now_ms(),
                reason: "quota".into(),
                kind: HoldKind::Quota {
                    reset_at: Some(quota_until),
                },
                notice_sent: false,
            },
            "system",
            &mut no_relay,
        )
        .unwrap();
    });
    // Signed out: wefton's own sign-in file is gone (the vendor's
    // folder is never read).
    fs::remove_file(rig.root.join("logins/meta.muse/muse/auth.json")).unwrap();

    // Run dispatcher turn so host writes pack.md via the real session path.
    let task = rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1; tier T1", None);
    let notice = &rig.leader_notices(&task)[0];
    assert!(
        !notice.contains(CODEX_LABEL),
        "held model proposed:\n{notice}"
    );
    let pack = rig.pack_text();
    let line_for = |name: &str| {
        pack.lines()
            .find(|l| l.contains(&format!("{name} ")))
            .unwrap_or_else(|| panic!("seat {name} missing from pack:\n{pack}"))
    };

    let l_idle = line_for("ok-idle");
    assert!(
        l_idle.contains("role=worker")
            && l_idle.contains("level=high")
            && l_idle.contains("free")
            && l_idle.contains("CAN START"),
        "{l_idle}"
    );
    let l_busy = line_for("ok-busy");
    assert!(
        l_busy.contains("busy") && l_busy.contains("CAN START"),
        "{l_busy}"
    );
    let l_paused = line_for("seat-paused");
    assert!(
        l_paused.contains("CANNOT:") && l_paused.contains("paused after failures"),
        "{l_paused}"
    );
    let l_bad = line_for("seat-badmodel");
    assert!(
        l_bad.contains("CANNOT:") && l_bad.contains("not in the current list"),
        "{l_bad}"
    );
    let l_rate = line_for("seat-rateheld");
    assert!(
        l_rate.contains("CANNOT:") && l_rate.contains("runtime held until 20"),
        "{l_rate}"
    );
    let l_label = line_for("seat-label");
    assert!(l_label.contains("runtime held until 20"), "{l_label}");
    let l_quota = line_for("seat-quota");
    assert!(
        l_quota.contains("CANNOT:") && l_quota.contains("quota used up until 20"),
        "{l_quota}"
    );
    let l_signout = line_for("seat-signout");
    assert!(
        l_signout.contains("CANNOT:") && l_signout.contains("runtime signed out"),
        "{l_signout}"
    );

    // Same function gates real turn start: every CANNOT seat refuses `session run`
    // with the matching refusal reason (never just `no_queued_message`).
    for (label, id, expected) in [
        ("paused", paused.as_str(), "agent_paused"),
        ("bad_model", bad_model.as_str(), "model_retirement_hold"),
        ("rate_held", rate_held.as_str(), "runtime_rate_held"),
        ("label_held", label_held.as_str(), "runtime_rate_held"),
        ("quota_held", quota_held.as_str(), "runtime_quota_held"),
        (
            "signed_out",
            signed_out.as_str(),
            "runtime_sign_in_required",
        ),
        ("unused_idle", ok_idle.as_str(), ""),
    ] {
        if label == "unused_idle" {
            // Healthy idle seat is NOT refused by startability (just has no queued message).
            continue;
        }
        let (ok, out) = rig.cmd(&[
            "session",
            "run",
            "--agent",
            id,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--once",
        ]);
        assert!(!ok, "{label} seat must refuse session run, got ok:\n{out}");
        assert!(
            !out.contains("no_queued_message"),
            "{label} seat must fail for startability, not missing message:\n{out}"
        );
        assert!(
            out.contains(expected),
            "{label} seat expected refusal containing `{expected}`:\n{out}"
        );
    }
    let _ = Duration::from_secs(0);
}

#[test]
fn real_iso_seatshown_two_waiting_tasks_open_both_seats() {
    let rig = Rig::new(false);
    let before = rig.live_agent_count();

    let task_a = rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1; tier T2", None);
    let task_b = rig.create_and_run_dispatcher("SEATS_NEEDED: worker x1; tier T2", None);
    assert_eq!(rig.live_agent_count(), before, "host must open no seats");

    let cmds_a = printed_commands(&rig.leader_notices(&task_a)[0]);
    let cmds_b = printed_commands(&rig.leader_notices(&task_b)[0]);
    assert_eq!(cmds_a.len(), 1, "{cmds_a:?}");
    assert_eq!(cmds_b.len(), 1, "{cmds_b:?}");
    assert_ne!(
        cmds_a[0], cmds_b[0],
        "two waiting tasks must get distinct seat names and commands"
    );

    let (ok_a, out_a) = rig.run_printed_shell(&cmds_a[0]);
    assert!(
        ok_a,
        "first printed command failed:\n{}\n{out_a}",
        cmds_a[0]
    );
    let (ok_b, out_b) = rig.run_printed_shell(&cmds_b[0]);
    assert!(
        ok_b,
        "second printed command failed:\n{}\n{out_b}",
        cmds_b[0]
    );

    let id_a = extract_id(&out_a, "agent_");
    let id_b = extract_id(&out_b, "agent_");
    assert_ne!(id_a, id_b, "both printed commands must open distinct seats");
    assert_eq!(
        rig.live_agent_count(),
        before + 2,
        "both seats must be open after running both printed commands"
    );
}

#[test]
fn real_iso_seatshown_dispatch_refusal_retry_and_second_try_to_leader() {
    let rig = Rig::new(false);
    let actor = rig.lead_actor();
    let busy_ok = rig.spawn_seat("busy-ok", "worker", CODEX, CODEX_MODEL, "high");
    let paused = rig.spawn_seat("seat-paused", "worker", CODEX, CODEX_MODEL, "high");
    let _rate_held = rig.spawn_seat("seat-rate", "worker", CODEX, CODEX_LIGHT, "low");
    let bad_model = rig.spawn_seat("bad-model", "worker", CODEX, CODEX_MODEL, "high");

    rig.with_project_store(|store| {
        store
            .update("agents", &busy_ok, None, &mut |row| {
                row.fields.insert("status".into(), s("BUSY"));
                Ok(None)
            })
            .unwrap();
        store
            .update("agents", &paused, None, &mut |row| {
                row.fields.insert("paused".into(), JsonValue::Bool(true));
                Ok(None)
            })
            .unwrap();
        store
            .update("agents", &bad_model, None, &mut |row| {
                row.fields.insert("modelId".into(), s("gpt-99-removed"));
                Ok(None)
            })
            .unwrap();
    });
    rig.with_root_store(|store| {
        runtime_holds::set(
            store,
            RuntimeHold {
                key: runtime_holds::HoldKey::for_model(CODEX, Some(CODEX_LIGHT)).unwrap(),
                set_at: now_ms(),
                reason: "rate".into(),
                kind: HoldKind::Rate {
                    attempt: 1,
                    next_eligible: now_ms() + 1_800_000,
                    retry_after: Some(now_ms() + 1_800_000),
                },
                notice_sent: false,
            },
            "system",
            &mut no_relay,
        )
        .unwrap();
    });

    // Case 1: first DISPATCH to paused seat is refused -> retry on busy healthy seat succeeds.
    let task1 = rig.create_and_run_dispatcher(
        "DISPATCH: seat seat-paused; tier T2; review full; reviewer any",
        None,
    );
    assert_ne!(
        rig.task_record(&task1).fields.get("assignee"),
        Some(&s(&paused)),
        "paused seat must not receive task"
    );
    // Second turn in the same check picks up the host's Question and retries with busy-ok.
    rig.ok(&[
        "session",
        "run",
        "--agent",
        &rig.disp,
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--once",
    ]);
    assert_eq!(
        rig.task_record(&task1).fields.get("assignee"),
        Some(&s(&busy_ok)),
        "busy healthy seat must be accepted on retry"
    );

    // Case 2: first DISPATCH to rate-held seat refused, second to bad-model seat refused
    // -> task returns to leader with BOTH reasons.
    let task2 = rig.create_and_run_dispatcher(
        "DISPATCH: seat seat-rate; tier T2; review full; reviewer any",
        None,
    );
    rig.ok(&[
        "session",
        "run",
        "--agent",
        &rig.disp,
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--once",
    ]);
    let rec2 = rig.task_record(&task2);
    assert_eq!(
        rec2.fields.get("assignee"),
        Some(&s(&actor)),
        "task2 must return to leader: {:?}",
        rec2.fields
    );
    let reasons = match rec2.fields.get("returnReasons") {
        Some(JsonValue::String(text)) => text.clone(),
        other => panic!("expected returnReasons: {other:?}"),
    };
    assert!(reasons.contains("runtime held until"), "{reasons}");
    assert!(reasons.contains("not in the current list"), "{reasons}");
    let notices = rig.leader_notices(&task2);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("runtime held until"), "{}", notices[0]);
    assert!(
        notices[0].contains("not in the current list"),
        "{}",
        notices[0]
    );
}

#[test]
fn real_iso_runtime_upgrade_declared_muse_worker() {
    let vendor = VENDOR_PY.replace("    frames = MUSE_FRAMES", "    if '--list-models' in sys.argv: sys.exit(1)\n    frames = MUSE_FRAMES")
        .replacen("    text = choose_reply(turn)", r#"    model = sys.argv[sys.argv.index("--model")+1]
    assert sys.argv[sys.argv.index("--reasoning-effort")+1] == "low"
    if "fixture-denied" in turn:
        send({"payload":{"kind":"run_terminal","terminal":"failed","text":"Model is not available on your plan (fixture denial)"}})
        sys.exit(1)
    expected = re.search(r"fixture-check=(muse-[a-z0-9.-]+)",turn)
    assert model == (expected.group(1) if expected else "muse-ember-1.0"), model
    text = choose_reply(turn)"#,1);
    let rig = Rig::with_vendor(true, None, &vendor);
    rig.with_root_store(|store| {
        put(
            store,
            "runtime-model-sources",
            MUSE,
            [("install_id", s("1.4.28:old"))],
        );
        store
            .update("model-policy", "policy", None, &mut |policy| {
                policy.fields.insert("revision".into(), num(1));
                policy
                    .fields
                    .insert("assignments".into(), obj([("leader", JsonValue::Null)]));
                let Some(JsonValue::Array(rows)) = policy.fields.get_mut("catalog") else {
                    panic!()
                };
                for row in rows {
                    let JsonValue::Object(fields) = row else {
                        panic!()
                    };
                    if fields.get("model") == Some(&s(MUSE_MODEL)) {
                        fields.insert(
                            "efforts".into(),
                            JsonValue::Array(vec![s("low"), s("high")]),
                        );
                        fields.insert("discovery_source".into(), s("muse-default-fallback"));
                    }
                }
                Ok(None)
            })
            .unwrap();
    });
    let listed = rig.ok(&["models", "list", "--runtime", MUSE, "--json"]);
    let list: serde_json::Value = serde_json::from_str(&listed).unwrap();
    let row = &list["models"][0];
    assert_eq!(row["model"], MUSE_MODEL, "{listed}");
    assert_eq!(row["available"], true);
    assert_eq!(row["efforts"], json!(["low", "high"]));
    assert!(row["probedAtUnixSeconds"].is_null() && row.get("readWithVersion").is_none());
    assert!(rig.ok(&["guide"]).contains("Wefton leader guide"));
    let send = |seat: &str, message: &str| {
        rig.ok(&[
            "message",
            "send",
            seat,
            message,
            "--project",
            PROJECT,
            "--actor",
            &rig.lead_actor(),
        ]);
    };
    let run = |seat: &str| {
        rig.cmd(&[
            "session",
            "run",
            "--agent",
            seat,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--once",
        ])
    };
    let starts = |seat: &str, id: &str| {
        rig.with_project_store(|store| {
            store
                .list(wefton_feature_ports::launch_judge::RUN_RECORDS, &|row| {
                    row.fields.get("agentId") == Some(&s(seat))
                        && row.fields.get("model") == Some(&s(id))
                        && row.fields.get("effort") == Some(&s("low"))
                })
                .unwrap()
                .len()
        })
    };
    for (i, id) in [
        "muse-wonder-1.0",
        "muse-wonder-full-1.0",
        "muse-ember-1.1",
        "muse-ember-1.0",
        "muse-spark-1.3",
        "muse-spark-1.2",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            list["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["model"] == id && r["available"] == true),
            "{listed}"
        );
        let seat = rig.spawn_seat(&format!("verify-{i}"), "worker", MUSE, id, "low");
        rig.ok(&[
            "agent",
            "set-model",
            &seat,
            "--project",
            PROJECT,
            "--actor",
            &rig.lead_actor(),
            "--model",
            id,
            "--effort",
            "low",
        ]);
        assert_eq!(rig.agent_record(&seat).fields["modelId"], s(id));
        send(&seat, &format!("fixture-check={id} verify this model"));
        let (ok, out) = run(&seat);
        assert!(ok, "{id}: {out}");
        assert!(starts(&seat, id) > 0, "{id}: {out}");
    }
    let seat = rig.spawn_seat("after-upgrade", "worker", MUSE, "muse-ember-1.1", "low");
    rig.ok(&[
        "agent",
        "set-model",
        &seat,
        "--project",
        PROJECT,
        "--actor",
        &rig.lead_actor(),
        "--model",
        "muse-ember-1.0",
        "--effort",
        "low",
    ]);
    let task = rig.create_and_run_dispatcher(
        "DISPATCH: seat after-upgrade; tier T1; review full; reviewer any",
        Some("T1"),
    );
    assert_eq!(
        rig.task_record(&task).fields.get("assignee"),
        Some(&s(&seat)),
        "pack: {} task: {:?}",
        rig.pack_text(),
        rig.task_record(&task)
    );
    rig.ok(&[
        "session",
        "run",
        "--agent",
        &seat,
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--once",
    ]);
    let denied = rig.spawn_seat("no-access", "worker", MUSE, "muse-wonder-full-1.0", "low");
    send(&denied, "fixture-denied");
    let (ok, words) = run(&denied);
    assert!(!ok && words.contains("fixture denial"), "{words}");
    let before = starts(&denied, "muse-wonder-full-1.0");
    assert!(before > 0);
    let _ = run(&denied);
    assert_eq!(starts(&denied, "muse-wonder-full-1.0"), before);
}
