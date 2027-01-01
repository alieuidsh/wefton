//! Real-entry end-to-end sandbox tests for vendor programs.
//!
//! Starts the real `wefton` binary and real `/usr/bin/bwrap` sandbox with a
//! signed stand-in program (`fixtures/rootpack_standin.py`) speaking ACP v1
//! (for `github.copilot`: worker, reviewer, researcher, dispatcher) and
//! one-shot JSONL (for `meta.muse`: dispatcher; `integrator` is omitted in
//! `crates/isolation-rules/src/space_budget.rs:102-128`, so it is covered by
//! host/pack tests in `rootpack_measure.rs`). Every path and command named in
//! the delivered context pack or overflow notice is read/run INSIDE the
//! sandbox and verified against the host's exact SHA-256 and byte count.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]

use super::acp_g15_e2e_fake_acceptance::{SEAT_LEADER, close, compose, seat_leader};
use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT: &str = "project_11111111111111111111111111111111";
const ACTOR: &str = "human:rootpack";
const COPILOT: &str = "github.copilot";
const COPILOT_VERSION: &str = "1.0.104";
const MUSE: &str = "meta.muse";
const MUSE_VERSION: &str = "1.4.29";
const STANDIN: &str = include_str!("fixtures/rootpack_standin.py");
const MUSE_CAPTURE: &str =
    include_str!("../../../transports/tests/it/fixtures/rt24/muse_tool_turn_capture.jsonl");
const LIST_SEED: [u8; 32] = [
    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4,
    0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
];
const TURN_TIMEOUT: Duration = Duration::from_secs(180);

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn s(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn u(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn obj<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(fields.map(|(k, v)| (k.to_owned(), v)).into())
}

fn put<const N: usize>(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: [(&str, JsonValue); N],
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields.map(|(k, v)| (k.to_owned(), v)).into(),
            },
        )
        .unwrap();
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_EDITOR", "true")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit_all(dir: &Path, msg: &str) -> String {
    git(dir, &["add", "-A"]);
    git(
        dir,
        &[
            "-c",
            "user.name=rootpack",
            "-c",
            "user.email=rootpack@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            msg,
        ],
    );
    git(dir, &["rev-parse", "HEAD"])
}

fn signed_list(copilot_digest: &str, muse_digest: &str) -> Vec<u8> {
    use wefton_contracts::runtime_list::document::{FileEntry, PlatformRow, VersionRow};
    let mut doc = crate::harness::time_fmt::list_for_signing();
    doc.sequence += 20;
    // Use the ACP fixture identity with a version at the compiled floor.
    doc.clis.retain(|c| c.runtime_id != COPILOT);
    doc.clis.extend(
        wefton_contracts::runtime_list::document::parse_document(include_bytes!(
            "fixtures/reviewed_acp_floor.json"
        ))
        .unwrap()
        .clis
        .into_iter()
        .filter(|c| c.runtime_id == COPILOT),
    );
    let copilot_block = doc
        .clis
        .iter_mut()
        .find(|c| c.runtime_id == COPILOT)
        .expect("copilot block");
    copilot_block.versions.clear();
    copilot_block.versions.push(VersionRow {
        version: COPILOT_VERSION.into(),
        admission: "signed".into(),
        platforms: vec![PlatformRow {
            download: None,
            replaces: None,
            os: "linux".into(),
            arch: std::env::consts::ARCH.into(),
            npm_platform_version: None,
            archive_sri: None,
            package_root: None,
            manifest_sha256: None,
            manifest_url: None,
            executable: FileEntry {
                relpath: "copilot".into(),
                sha256: copilot_digest.into(),
            },
            helpers: Vec::new(),
            egress_hosts: Vec::new(),
            fallback_models: None,
        }],
    });
    if doc.block(MUSE).is_none() {
        doc.clis.extend(
            wefton_contracts::runtime_list::document::parse_document(include_bytes!(
                "fixtures/lnx_d47_muse_floor.json"
            ))
            .unwrap()
            .clis,
        );
    }
    let muse_block = doc
        .clis
        .iter_mut()
        .find(|c| c.runtime_id == MUSE)
        .expect("muse block");
    muse_block.versions.push(VersionRow {
        version: MUSE_VERSION.into(),
        admission: "signed".into(),
        platforms: vec![PlatformRow {
            download: None,
            replaces: None,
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
        }],
    });
    let payload = wefton_contracts::runtime_list::document::render_document(&doc);
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&LIST_SEED).unwrap();
    let enc = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    serde_json::to_vec(&json!({
        "key_id": "sr-rp-05-fixture",
        "payload": enc(&payload),
        "signature": enc(signer.sign(&payload).as_ref()),
    }))
    .unwrap()
}

struct Rig {
    _temp: tempfile::TempDir,
    dir: PathBuf,
    data: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    leader: String,
    list_path: PathBuf,
}

impl Rig {
    fn new(name: &str) -> Self {
        std::fs::canonicalize("/usr/bin/bwrap").expect("native bwrap required");
        let exe = std::env::current_exe().unwrap();
        let fixture_parent = if name.starts_with("diskfair-") {
            // The kept cache is deliberately unavailable on tmpfs.
            exe.parent().unwrap()
        } else {
            Path::new("/tmp")
        };
        let temp = tempfile::Builder::new()
            .prefix(&format!("wefton-rootpack-{name}-"))
            .tempdir_in(fixture_parent)
            .unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let data = dir.join("data");
        let home = dir.join("home");
        let repo = dir.join("repo");
        for p in [
            &data,
            &home,
            &repo,
            &home.join(".copilot"),
            &home.join(".config/muse"),
            &data.join("runtimes/copilot/bin"),
            &data.join("runtimes/muse/bin"),
        ] {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(
            data.join("sandbox.json"),
            r#"{"runtime":"bubblewrap","executable":"/usr/bin/bwrap"}"#,
        )
        .unwrap();
        let frames: Vec<&str> = MUSE_CAPTURE
            .lines()
            .filter(|line| line.starts_with('{'))
            .collect();
        let muse_frames = format!(
            "[json.loads(l) for l in r\"\"\"\n{}\n\"\"\".split(\"\\n\") if l]",
            frames.join("\n")
        );
        let copilot_src = STANDIN
            .replace("STANDIN_MODE", "\"copilot\"")
            .replace(
                "STANDIN_VERSION",
                &format!("\"GitHub Copilot CLI {COPILOT_VERSION}.\""),
            )
            .replace("STANDIN_MUSE_FRAMES", "[]");
        let muse_src = STANDIN
            .replace("STANDIN_MODE", "\"muse\"")
            .replace("STANDIN_VERSION", "\"Muse Code 1.4.29 (1.4.29)\"")
            .replace("STANDIN_MUSE_FRAMES", &muse_frames);
        let copilot_bin = data.join("runtimes/copilot/bin/copilot");
        let muse_bin = data.join("runtimes/muse/bin/muse");
        wefton_testkit::exec_fixture::write_executable(&copilot_bin, copilot_src.as_bytes(), 0o700)
            .unwrap();
        wefton_testkit::exec_fixture::write_executable(&muse_bin, muse_src.as_bytes(), 0o700)
            .unwrap();
        let copilot_digest = sha256_hex(copilot_src.as_bytes());
        let muse_digest = sha256_hex(muse_src.as_bytes());
        let list_path = data.join("list.json");
        fs::write(&list_path, signed_list(&copilot_digest, &muse_digest)).unwrap();

        let copilot_login = home.join(".copilot/config.json");
        fs::write(&copilot_login, r#"{"token":"rootpack-fixture"}"#).unwrap();
        fs::set_permissions(&copilot_login, fs::Permissions::from_mode(0o600)).unwrap();
        let muse_login = home.join(".config/muse/auth.json");
        fs::write(&muse_login, "{}").unwrap();
        fs::set_permissions(&muse_login, fs::Permissions::from_mode(0o600)).unwrap();
        // Only wefton's own sign-in counts.
        let own = home.join(".local/share/wefton/sign-ins/meta.muse/muse");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("auth.json"), "{}").unwrap();
        fs::set_permissions(own.join("auth.json"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(own.join(".auth.json.lock"), "").unwrap();
        // The own store lives under <data>/logins; the
        // session runs below read their sign-in from there.
        for (vendor, name, body) in [
            (
                "github.copilot",
                "config.json",
                r#"{"token":"rootpack-fixture"}"#,
            ),
            ("meta.muse/muse", "auth.json", "{}"),
        ] {
            let dir = data.join("logins").join(vendor);
            fs::create_dir_all(&dir).unwrap();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
            let auth = dir.join(name);
            fs::write(&auth, body).unwrap();
            fs::set_permissions(&auth, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::set_permissions(data.join("logins"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(
            data.join("logins/meta.muse"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::write(data.join("logins/meta.muse/muse/.auth.json.lock"), "").unwrap();

        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("README.md"), "rootpack fixture\n").unwrap();
        commit_all(&repo, "initial");

        let mut services = compose(&data);
        let state = &services.state_inputs().unwrap().state;
        put(
            state.store(),
            "projects",
            PROJECT,
            [
                ("name", s("rootpack")),
                ("repo", s(repo.to_str().unwrap())),
                ("policyRevision", u(1)),
                (
                    "policy",
                    obj([
                        (
                            "limits",
                            obj([("timeouts", obj([("totalMs", u(120_000))]))]),
                        ),
                        (
                            "sandbox",
                            obj([
                                ("runtime", s("bubblewrap")),
                                ("executable", s("/usr/bin/bwrap")),
                                ("image", s("name:tag")),
                                ("network", s("none")),
                            ]),
                        ),
                    ]),
                ),
                ("createdAt", s("2026-01-01T00:00:00.000Z")),
            ],
        );
        if state
            .store()
            .get("effect-authorization", "current")
            .unwrap()
            .is_none()
        {
            put(
                state.store(),
                "effect-authorization",
                "current",
                [("authorizationRevision", u(1)), ("roleGrants", obj([]))],
            );
        }
        put(
            state.store(),
            "model-policy",
            "policy",
            [(
                "catalog",
                JsonValue::Array(vec![
                    obj([
                        ("model", s("m-b")),
                        ("cli", s(COPILOT)),
                        ("cliId", s("m-b")),
                        ("efforts", JsonValue::Array(vec![s("high")])),
                    ]),
                    obj([
                        ("model", s("muse-spark-1.3")),
                        ("cli", s(MUSE)),
                        ("cliId", s("muse-spark-1.3")),
                        ("efforts", JsonValue::Array(vec![s("high")])),
                    ]),
                ]),
            )],
        );
        close(&mut services);

        let reg_row = |id: &str, path: &Path, version: &str, digest: &str| {
            json!({
                "id": id,
                "state": "READY",
                "path": path,
                "plugin_version": version,
                "digest": digest,
                "schema_hash": format!("sha256:{digest}"),
            })
        };
        fs::write(
            data.join("runtimes/registry.json"),
            json!({
                "version": 1,
                "runtimes": [
                    reg_row(COPILOT, &copilot_bin, COPILOT_VERSION, &copilot_digest),
                    reg_row(MUSE, &muse_bin, MUSE_VERSION, &muse_digest),
                ]
            })
            .to_string(),
        )
        .unwrap();

        let rig = Self {
            _temp: temp,
            dir,
            data,
            home,
            repo,
            leader: String::new(),
            list_path,
        };
        seat_leader(&rig.data, PROJECT, COPILOT);
        let acquired = rig.run(&["leader", "acquire", "--project", PROJECT]);
        let leader = acquired["leaderId"].as_str().unwrap().to_owned();
        assert_eq!(leader, SEAT_LEADER);
        Self { leader, ..rig }
    }

    fn call(&self, args: &[&str]) -> Output {
        let mut cmd = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        let state_home = self.dir.join("xdg-state");
        fs::create_dir_all(&state_home).unwrap();
        cmd.env_clear()
            .env("WEFTON_LANG", "en")
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &state_home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
            .env("WEFTON_TEST_RUNTIME_LIST_EMBEDDED", &self.list_path)
            .current_dir(&self.dir)
            .args(args)
            .args(["--json", "--data-dir"])
            .arg(&self.data);
        if args != ["status"]
            && args.first() != Some(&"doctor")
            && !args.starts_with(&["project", "limits", "spaces"])
        {
            cmd.args(["--actor", ACTOR]);
        }
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
        let out = super::harness::ext::run_command_timeout(&mut cmd, TURN_TIMEOUT)
            .expect("wefton CLI finishes");
        eprintln!(
            "rootpack {args:?} -> {} stdout_len={} stderr={}",
            out.status,
            out.stdout.len(),
            String::from_utf8_lossy(&out.stderr)
                .chars()
                .take(400)
                .collect::<String>()
        );
        out
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.call(args);
        assert!(
            out.status.success(),
            "wefton {args:?} failed: status={:?}\nstdout={}\nstderr={}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout)
            .or_else(|_| {
                serde_json::from_slice(
                    out.stdout
                        .trim_ascii_end()
                        .rsplit(|b| *b == b'\n')
                        .next()
                        .unwrap(),
                )
            })
            .unwrap()
    }

    fn spawn(
        &self,
        name: &str,
        role: &str,
        runtime: &str,
        model: &str,
        text: Option<&str>,
    ) -> Value {
        let mut args = vec![
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--name",
            name,
            "--role",
            role,
            "--runtime",
            runtime,
            "--model",
            model,
            "--effort",
            "high",
            "--task-title",
            name,
            "--from",
            &self.leader,
        ];
        if let Some(t) = text {
            args.extend(["--task-text", t]);
        }
        self.run(&args)
    }

    fn ask(&self, agent: &str, text: &str) -> String {
        let task = self.create_ask_task(agent, text);
        self.ask_task(agent, &task)
    }

    fn create_ask_task(&self, agent: &str, text: &str) -> String {
        let mut services = compose(&self.data);
        let JsonValue::Object(task) = services
            .handles()
            .create_task(
                PROJECT,
                ACTOR,
                text,
                &["Inspect the prompt".into()],
                &[],
                Some(agent),
            )
            .unwrap()
        else {
            panic!("task creation returned no record");
        };
        close(&mut services);
        let JsonValue::String(task) = &task["id"] else {
            panic!("task creation returned no id");
        };
        task.clone()
    }

    fn ask_task(&self, agent: &str, task: &str) -> String {
        let out = self.run(&[
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--agent",
            agent,
            "--task",
            task,
            "--from",
            &self.leader,
        ]);
        out["runId"]
            .as_str()
            .unwrap_or_else(|| panic!("ask returned no runId: {out}"))
            .to_owned()
    }

    fn settled_count(&self, agent: &str) -> usize {
        let mut services = compose(&self.data);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        let n = store
            .list("reply-settlements", &|row| {
                matches!(row.fields.get("agent_id"), Some(JsonValue::String(id)) if id == agent)
            })
            .unwrap()
            .len();
        close(&mut services);
        n
    }

    fn turn_probe(&self, agent: &str, run_id: Option<&str>, write: bool) -> Value {
        let before = self.settled_count(agent);
        let mut args = vec![
            "session",
            "run",
            "--once",
            "--project",
            PROJECT,
            "--agent",
            agent,
        ];
        if write {
            args.push("--write");
        }
        if let Some(id) = run_id {
            args.extend(["--run-id", id]);
        }
        let out = self.call(&args);
        assert!(
            out.status.success(),
            "session run failed: status={:?}\nstdout={}\nstderr={}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let mut services = compose(&self.data);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        let mut rows: Vec<_> = store
            .list("reply-settlements", &|row| {
                matches!(row.fields.get("agent_id"), Some(JsonValue::String(id)) if id == agent)
            })
            .unwrap()
            .into_iter()
            .filter_map(|row| match row.fields.get("reply") {
                Some(JsonValue::String(reply)) => Some(reply.clone()),
                _ => None,
            })
            .collect();
        close(&mut services);
        assert!(
            rows.len() > before || !rows.is_empty(),
            "no settled reply for {agent}"
        );
        let reply = rows.pop().unwrap();
        let begin = reply
            .find("ROOTPACK-PROBE-BEGIN\n")
            .unwrap_or_else(|| panic!("no probe begin in reply: {reply}"));
        let rest = &reply[begin + "ROOTPACK-PROBE-BEGIN\n".len()..];
        let end = rest
            .find("\nROOTPACK-PROBE-END")
            .unwrap_or_else(|| panic!("no probe end in reply: {reply}"));
        use std::io::Read as _;
        const PROBE_LIMIT: u64 = 512 * 1024;
        let compressed = base64::engine::general_purpose::STANDARD
            .decode(&rest[..end])
            .expect("valid probe encoding");
        let mut bytes = Vec::new();
        flate2::read::ZlibDecoder::new(compressed.as_slice())
            .take(PROBE_LIMIT + 1)
            .read_to_end(&mut bytes)
            .expect("read probe");
        assert!(bytes.len() as u64 <= PROBE_LIMIT, "oversized probe");
        let mut probe: Value = serde_json::from_slice(&bytes).expect("valid probe JSON");
        let packed = base64::engine::general_purpose::STANDARD
            .decode(probe["prompt_packed"].as_str().expect("packed prompt"))
            .expect("prompt base64");
        let mut prompt = String::new();
        flate2::read::ZlibDecoder::new(packed.as_slice())
            .take(PROBE_LIMIT + 1)
            .read_to_string(&mut prompt)
            .expect("prompt zlib");
        assert!(prompt.len() as u64 <= PROBE_LIMIT, "oversized prompt");
        probe["prompt"] = Value::String(prompt);
        probe
    }

    fn agent_worktree(&self, agent: &str) -> PathBuf {
        let mut services = compose(&self.data);
        let row = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap()
            .get("agents", agent)
            .unwrap()
            .unwrap();
        close(&mut services);
        match row.fields.get("worktree") {
            Some(JsonValue::String(path)) => PathBuf::from(path),
            other => panic!("missing worktree for {agent}: {other:?}"),
        }
    }
}

fn assert_read_matches(probe: &Value, key: &str, expected: &[u8]) {
    let entry = probe["reads"]
        .get(key)
        .unwrap_or_else(|| panic!("probe did not read {key}: reads={}", probe["reads"]));
    assert_eq!(
        entry["ok"], true,
        "read {key} failed inside sandbox: {entry}"
    );
    assert_eq!(
        entry["bytes"].as_u64(),
        Some(expected.len() as u64),
        "size mismatch for {key}: {entry}"
    );
    assert_eq!(
        entry["sha256"].as_str(),
        Some(sha256_hex(expected).as_str()),
        "sha256 mismatch for {key}: {entry}"
    );
}

fn assert_overflow_read(probe: &Value, prompt: &str, key: &str, user_text: &str, end_marker: &str) {
    let entry = probe["reads"]
        .get(key)
        .unwrap_or_else(|| panic!("probe did not read {key}: reads={}", probe["reads"]));
    assert_eq!(
        entry["ok"], true,
        "read {key} failed inside sandbox: {entry}"
    );
    let actual = entry["bytes"]
        .as_u64()
        .unwrap_or_else(|| panic!("missing bytes for {key}: {entry}"));
    assert!(
        actual >= user_text.len() as u64,
        "overflow {key} shorter than user text: {actual} < {}",
        user_text.len()
    );
    assert!(
        prompt.contains(&format!("({actual} bytes")),
        "prompt does not cite exact stored byte count ({actual} bytes) for {key}:\n{prompt}"
    );
    let prefix: String = user_text.chars().take(12).collect();
    let head = entry["head"].as_str().unwrap_or("");
    let (origin, body) = head.split_once('\n').expect("stored brief header");
    assert!(
        origin.starts_with("Brief of task task_") && origin.ends_with(", from the task record"),
        "overflow {key} has the wrong brief origin: {origin:?}"
    );
    assert!(
        body.starts_with(&prefix),
        "overflow {key} head does not start with user text prefix {prefix:?}: {head:?}"
    );
    let tail = entry["tail"].as_str().unwrap_or("");
    assert!(
        tail.contains(end_marker),
        "overflow {key} tail missing {end_marker:?}: {tail:?}"
    );
}

fn diskfair_limits(rig: &Rig, cache_gib: &str) {
    rig.run(&[
        "project",
        "limits",
        "set",
        "disk.worker=1g",
        "entries.worker=1000",
        &format!("retention.build_cache_project_gb={cache_gib}"),
        "--project",
        PROJECT,
    ]);
}

fn diskfair_allocate(path: &Path, bytes: u64) {
    let file = fs::File::create(path).unwrap();
    rustix::fs::fallocate(&file, rustix::fs::FallocateFlags::empty(), 0, bytes).unwrap();
}

fn set_disk_hold(rig: &Rig, project: &str) {
    let free = wefton_host_state::storage_report::volume_free_bytes(&rig.data).unwrap();
    let floor = free.div_ceil(1 << 30) + 128;
    rig.run(&[
        "project",
        "limits",
        "set",
        "retention.disk_floor_percent=98",
        "retention.disk_warn_percent=99",
        &format!("retention.disk_floor_gb={floor}"),
        &format!("retention.disk_warn_gb={}", floor + 1),
        "--project",
        project,
    ]);
}

fn assert_disk_wait(rig: &Rig, project: &str, run: &str, agent: &str) -> String {
    use wefton_state_ports::store::Bounded;
    let mut services = compose(&rig.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(project)
        .unwrap();
    let Bounded::Complete(rows) = store
        .list_bounded(
            "runs",
            &|row| row.fields.get("runId") == Some(&s(run)),
            2,
            100,
        )
        .unwrap()
    else {
        panic!("the held run lookup exceeded its limit");
    };
    let [run] = rows.as_slice() else {
        panic!("expected one run: {rows:?}");
    };
    assert_eq!(run.fields["status"], s("queued"));
    let JsonValue::String(message) = &run.fields["requestMessageId"] else {
        panic!("run is missing its request");
    };
    let row = store.get("messages", message).unwrap().unwrap();
    assert_eq!(row.fields["delivery_state"], s("QUEUED"));
    assert!(
        row.fields
            .get("route_take_count")
            .is_none_or(|count| count == &u(0))
    );
    assert!(
        store
            .get("runner-wake-failures", message)
            .unwrap()
            .is_none()
    );
    let waiting = store
        .get("runner-waiting", &format!("{project}:{agent}"))
        .unwrap()
        .expect("the runner recorded the disk wait");
    assert_eq!(waiting.fields["reason"], s("low_disk"), "{waiting:?}");
    close(&mut services);
    message.clone()
}

#[test]
fn real_iso_pack5_disk_hold_in_another_project_is_not_an_admission_death() {
    const OTHER: &str = "project_22222222222222222222222222222222";
    let rig = Rig::new("diskfair-project-hold");
    let repo = rig.dir.join("other-repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("README.md"), "other project\n").unwrap();
    commit_all(&repo, "initial");
    let mut services = compose(&rig.data);
    let store = services.state_inputs().unwrap().state.store();
    let mut fields = store.get("projects", PROJECT).unwrap().unwrap().fields;
    fields.insert("name".into(), s("disk-held"));
    fields.insert("repo".into(), s(repo.to_str().unwrap()));
    store
        .insert(
            "projects",
            &InsertRecord {
                id: OTHER.into(),
                fields,
            },
        )
        .unwrap();
    close(&mut services);
    let leader = rig.run(&[
        "agent",
        "spawn",
        "--project",
        OTHER,
        "--name",
        "other-lead",
        "--role",
        "leader",
        "--runtime",
        COPILOT,
        "--model",
        "m-b",
        "--effort",
        "high",
        "--seat",
    ]);
    let leader = leader["agentId"].as_str().unwrap();
    rig.run(&["leader", "acquire", "--project", OTHER]);
    let held = rig.run(&[
        "agent",
        "spawn",
        "--project",
        OTHER,
        "--name",
        "other-worker",
        "--role",
        "worker",
        "--runtime",
        COPILOT,
        "--model",
        "m-b",
        "--effort",
        "high",
        "--from",
        leader,
        "--task-title",
        "Held work",
        "--task-text",
        "Wait for space",
    ]);
    let held_agent = held["agentId"].as_str().unwrap();
    let held_run = held["runId"].as_str().unwrap();
    set_disk_hold(&rig, OTHER);
    let blocked = rig.call(&[
        "session",
        "run",
        "--once",
        "--write",
        "--project",
        OTHER,
        "--agent",
        held_agent,
        "--run-id",
        held_run,
    ]);
    assert!(!blocked.status.success(), "{blocked:?}");
    assert!(
        String::from_utf8_lossy(&blocked.stderr).contains("disk_space_low"),
        "{blocked:?}"
    );
    let held_round = || {
        let round = rig.call(&["runner", "run", "--once", "--project", OTHER]);
        assert!(round.status.success(), "{round:?}");
        assert_disk_wait(&rig, OTHER, held_run, held_agent)
    };
    let message = held_round();
    for _ in 0..2 {
        assert_eq!(held_round(), message);
    }
    let (agent, run, _, _) = diskfair_seat(&rig, "Continue on the same volume");
    rig.turn_probe(&agent, Some(&run), true);
    assert_eq!(assert_disk_wait(&rig, OTHER, held_run, held_agent), message);
}

#[test]
fn real_iso_pack5_ask_sends_the_stored_brief_once_after_disk_hold() {
    use wefton_feature_ports::launch_judge::RUN_RECORDS;
    use wefton_state_ports::store::Bounded;

    let rig = Rig::new("diskfair-stored-brief");
    let (agent, run, _, _) = diskfair_seat(&rig, "Initial assignment");
    rig.turn_probe(&agent, Some(&run), true);
    let brief = "Read the cobalt ledger for this stored brief.";
    set_disk_hold(&rig, PROJECT);
    let run = rig.ask(&agent, brief);
    let held_round = || {
        let round = rig.call(&["runner", "run", "--once", "--project", PROJECT]);
        assert!(round.status.success(), "{round:?}");
        assert_disk_wait(&rig, PROJECT, &run, &agent)
    };
    let message = held_round();
    assert_eq!(held_round(), message);
    assert_eq!(rig.settled_count(&agent), 1);
    rig.run(&[
        "project",
        "limits",
        "set",
        "retention.disk_floor_percent=null",
        "retention.disk_warn_percent=null",
        "retention.disk_floor_gb=null",
        "retention.disk_warn_gb=null",
        "--project",
        PROJECT,
    ]);
    let probe = rig.turn_probe(&agent, Some(&run), true);
    let prompt = probe["prompt"].as_str().unwrap();
    assert_eq!(prompt.matches(brief).count(), 1, "{prompt}");
    let round = rig.call(&["runner", "run", "--once", "--project", PROJECT]);
    assert!(round.status.success(), "{round:?}");
    let mut services = compose(&rig.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let row = store.get("messages", &message).unwrap().unwrap();
    assert_eq!(row.fields["delivery_state"], s("ACKNOWLEDGED"));
    let Bounded::Complete(turns) = store.list_bounded(
        RUN_RECORDS,
        &|row| row.fields.get("action") == Some(&s("send_turn"))
            && matches!(row.fields.get("requestMessageIds"), Some(JsonValue::Array(ids)) if ids.contains(&s(&message))),
        2,
        100,
    ).unwrap() else {
        panic!("the stored brief was sent more than once");
    };
    assert_eq!(turns.len(), 1, "{turns:?}");
    let Bounded::Complete(replies) = store
        .list_bounded(
            "reply-settlements",
            &|row| row.fields.get("message_id") == Some(&s(&message)),
            2,
            100,
        )
        .unwrap()
    else {
        panic!("multiple settlements for the stored brief");
    };
    assert_eq!(replies.len(), 1, "{replies:?}");
    close(&mut services);
}

fn diskfair_seat(rig: &Rig, brief: &str) -> (String, String, String, PathBuf) {
    let seat = rig.spawn("diskfair-worker", "worker", COPILOT, "m-b", Some(brief));
    let agent = seat["agentId"].as_str().unwrap().to_string();
    let run = seat["runId"].as_str().unwrap().to_string();
    let work = rig.agent_worktree(&agent);
    let task = seat["taskId"].as_str().unwrap().to_string();
    (agent, run, task, work)
}

fn diskfair_rust_fixture(rig: &Rig, work: &Path) {
    fs::write(
        work.join("Cargo.toml"),
        "[package]\nname = \"diskfair-fixture\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    let rustup = rig.home.join(".rustup");
    let toolchain = rustup.join("toolchains/stable-fixture");
    fs::create_dir_all(toolchain.join("lib/rustlib")).unwrap();
    fs::create_dir(toolchain.join("bin")).unwrap();
    fs::write(
        rustup.join("settings.toml"),
        "default_toolchain = \"stable-fixture\"\n",
    )
    .unwrap();
    // The sandbox needs to project a toolchain. The ACP stand-in writes
    // an artifact directly, so the fixture executables are never called.
    for tool in ["cargo", "rustc"] {
        wefton_testkit::exec_fixture::write_executable(
            &toolchain.join("bin").join(tool),
            b"#!/bin/sh\nexit 0\n",
            0o755,
        )
        .unwrap();
    }
}

fn diskfair_wait_sample(rig: &Rig, agent: &str, work: &Path, done: impl Fn() -> bool) {
    use std::io::Read as _;
    let entered = work.join("diskfair-entered");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let since = loop {
        match fs::File::open(&entered) {
            Ok(file) => break file.metadata().unwrap().modified().unwrap(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("cannot read the turn marker: {e}"),
        }
        assert!(
            !done() && std::time::Instant::now() < deadline,
            "the stand-in never began its turn"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    // The sampler writes after running its due disk check. Wait for a
    // sample taken after the first disk check was due.
    let sample_after = (since + wefton_process::space_observe::DISK_FIRST_CHECK)
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let usage_path = rig.data.join("usage/spaces").join(format!("{agent}.json"));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let sampled = loop {
        let usage: Option<Value> = fs::File::open(&usage_path)
            .ok()
            .and_then(|file| serde_json::from_reader(file.take(16 * 1024)).ok());
        if usage
            .and_then(|row| row["sampledAtMs"].as_u64())
            .is_some_and(|ms| ms > sample_after)
        {
            break true;
        }
        if done() || std::time::Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(
        sampled && !done(),
        "turn ended or did not sample its starting cache"
    );
}

/// A successful turn must remain live across an actual disk check. The
/// stand-in waits on our lock, including on a backlogged host.
fn sampled_turn<T: Send>(
    rig: &Rig,
    agent: &str,
    work: &Path,
    check_live: impl FnOnce(),
    run: impl FnOnce() -> T + Send,
) -> T {
    let gate = work.join("diskfair-sample");
    let result = std::thread::scope(|scope| {
        let hold = fs::File::create_new(&gate).unwrap();
        hold.lock().unwrap();
        let turn = scope.spawn(run);
        diskfair_wait_sample(rig, agent, work, || turn.is_finished());
        check_live();
        hold.unlock().unwrap();
        turn.join().unwrap()
    });
    fs::remove_file(gate).unwrap();
    result
}

#[test]
fn real_iso_diskfair_runner_finishes_with_kept_bytes_and_entries_over_seat_budget() {
    let rig = Rig::new("diskfair-kept");
    diskfair_limits(&rig, "2");
    let (agent, _, _, work) = diskfair_seat(&rig, "DISKFAIR-STANDIN");
    let slot = wefton_host_state::cargo_targets::prepare(&rig.data, PROJECT, &work).unwrap();
    diskfair_allocate(&slot.path().join("big-build.bin"), (1 << 30) + (1 << 20));
    for n in 0..1050 {
        fs::File::create(slot.path().join(format!("entry-{n}"))).unwrap();
    }
    let kept = slot.path().to_path_buf();
    drop(slot);

    let out = sampled_turn(
        &rig,
        &agent,
        &work,
        || {},
        || rig.call(&["runner", "run", "--once", "--project", PROJECT]),
    );
    assert!(out.status.success(), "{out:?}");
    let mut services = compose(&rig.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let replies = store.list("reply-settlements", &|row| {
        row.fields.get("agent_id") == Some(&s(&agent))
            && matches!(row.fields.get("reply"), Some(JsonValue::String(reply)) if reply.contains("ROOTPACK-PROBE-BEGIN"))
    }).unwrap();
    assert_eq!(
        replies.len(),
        1,
        "the retained-cache turn did not answer: {out:?}"
    );
    close(&mut services);
    assert!(kept.join("big-build.bin").exists());
    let spaces = rig.run(&[
        "project",
        "limits",
        "spaces",
        "--project",
        PROJECT,
        "--space",
        &agent,
    ]);
    let space = &spaces["spaces"][0];
    assert_eq!(space["breaches"], json!([]), "{space}");
    let disk = &space["live"]["disk"];
    assert!(disk["entries"].as_u64().unwrap() < 1000, "{disk}");
    assert!(disk["keptBuildEntries"].as_u64().unwrap() > 1000, "{disk}");
    assert_eq!(
        disk["keptBuildEntriesCap"].as_u64().unwrap(),
        100_000,
        "{disk}"
    );
    assert!(disk["totalAllocated"].as_u64().unwrap() < 1 << 30, "{disk}");
    assert!(
        disk["keptBuildCacheBytes"].as_u64().unwrap() > 1 << 30,
        "{disk}"
    );
}

#[test]
fn real_iso_diskfair_admission_leaves_kept_cache_until_close_and_refuses_over_budget_work() {
    let rig = Rig::new("diskfair-admission");
    diskfair_limits(&rig, "0.001953125"); // 2 MiB
    let (agent, run, _, work) = diskfair_seat(&rig, "DISKFAIR-STANDIN");
    let slot = wefton_host_state::cargo_targets::prepare(&rig.data, PROJECT, &work).unwrap();
    let artifact = slot.path().join("old-build.bin");
    diskfair_allocate(&artifact, 4 << 20);
    drop(slot);
    let too_large = work.join("seat-work.bin");
    diskfair_allocate(&too_large, (1 << 30) + (1 << 20));

    let args = [
        "session",
        "run",
        "--once",
        "--write",
        "--project",
        PROJECT,
        "--agent",
        &agent,
        "--run-id",
        &run,
    ];
    let refused = rig.call(&args);
    assert!(!refused.status.success(), "{refused:?}");
    let reason = String::from_utf8_lossy(&refused.stderr);
    assert!(
        reason.contains("disk budget exceeded")
            && reason.contains("project limits set 'disk.worker="),
        "{refused:?}"
    );
    assert!(!work.join("diskfair-entered").exists());
    assert!(artifact.exists());
    fs::remove_file(too_large).unwrap();

    let ok = sampled_turn(
        &rig,
        &agent,
        &work,
        || {
            assert!(
                artifact.exists(),
                "the running seat still has its over-cap cache"
            )
        },
        || rig.call(&args),
    );
    assert!(ok.status.success(), "{ok:?}");
    assert!(!artifact.exists());
    assert_eq!(rig.settled_count(&agent), 1);
}

#[test]
fn real_iso_diskfair_launch_leaves_a_locked_kept_root_and_unreadable_child() {
    let rig = Rig::new("diskfair-locked");
    diskfair_limits(&rig, "0.001953125"); // 2 MiB
    let (agent, run, _, work) = diskfair_seat(&rig, "DISKFAIR-STANDIN");
    let slot = wefton_host_state::cargo_targets::prepare(&rig.data, PROJECT, &work).unwrap();
    let target = slot.path().to_path_buf();
    let artifact = target.join("old-build.bin");
    let child = target.join("locked");
    diskfair_allocate(&artifact, 4 << 20);
    fs::create_dir(&child).unwrap();
    fs::set_permissions(&child, fs::Permissions::from_mode(0o0)).unwrap();
    // Keep a lease across close so the test can inspect modes and contents
    // even after the seat has exited.
    fs::set_permissions(&target, fs::Permissions::from_mode(0o0)).unwrap();
    let out = sampled_turn(
        &rig,
        &agent,
        &work,
        || {},
        || {
            rig.call(&[
                "session",
                "run",
                "--once",
                "--write",
                "--project",
                PROJECT,
                "--agent",
                &agent,
                "--run-id",
                &run,
            ])
        },
    );
    let root_mode = fs::symlink_metadata(&target).unwrap().permissions().mode() & 0o7777;
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
    let child_mode = fs::symlink_metadata(&child).unwrap().permissions().mode() & 0o7777;
    fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(work.join("diskfair-entered").exists());
    assert!(artifact.exists());
    assert_eq!((root_mode, child_mode), (0, 0));
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains("Using private build scratch"),
        "{out:?}"
    );
    drop(slot);
}

#[test]
fn real_iso_diskfair_inherited_deep_slot_runs_and_is_removed_on_close() {
    let rig = Rig::new("diskfair-deep");
    diskfair_limits(&rig, "0.001953125"); // 2 MiB, well above the counted part.
    let (agent, run, task, work) = diskfair_seat(&rig, "DISKFAIR-STANDIN");
    let slot = wefton_host_state::cargo_targets::prepare(&rig.data, PROJECT, &work).unwrap();
    let target = slot.path().to_path_buf();
    drop(slot);

    sampled_turn(
        &rig,
        &agent,
        &work,
        || {},
        || rig.turn_probe(&agent, Some(&run), true),
    );
    assert!(target.is_dir(), "closing a shallow cache keeps the slot");
    fs::remove_file(work.join("diskfair-entered")).unwrap();
    let inherited = target.join("inherited");
    fs::create_dir_all((0..129).fold(inherited.clone(), |path, _| path.join("d"))).unwrap();
    fs::set_permissions(&inherited, fs::Permissions::from_mode(0o000)).unwrap();
    let next = rig.ask_task(&agent, &task);
    sampled_turn(
        &rig,
        &agent,
        &work,
        || {},
        || rig.turn_probe(&agent, Some(&next), true),
    );
    assert!(work.join("diskfair-entered").exists());
    assert_eq!(rig.settled_count(&agent), 2);
    let spaces = rig.run(&[
        "project",
        "limits",
        "spaces",
        "--project",
        PROJECT,
        "--space",
        &agent,
    ]);
    assert_eq!(spaces["spaces"][0]["breaches"], json!([]), "{spaces}");
    assert!(
        !target.exists(),
        "closing the turn must evict the deep slot"
    );
}

#[test]
fn real_iso_diskfair_busy_slot_waits_then_charges_private_build_scratch() {
    let rig = Rig::new("diskfair-busy");
    diskfair_limits(&rig, "0.001953125"); // 2 MiB
    let (agent, run, _, work) = diskfair_seat(&rig, "DISKFAIR-STANDIN DISKFAIR-FILL-SCRATCH");
    diskfair_rust_fixture(&rig, &work);
    let slot = wefton_host_state::cargo_targets::prepare(&rig.data, PROJECT, &work).unwrap();
    let target = slot.path().to_path_buf();
    drop(slot);
    let lease = fs::File::open(target.parent().unwrap().join("lease")).unwrap();
    rustix::fs::flock(&lease, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
    let out = rig.call(&[
        "session",
        "run",
        "--once",
        "--write",
        "--project",
        PROJECT,
        "--agent",
        &agent,
        "--run-id",
        &run,
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{out:?}");
    assert!(work.join("diskfair-entered").exists(), "{out:?}");
    assert_eq!(
        stderr.matches("Using private build scratch").count(),
        1,
        "{out:?}"
    );
    assert!(stderr.contains("waiting up to 6 s"), "{out:?}");
    let output = format!("{stderr} {}", String::from_utf8_lossy(&out.stdout));
    assert!(output.contains("kept build folder cap exceeded"), "{out:?}");
    assert!(target.is_dir());
    assert!(!target.join("private-build").exists());
    let spaces = rig.run(&[
        "project",
        "limits",
        "spaces",
        "--project",
        PROJECT,
        "--space",
        &agent,
    ]);
    assert_eq!(
        spaces["spaces"][0]["breaches"][0]["resource"], "kept_builds",
        "{spaces}"
    );
}

#[test]
fn real_iso_diskfair_kept_cache_growth_stops_and_next_turn_runs() {
    let rig = Rig::new("diskfair-growth");
    diskfair_limits(&rig, "0.001953125"); // 2 MiB
    let (agent, run, _, work) = diskfair_seat(&rig, "DISKFAIR-STANDIN DISKFAIR-GROW-CACHE");
    let slot = wefton_host_state::cargo_targets::prepare(&rig.data, PROJECT, &work).unwrap();
    let artifact = slot.path().join("diskfair-build.bin");
    diskfair_allocate(&slot.path().join("inherited.bin"), 8 << 20);
    let stopped = std::thread::scope(|scope| {
        let turn = scope.spawn(|| {
            rig.call(&[
                "session",
                "run",
                "--once",
                "--write",
                "--project",
                PROJECT,
                "--agent",
                &agent,
                "--run-id",
                &run,
            ])
        });
        diskfair_wait_sample(&rig, &agent, &work, || turn.is_finished());
        diskfair_allocate(&artifact, 4 << 20);
        drop(slot);
        turn.join().unwrap()
    });
    let reason = format!(
        "{} {}",
        String::from_utf8_lossy(&stopped.stderr),
        String::from_utf8_lossy(&stopped.stdout)
    );
    assert!(
        !stopped.status.success() && reason.contains("kept build folder cap exceeded"),
        "{stopped:?}; stand-in: {:?}",
        fs::read_to_string(work.join("diskfair-entered")),
    );
    assert!(
        reason.contains("2097152 bytes") && reason.contains("retention.build_cache_project_gb"),
        "{reason}"
    );
    assert!(!artifact.exists(), "host close clears the oversized slot");
    let spaces = rig.run(&[
        "project",
        "limits",
        "spaces",
        "--project",
        PROJECT,
        "--space",
        &agent,
    ]);
    assert_eq!(
        spaces["spaces"][0]["breaches"][0]["resource"], "kept_builds",
        "{spaces}"
    );
    let mut services = compose(&rig.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let stopped_notices = store
        .list("messages", &|row| {
            matches!(row.fields.get("body"), Some(JsonValue::Object(body))
            if body.get("reason") == Some(&s("kept_builds_exceeded")))
        })
        .unwrap();
    assert_eq!(stopped_notices.len(), 1);
    assert_eq!(stopped_notices[0].fields.get("to"), Some(&s(&rig.leader)));
    let JsonValue::Object(body) = &stopped_notices[0].fields["body"] else {
        panic!("limit notice has no body");
    };
    let JsonValue::String(notice) = &body["text"] else {
        panic!("limit notice has no text");
    };
    assert!(notice.contains("4194304 / 2097152 bytes"), "{notice}");
    assert!(
        notice.contains(&format!("wefton project limits spaces --space {agent}")),
        "{notice}"
    );
    assert!(
        notice.contains("wefton project limits set 'retention.build_cache_project_gb="),
        "{notice}"
    );
    close(&mut services);

    let next = rig.ask(
        &agent,
        "DISKFAIR-FOLLOWUP Confirm that the worktree is readable.",
    );
    rig.turn_probe(&agent, Some(&next), true);
    assert!(!artifact.exists());
}

#[test]
fn real_iso_toolchain_notice_allows_two_workers_and_a_reviewer_to_start() {
    let rig = Rig::new("notice");
    let tool = ["deno", "bun", "micromamba"]
        .into_iter()
        .find(|tool| {
            ["/usr/bin", "/bin"]
                .iter()
                .all(|dir| !Path::new(dir).join(tool).exists())
        })
        .expect("fixture needs a home tool absent on this host");
    let mut services = compose(&rig.data);
    services
        .state_inputs()
        .unwrap()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                panic!("project policy missing");
            };
            policy.insert(
                "checks".into(),
                obj([(
                    "lint",
                    obj([("argv", JsonValue::Array(vec![s(tool), s("lint")]))]),
                )]),
            );
            row.fields
                .insert("policyRevision".into(), u(row.version + 1));
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);

    let brief = "Inspect the source and report what you find.";
    let first = rig.spawn("notice-first-worker", "worker", COPILOT, "m-b", Some(brief));
    let second = rig.spawn(
        "notice-second-worker",
        "worker",
        COPILOT,
        "m-b",
        Some(brief),
    );
    for seat in [&first, &second] {
        let agent = seat["agentId"].as_str().unwrap();
        let probe = rig.turn_probe(agent, seat["runId"].as_str(), true);
        assert!(
            probe["prompt"].as_str().unwrap().contains(brief),
            "seat {agent}"
        );
    }

    let worker = first["agentId"].as_str().unwrap();
    let worktree = rig.agent_worktree(worker);
    let base = git(&worktree, &["rev-parse", "HEAD"]);
    fs::write(worktree.join("review-me.txt"), "review fixture\n").unwrap();
    let tip = commit_all(&worktree, "fixture report");
    let task = "task_noticekey_review";
    let mut services = compose(&rig.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    put(
        store,
        "tasks",
        task,
        [
            ("projectId", s(PROJECT)),
            ("title", s("Review the fixture report")),
            ("description", s("Review the fixture report")),
            ("state", s("REPORTED")),
            ("assignee", s(worker)),
            ("base", s(&base)),
            ("assignedBase", s(&base)),
            ("tip", s(&tip)),
            ("tier", s("T2")),
            ("reportRevision", u(1)),
            ("summary", s("The fixture report is complete.")),
        ],
    );
    close(&mut services);

    let spawned = rig.spawn("notice-reviewer", "reviewer", COPILOT, "m-b", None);
    let reviewer = spawned["agentId"].as_str().unwrap();
    let assigned = rig.run(&[
        "review",
        "assign",
        task,
        "--project",
        PROJECT,
        "--reviewer",
        reviewer,
        "--override-diversity",
    ]);
    let run = assigned["review_request"]["runId"].as_str().unwrap();
    let probe = rig.turn_probe(reviewer, Some(run), true);
    assert!(probe["prompt"].as_str().unwrap().contains(task));

    let mut services = compose(&rig.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let key = format!("home-tools-missing:{PROJECT}:{tool}");
    let notices = store
        .find_by_fields("messages", &[("idempotency_key", &key)])
        .unwrap();
    assert_eq!(notices.len(), 1, "one missing-tool notice");
    assert_eq!(notices[0].fields.get("to"), Some(&s(&rig.leader)));
    assert_eq!(notices[0].fields.get("from"), Some(&s(worker)));
    let JsonValue::Object(body) = &notices[0].fields["body"] else {
        panic!("missing notice body");
    };
    let JsonValue::String(said) = &body["text"] else {
        panic!("missing notice text");
    };
    assert!(said.contains(&format!("Seats of this project lack {tool}")));
    for (id, name) in [
        (worker, "notice-first-worker"),
        (second["agentId"].as_str().unwrap(), "notice-second-worker"),
        (reviewer, "notice-reviewer"),
    ] {
        let agent = store.get("agents", id).unwrap().unwrap();
        let JsonValue::String(own) = &agent.fields["toolsMissing"] else {
            panic!("missing tool warning for {name}");
        };
        assert!(own.contains(name) && own.contains(tool), "{own}");
        assert!(!said.contains(name), "{said}");
    }
    close(&mut services);
}

#[test]
fn real_iso_rootpack_worker_shapes() {
    let rig = Rig::new("worker");
    let short = "Fix the queue order so jobs finish FIFO.";
    let spawned = rig.spawn("w1", "worker", COPILOT, "m-b", Some(short));
    let worker = spawned["agentId"].as_str().unwrap().to_owned();
    let run_id = spawned["runId"].as_str().unwrap().to_owned();
    let worktree = rig.agent_worktree(&worker);

    // 1. Short brief
    let p_short = rig.turn_probe(&worker, Some(&run_id), true);
    let prompt = p_short["prompt"].as_str().unwrap();
    assert!(prompt.contains(short), "{prompt}");
    assert!(prompt.contains("sources:"), "{prompt}");
    assert!(!prompt.contains("PACK_PAGE_TRUNCATED"), "{prompt}");

    // 2. 6,000-char Chinese brief (18,000 bytes) stays whole without page cut
    let zh6000: String = "中文任務說明".chars().cycle().take(6000).collect();
    let r_zh = rig.ask(&worker, &zh6000);
    let p_zh = rig.turn_probe(&worker, Some(&r_zh), true);
    let prompt = p_zh["prompt"].as_str().unwrap();
    assert!(prompt.contains(&zh6000), "6000 CJK chars must stay whole");
    assert!(prompt.contains("sources:"));
    assert!(!prompt.contains("PACK_PAGE_TRUNCATED"));

    // 3. >9,000-char Chinese brief spills to .wefton-inbox/ and is readable in sandbox
    let long_zh = format!("{}END-OF-LONG-ZH", "繁體中文測試內容".repeat(1200));
    let r_long = rig.ask(&worker, &long_zh);
    let p_long = rig.turn_probe(&worker, Some(&r_long), true);
    let prompt = p_long["prompt"].as_str().unwrap();
    assert!(!prompt.contains("END-OF-LONG-ZH"));
    let overflow_path = prompt
        .split_whitespace()
        .find(|w| w.starts_with(".wefton-inbox/"))
        .expect("worker overflow path named")
        .trim_end_matches(&['.', ',', ';', ')'][..]);
    assert_overflow_read(&p_long, prompt, overflow_path, &long_zh, "END-OF-LONG-ZH");

    // 4. Five must-read specs + related doc in worktree
    fs::create_dir_all(worktree.join("specs")).unwrap();
    fs::create_dir_all(worktree.join("docs")).unwrap();
    let mut spec_bytes = Vec::new();
    let mut brief = String::from("Implement per");
    for i in 1..=5 {
        let rel = format!("specs/spec-{i}.md");
        let body = format!(
            "# Spec {i}\n{}END-SPEC-{i}\n",
            "spec detail line.\n".repeat(600)
        );
        fs::write(worktree.join(&rel), &body).unwrap();
        spec_bytes.push((rel.clone(), body.into_bytes()));
        brief.push(' ');
        brief.push_str(&rel);
    }
    let notes = "related notes content\n".to_string();
    fs::write(worktree.join("docs/notes.md"), &notes).unwrap();
    brief.push_str(" and docs/notes.md");
    let r_specs = rig.ask(&worker, &brief);
    let p_specs = rig.turn_probe(&worker, Some(&r_specs), true);
    let prompt = p_specs["prompt"].as_str().unwrap();
    assert!(!prompt.contains("PACK_PAGE_TRUNCATED"), "{prompt}");
    assert!(prompt.contains("worktree:"), "{prompt}");
    assert!(prompt.contains("sources:"), "{prompt}");
    assert!(
        prompt.find("sources:").unwrap() < prompt.find("specs/spec-1.md:").unwrap(),
        "fields must precede must-read bodies"
    );
    for (rel, body) in &spec_bytes {
        assert_read_matches(&p_specs, rel, body);
    }
    assert_read_matches(&p_specs, "docs/notes.md", notes.as_bytes());

    let task = rig.create_ask_task(&worker, "Check the prior dead ends.");
    let mut services = compose(&rig.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let notes: Vec<_> = (0..25).map(|i| format!("dead-end evidence {i}")).collect();
    store
        .update("tasks", &task, None, &mut |row| {
            row.fields.insert("deadEndsFrom".into(), s("earlier-seat"));
            row.fields.insert(
                "deadEnds".into(),
                JsonValue::Array(
                    notes
                        .iter()
                        .map(|note| {
                            obj([("producerAgentId", s("earlier-seat")), ("text", s(note))])
                        })
                        .collect(),
                ),
            );
            Ok(None)
        })
        .unwrap();
    close(&mut services);
    let run_id = rig.ask_task(&worker, &task);
    let probe = rig.turn_probe(&worker, Some(&run_id), true);
    let prompt = probe["prompt"].as_str().unwrap();
    assert!(prompt.contains("dead-end evidence 5 [unverified, no source]"));
    assert!(!prompt.contains("dead-end evidence 4 [unverified, no source]"));
    assert!(prompt.contains("dead-end evidence 24 [unverified, no source]\n... 5 more"));
    let path = prompt
        .lines()
        .find_map(|line| line.split_once(" - full dead ends"))
        .expect("the pack names the complete dead ends")
        .0
        .trim();
    let mut full_notes = "Dead ends:".to_string();
    for note in &notes {
        full_notes.push_str(&format!("\n{note} [unverified, no source]"));
    }
    assert_read_matches(&probe, path, full_notes.as_bytes());
    let mut services = compose(&rig.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .update("tasks", &task, None, &mut |row| {
            row.fields.remove("deadEndsFrom");
            row.fields.remove("deadEnds");
            Ok(None)
        })
        .unwrap();
    close(&mut services);

    // If the worktree inbox is blocked, the seat can still read its mounted state.
    let ignore = worktree.join(".wefton-inbox/.gitignore");
    fs::write(&ignore, "*\n# owned by the fixture\n").unwrap();
    let fallback = rig.ask(&worker, &long_zh);
    let probe = rig.turn_probe(&worker, Some(&fallback), true);
    let prompt = probe["prompt"].as_str().unwrap();
    let path = prompt
        .split_whitespace()
        .find(|word| word.starts_with("/var/lib/wefton-state/.wefton-inbox/"))
        .expect("a blocked worktree uses the mounted state");
    assert_overflow_read(&probe, prompt, path, &long_zh, "END-OF-LONG-ZH");

    // If neither inbox is usable, the runtime receives no prompt and the leader hears why.
    let state_ignore = rig
        .data
        .join("agent-state")
        .join(&worker)
        .join("copilot/.wefton-inbox/.gitignore");
    fs::write(&state_ignore, "*\n# owned by the fixture\n").unwrap();
    let run_id = rig.ask(&worker, &long_zh);
    let settled = rig.settled_count(&worker);
    let refused = rig.call(&[
        "session",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--agent",
        &worker,
        "--write",
        "--run-id",
        &run_id,
    ]);
    assert!(
        !refused.status.success(),
        "the overflowing turn was not refused"
    );
    assert_eq!(rig.settled_count(&worker), settled);
    let mut services = compose(&rig.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let notices = store
        .list("messages", &|row| {
            row.fields.get("to") == Some(&s(&rig.leader))
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("reason") == Some(&s("turn_prompt_file_unavailable")))
        })
        .unwrap();
    assert_eq!(notices.len(), 1, "leader must receive the pre-send refusal");
    close(&mut services);
    fs::write(ignore, "*\n").unwrap();
    fs::write(state_ignore, "*\n").unwrap();
}

#[test]
fn real_iso_rootpack_reviewer_diff_shapes() {
    let rig = Rig::new("reviewer");
    let worker_spawn = rig.spawn("w1", "worker", COPILOT, "m-b", Some("work"));
    let worker = worker_spawn["agentId"].as_str().unwrap().to_owned();
    let worktree = rig.agent_worktree(&worker);

    // Seed 10 specs in worker repo so they also land in the review copy.
    fs::create_dir_all(worktree.join("specs")).unwrap();
    let mut spec_bytes = Vec::new();
    for i in 1..=10 {
        let rel = format!("specs/spec-{i}.md");
        let body = format!("# Spec {i}\n{}END-SPEC-{i}\n", "spec line.\n".repeat(160));
        fs::write(worktree.join(&rel), &body).unwrap();
        spec_bytes.push((rel, body.into_bytes()));
    }
    let brief = format!(
        "Check {}",
        spec_bytes
            .iter()
            .map(|(path, _)| path.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    );
    fs::write(worktree.join("zz-reverted.txt"), "base\n").unwrap();
    let base = commit_all(&worktree, "base with specs");

    for (index, (label, target_bytes)) in [
        ("9kb", 9 * 1024usize),
        ("60kb", 60 * 1024usize),
        ("2mb", 2 * 1024 * 1024usize),
    ]
    .into_iter()
    .enumerate()
    {
        let prior = (label == "2mb").then(|| {
            fs::write(worktree.join("zz-reverted.txt"), "ROUND-OLD-MARKER\n").unwrap();
            let prior = commit_all(&worktree, "earlier reviewed commit");
            fs::write(worktree.join("zz-reverted.txt"), "base\n").unwrap();
            prior
        });
        let mut content = String::with_capacity(target_bytes + 64);
        let line = "pub fn generated_line_for_diff_shape() -> usize { 12345 }\n";
        while content.len() < target_bytes {
            content.push_str(line);
        }
        content.push_str(&format!("// TAIL-MARKER-{label}\n"));
        fs::write(worktree.join(format!("change_{label}.rs")), &content).unwrap();
        let tip = commit_all(&worktree, &format!("change {label}"));
        // Preserve the full Git diff, including its trailing newline.
        let diff_out = std::process::Command::new("git")
            .args([
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--text",
                "--binary",
                "--no-renames",
                &base,
                &tip,
                "--",
            ])
            .current_dir(&worktree)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(diff_out.status.success());
        let mut expected_packet = diff_out.stdout;
        assert!(
            expected_packet.len() >= target_bytes,
            "diff {label} too small: {}",
            expected_packet.len()
        );
        let entries = index + 1;
        expected_packet.extend_from_slice(
            format!("\n{entries} changed entries: {entries} shown as text, 0 noted\n").as_bytes(),
        );

        let task_id = format!("task_rootpack_{label}");
        let mut services = compose(&rig.data);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        put(
            store,
            "tasks",
            &task_id,
            [
                ("projectId", s(PROJECT)),
                ("title", s(&format!("review {label}"))),
                ("description", s(&brief)),
                ("state", s("REPORTED")),
                ("assignee", s(&worker)),
                ("base", s(&base)),
                ("assignedBase", s(&base)),
                ("tip", s(&tip)),
                ("tier", s("T2")),
                ("reportRevision", u(1)),
                ("reworkRound", u(1)),
                (
                    "summary",
                    s(&format!("TASK_REPORT {task_id}: COMPLETE {label}")),
                ),
                (
                    "lastReworkFindings",
                    s(&format!(
                        "Finding: change_{label}.rs:1 | must | prior finding {label}"
                    )),
                ),
                (
                    "acceptanceCriteria",
                    JsonValue::Array(vec![s("reviewer sees every field and full diff")]),
                ),
            ],
        );
        let verdict = format!(
            "Finding: the revert must be shown\n{}ROUND-VERDICT-END",
            "舊".repeat(6000)
        );
        if let Some(prior) = &prior {
            put(
                store,
                "review-records",
                "review_rootpack_prior",
                [
                    ("verdict", s("FAIL")),
                    ("summary", s(&verdict)),
                    ("reviewedOid", s(prior)),
                ],
            );
            store
                .update("tasks", &task_id, None, &mut |row| {
                    row.fields.insert(
                        "reviewHistory".into(),
                        JsonValue::Array(vec![obj([("reviewId", s("review_rootpack_prior"))])]),
                    );
                    Ok(None)
                })
                .unwrap();
        }
        close(&mut services);

        let rev_spawn = rig.spawn(&format!("r_{label}"), "reviewer", COPILOT, "m-b", None);
        let reviewer = rev_spawn["agentId"].as_str().unwrap().to_owned();
        let assigned = rig.run(&[
            "review",
            "assign",
            &task_id,
            "--project",
            PROJECT,
            "--reviewer",
            &reviewer,
            "--override-diversity",
        ]);
        let run_id = assigned["review_request"]["runId"].as_str().unwrap();
        let probe = rig.turn_probe(&reviewer, Some(run_id), true);
        let prompt = probe["prompt"].as_str().unwrap();
        assert!(!prompt.contains("PACK_PAGE_TRUNCATED"), "{label}: {prompt}");
        assert!(
            !prompt.contains("git diff HEAD"),
            "{label}: must not cite git diff HEAD"
        );
        for expected in [
            format!("task: {task_id}"),
            format!("Worker report:\nTASK_REPORT {task_id}: COMPLETE {label}"),
            format!("diff_range: {base}..{tip}"),
            "round: 2".into(),
            "tier: T2".into(),
            "copy: /work".into(),
            "Acceptance criteria:\n- reviewer sees every field and full diff".into(),
            format!(
                "previous_verdict: Finding: change_{label}.rs:1 | must | prior finding {label}"
            ),
            "/tmp/worker-review.diff".into(),
        ] {
            assert!(
                prompt.contains(&expected),
                "{label}: missing {expected} in:\n{prompt}"
            );
        }
        assert_read_matches(&probe, "/tmp/worker-review.diff", &expected_packet);
        if let Some(prior) = &prior {
            let inbox_path = prompt
                .split_whitespace()
                .find(|word| word.starts_with("/tmp/.wefton-inbox/"))
                .expect("the longer review request uses the review scratch mount");
            assert_eq!(probe["reads"][inbox_path]["ok"], true);
            let delta = std::process::Command::new("git")
                .args([
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-color",
                    "--no-renames",
                    "--text",
                    "-U3",
                    prior,
                    &tip,
                    "--",
                ])
                .current_dir(&worktree)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(delta.status.success());
            assert!(delta.stdout.ends_with(b"-ROUND-OLD-MARKER\n+base\n"));
            assert!(!String::from_utf8_lossy(&expected_packet).contains("ROUND-OLD-MARKER"));
            assert_read_matches(&probe, "/tmp/round-review.diff", &delta.stdout);
            assert_read_matches(
                &probe,
                "/tmp/prior-verdicts.txt",
                format!("Round 1 (FAIL):\n{verdict}\n\n").as_bytes(),
            );
        }
        for (rel, body) in &spec_bytes {
            assert_read_matches(&probe, rel, body);
        }
        // Clean up task for next shape.
        let mut services = compose(&rig.data);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        let _ = store.update("tasks", &task_id, None, &mut |row| {
            row.fields.insert("state".into(), s("DONE"));
            Ok(Some(row.clone()))
        });
        close(&mut services);
    }
}

#[test]
fn real_iso_rootpack_dispatcher_and_shared_seats() {
    let rig = Rig::new("roles");
    let short = "Route or inspect this short task.";
    let zh6000: String = "中文跨角色測試段落".chars().cycle().take(6000).collect();
    let long_zh = format!("{}END-ROLE-OVERFLOW", "跨角色長文字內容".repeat(1200));

    // 1. Dispatcher: only sees its own dispatch-pack folder at /work
    let d_spawn = rig.spawn("d1", "dispatcher", COPILOT, "m-b", Some(short));
    let dispatcher = d_spawn["agentId"].as_str().unwrap().to_owned();
    let d_run = d_spawn["runId"].as_str().unwrap().to_owned();
    let p_d_short = rig.turn_probe(&dispatcher, Some(&d_run), false);
    assert_eq!(
        p_d_short["has_host"], false,
        "dispatcher must have no /host"
    );
    assert!(p_d_short["prompt"].as_str().unwrap().contains(short));
    assert_eq!(p_d_short["dispatch_files"]["pack.md"]["ok"], true);
    assert_eq!(p_d_short["dispatch_files"]["brief.md"]["ok"], true);

    let d_run_zh = rig.ask(&dispatcher, &zh6000);
    let p_d_zh = rig.turn_probe(&dispatcher, Some(&d_run_zh), false);
    assert!(p_d_zh["prompt"].as_str().unwrap().contains(&zh6000));

    let d_run_long = rig.ask(&dispatcher, &long_zh);
    let p_d_long = rig.turn_probe(&dispatcher, Some(&d_run_long), false);
    let d_prompt = p_d_long["prompt"].as_str().unwrap();
    assert!(
        d_prompt.contains("brief.md"),
        "long dispatcher prompt must point to brief.md: {d_prompt}"
    );
    assert!(
        !d_prompt.contains("END-ROLE-OVERFLOW"),
        "long dispatcher brief must spill to brief.md: {d_prompt}"
    );
    assert!(
        !d_prompt.contains(".wefton-inbox/"),
        "long dispatcher prompt must not duplicate brief in .wefton-inbox/: {d_prompt}"
    );
    assert_eq!(
        p_d_long["dispatch_files"]["brief.md"]["ok"], true,
        "dispatcher brief.md must exist for long brief"
    );
    assert!(
        p_d_long["dispatch_files"]["brief.md"]["bytes"]
            .as_u64()
            .unwrap_or(0)
            >= long_zh.len() as u64,
        "dispatcher brief.md must hold full long brief bytes"
    );
    assert!(
        p_d_long["dispatch_files"]["brief.md"]["sha256"]
            .as_str()
            .is_some_and(|s| s.len() == 64),
        "dispatcher brief.md must carry a sha256 digest"
    );

    // 2. Researcher: shared read-only repo untouched; overflow in /var/lib/wefton-state/.wefton-inbox/
    let r_spawn = rig.spawn("rs1", "researcher", COPILOT, "m-b", Some(short));
    let researcher = r_spawn["agentId"].as_str().unwrap().to_owned();
    let r_run = r_spawn["runId"].as_str().unwrap().to_owned();
    let p_r_short = rig.turn_probe(&researcher, Some(&r_run), false);
    assert!(p_r_short["prompt"].as_str().unwrap().contains(short));

    let r_run_zh = rig.ask(&researcher, &zh6000);
    let p_r_zh = rig.turn_probe(&researcher, Some(&r_run_zh), false);
    assert!(p_r_zh["prompt"].as_str().unwrap().contains(&zh6000));

    let r_run_long = rig.ask(&researcher, &long_zh);
    let p_r_long = rig.turn_probe(&researcher, Some(&r_run_long), false);
    let r_prompt = p_r_long["prompt"].as_str().unwrap();
    let r_overflow = r_prompt
        .split_whitespace()
        .find(|w| w.starts_with("/var/lib/wefton-state/.wefton-inbox/"))
        .expect("researcher overflow path")
        .trim_end_matches(&['.', ',', ';', ')'][..]);
    assert_overflow_read(
        &p_r_long,
        r_prompt,
        r_overflow,
        &long_zh,
        "END-ROLE-OVERFLOW",
    );
    assert!(
        !rig.repo.join(".wefton-inbox").exists(),
        "researcher must never write .wefton-inbox into user repo"
    );

    // 3. Dispatcher on meta.muse (exercises one-shot --prompt-file runtime inside bwrap;
    //    shared-seat guest inbox for meta.muse is unit-tested in
    //    prompt_file.rs because space_budget.rs:102-128 omits "integrator"):
    //    no /host, overflow in .wefton-inbox/ matching brief.md, user repo untouched.
    let i_spawn = rig.spawn("d_muse", "dispatcher", MUSE, "muse-spark-1.3", Some(short));
    let muse_seat = i_spawn["agentId"].as_str().unwrap().to_owned();
    let i_run = i_spawn["runId"].as_str().unwrap().to_owned();
    let p_i_short = rig.turn_probe(&muse_seat, Some(&i_run), false);
    assert_eq!(
        p_i_short["has_host"], false,
        "muse dispatcher must have no /host"
    );
    assert!(p_i_short["prompt"].as_str().unwrap().contains(short));

    let i_run_zh = rig.ask(&muse_seat, &zh6000);
    let p_i_zh = rig.turn_probe(&muse_seat, Some(&i_run_zh), false);
    assert!(p_i_zh["prompt"].as_str().unwrap().contains(&zh6000));

    let i_run_long = rig.ask(&muse_seat, &long_zh);
    let p_i_long = rig.turn_probe(&muse_seat, Some(&i_run_long), false);
    let i_prompt = p_i_long["prompt"].as_str().unwrap();
    assert!(
        i_prompt.contains("brief.md"),
        "muse long dispatcher prompt must point to brief.md: {i_prompt}"
    );
    assert!(
        !i_prompt.contains("END-ROLE-OVERFLOW"),
        "muse long dispatcher brief must spill to brief.md: {i_prompt}"
    );
    assert!(
        !i_prompt.contains(".wefton-inbox/"),
        "muse long dispatcher prompt must not duplicate brief in .wefton-inbox/: {i_prompt}"
    );
    assert_eq!(
        p_i_long["dispatch_files"]["brief.md"]["ok"], true,
        "muse dispatcher brief.md must exist for long brief"
    );
    assert!(
        p_i_long["dispatch_files"]["brief.md"]["bytes"]
            .as_u64()
            .unwrap_or(0)
            >= long_zh.len() as u64,
        "muse dispatcher brief.md must hold full long brief bytes"
    );
    assert!(
        p_i_long["dispatch_files"]["brief.md"]["sha256"]
            .as_str()
            .is_some_and(|s| s.len() == 64),
        "muse dispatcher brief.md must carry a sha256 digest"
    );
    assert!(
        !rig.repo.join(".wefton-inbox").exists(),
        "muse dispatcher must never write .wefton-inbox into user repo"
    );
}
