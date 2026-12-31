//! Helpers for the six-vendor end-to-end table test.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;
use wefton_contracts::runtime_list::document::{
    CliBlock, EvidenceKind, FileEntry, HelperEntry, PlatformRow, VersionRow,
};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;

const STANDIN: &str = include_str!("../fixtures/onevendor2_standin.py");
const MUSE_CAPTURE: &str =
    include_str!("../../../../transports/tests/it/fixtures/rt24/muse_tool_turn_capture.jsonl");
/// RFC 8032 section 7.1, test 1: the secret of the debug-only test key `sr-rp-05-fixture`.
const LIST_SEED: [u8; 32] = [
    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4,
    0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
];

pub(super) struct VendorRow {
    pub(super) label: &'static str,
    pub(super) runtime: &'static str,
    pub(super) cli: &'static str,
    pub(super) protocol: &'static str,
    pub(super) version: &'static str,
    pub(super) worker_model: &'static str,
    pub(super) reviewer_model: &'static str,
    pub(super) efforts: &'static [&'static str],
    pub(super) effort_flag: Option<&'static str>,
    pub(super) login_rel: Option<&'static str>,
    pub(super) login_body: &'static str,
    pub(super) evidence_kind: EvidenceKind,
    pub(super) manifest_url: Option<&'static str>,
    /// Roles absent on Linux in `assets/runtimes/roles/*.json` and what takes their place.
    pub(super) role_substitutes: &'static [(&'static str, &'static str)],
}

pub(super) struct StubServer {
    pub(super) url: String,
    pub(super) hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl StubServer {
    pub(super) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let (hits, stop) = (Arc::clone(&hits), Arc::clone(&stop));
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                            let mut buf = [0u8; 4096];
                            let _ = stream.read(&mut buf);
                            hits.fetch_add(1, Ordering::SeqCst);
                            let body = r#"{"id":"cmpl-1","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes());
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            url: format!("http://{addr}/v1/"),
            hits,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for StubServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub(super) struct Env {
    pub(super) _folders: [wefton_testkit::ForceTempDir; 3],
    pub(super) data: PathBuf,
    pub(super) home: PathBuf,
    pub(super) repo: PathBuf,
    pub(super) list_path: PathBuf,
    pub(super) project: String,
    pub(super) lead_id: String,
    pub(super) has_keys: bool,
}

impl Drop for Env {
    fn drop(&mut self) {
        if !self.project.is_empty() && !self.lead_id.is_empty() {
            let actor = format!("agent:{}", self.lead_id);
            let _ = self.cmd(&[
                "runner",
                "stop",
                "--project",
                &self.project,
                "--actor",
                &actor,
            ]);
        }
        if self.has_keys {
            crate::harness::keyring_guard::TestKeys::all_end(&self.data);
        }
    }
}

impl Env {
    pub(super) fn cmd(&self, args: &[&str]) -> (bool, String, String) {
        self.cmd_with_stdin(args, None)
    }

    // The same command under another language, and with
    // extra environment (the guide's WEFTON_ACTOR/WEFTON_PROJECT tip).
    pub(super) fn cmd_lang(&self, lang: &str, args: &[&str]) -> (bool, String, String) {
        self.cmd_full(args, None, lang, &[])
    }

    pub(super) fn cmd_extra(
        &self,
        lang: &str,
        args: &[&str],
        extra: &[(&str, &str)],
    ) -> (bool, String, String) {
        self.cmd_full(args, None, lang, extra)
    }

    pub(super) fn ok_lang(&self, label: &str, lang: &str, args: &[&str]) -> String {
        let (ok, out, err) = self.cmd_lang(lang, args);
        assert!(ok, "[{label}] {args:?} failed:\nstdout={out}\nstderr={err}");
        out
    }

    // The same walk under three actor shapes. `actor`
    // replaces the `agent:lead` word wherever the walk typed it; `bound`
    // runs the child as that seat (WEFTON_AGENT_ID), the guide's bound
    // leader, instead of an unbound person.
    pub(super) fn cmd_mode(
        &self,
        lang: &str,
        actor: &str,
        bound: Option<&str>,
        args: &[&str],
    ) -> (bool, String, String) {
        let patched: Vec<&str> = args
            .iter()
            .map(|word| if *word == "agent:lead" { actor } else { word })
            .collect();
        match bound {
            Some(id) => self.cmd_extra(lang, &patched, &[("WEFTON_AGENT_ID", id)]),
            None => self.cmd_lang(lang, &patched),
        }
    }

    pub(super) fn ok_mode(
        &self,
        label: &str,
        lang: &str,
        actor: &str,
        bound: Option<&str>,
        args: &[&str],
    ) -> String {
        let (ok, out, err) = self.cmd_mode(lang, actor, bound, args);
        assert!(ok, "[{label}] {args:?} failed:\nstdout={out}\nstderr={err}");
        out
    }

    pub(super) fn cmd_with_stdin(
        &self,
        args: &[&str],
        stdin_data: Option<&str>,
    ) -> (bool, String, String) {
        self.cmd_full(args, stdin_data, "en", &[])
    }

    fn cmd_full(
        &self,
        args: &[&str],
        stdin_data: Option<&str>,
        lang: &str,
        extra: &[(&str, &str)],
    ) -> (bool, String, String) {
        use crate::harness::ext::{command_output, wait_for_command};
        let stdout = tempfile::tempfile_in(&self.data).unwrap();
        let stderr = tempfile::tempfile_in(&self.data).unwrap();
        let mut command = wefton_testkit::command_from("/bin/sh");
        command.args([
            "-c",
            "umask 0002\nexec \"$0\" \"$@\"",
            env!("CARGO_BIN_EXE_wefton"),
        ]);
        command
            .args(args)
            .arg("--data-dir")
            .arg(&self.data)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home)
            .env("WEFTON_LANG", lang)
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
            .env("WEFTON_TEST_RUNTIME_LIST_EMBEDDED", &self.list_path);
        for (key, value) in extra {
            command.env(key, value);
        }
        command
            .current_dir(&self.repo)
            .stdin(if stdin_data.is_some() {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::null()
            })
            .stdout(stdout.try_clone().unwrap())
            .stderr(stderr.try_clone().unwrap());
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
        let mut child = command.spawn().unwrap();
        if let Some(input) = stdin_data {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
        }
        let (status, timed_out) = wait_for_command(child, Duration::from_secs(180));
        assert!(!timed_out, "vendor command timed out");
        let out = String::from_utf8(command_output(stdout, 8 << 20)).unwrap();
        let err = String::from_utf8(command_output(stderr, 8 << 20)).unwrap();
        (status.success(), out, err)
    }

    pub(super) fn ok(&self, label: &str, args: &[&str]) -> String {
        let (ok, out, err) = self.cmd(args);
        assert!(ok, "[{label}] {args:?} failed:\nstdout={out}\nstderr={err}");
        out
    }

    pub(super) fn compose(&self) -> wefton_cli::compose::ServiceSet {
        let ctx = wefton_feature_ports::commands::GlobalContext {
            data_dir: self.data.clone(),
            data_source: "test".into(),
            project: (!self.project.is_empty()).then(|| self.project.clone()),
            actor: Some("human:test".into()),
            json_output: true,
            platform: "linux".into(),
        };
        wefton_cli::compose::compose(&wefton::n01_service_factories(), &ctx, None)
            .unwrap_or_else(|e| panic!("compose failed: {:?}", e.cause))
    }

    pub(super) fn close_set(set: &mut wefton_cli::compose::ServiceSet) {
        wefton_cli::compose::close_service_set(
            set,
            &wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "r2-close".into(),
                phase: "close".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        )
        .unwrap();
    }

    /// The worker-report wait's progress in one read: the task's state
    /// and clock, plus the runs and messages the turn leaves behind. A
    /// loaded turn that advances without touching the task row still
    /// counts as movement; only a run with no new event at all stalls.
    pub(super) fn report_snapshot(
        &self,
        task: &str,
    ) -> (Option<String>, Option<String>, usize, usize) {
        let mut set = self.compose();
        let store = set
            .state_inputs()
            .unwrap()
            .state
            .project_store(&self.project)
            .unwrap();
        let row = store.get("tasks", task).unwrap();
        let runs = store.list("runs", &|_| true).unwrap_or_default().len();
        let messages = store.list("messages", &|_| true).unwrap_or_default().len();
        let shot = row.map(|row| {
            let text = |field: &str| match row.fields.get(field) {
                Some(JsonValue::String(s)) => Some(s.clone()),
                _ => None,
            };
            (text("state"), text("updatedAt"), runs, messages)
        });
        Self::close_set(&mut set);
        shot.unwrap_or((None, None, runs, messages))
    }

    /// The verdict wait's progress in one read: passed yet, how many
    /// review records exist, and the task's clock.
    pub(super) fn verdict_snapshot(&self, task: &str) -> (bool, usize, Option<String>) {
        let mut set = self.compose();
        let store = set
            .state_inputs()
            .unwrap()
            .state
            .project_store(&self.project)
            .unwrap();
        let row = store.get("tasks", task).unwrap();
        let tip = row.as_ref().and_then(|row| {
            match row
                .fields
                .get("headCommit")
                .or_else(|| row.fields.get("reportedTip"))
            {
                Some(JsonValue::String(s)) => Some(s.clone()),
                _ => None,
            }
        });
        let updated = row
            .as_ref()
            .and_then(|row| match row.fields.get("updatedAt") {
                Some(JsonValue::String(s)) => Some(s.clone()),
                _ => None,
            });
        let records = store.list("review-records", &|_| true).unwrap();
        let pass = records.iter().any(|row| {
            let is_pass =
                matches!(row.fields.get("verdict"), Some(JsonValue::String(v)) if v == "PASS");
            let oid_ok = match (tip.as_deref(), row.fields.get("reviewedOid")) {
                (Some(t), Some(JsonValue::String(r))) => t == r,
                _ => true,
            };
            is_pass && oid_ok
        });
        let shot = (pass, records.len(), updated);
        Self::close_set(&mut set);
        shot
    }

    /// Wait for `poll` to report done, extending the deadline while
    /// progress shows: three minutes without any change fail fast
    /// when the run is truly stuck, while a loaded but advancing
    /// machine gets up to twenty minutes. The token names what counts
    /// as movement; the last movements print when the wait fails.
    pub(super) fn wait_until(
        &self,
        label: &str,
        what: &str,
        mut poll: impl FnMut() -> (bool, String),
    ) {
        use std::time::Instant;
        let start = Instant::now();
        let mut last_change = Instant::now();
        let mut last_token = String::new();
        let mut trail: Vec<String> = Vec::new();
        loop {
            let (done, token) = poll();
            if done {
                return;
            }
            if token != last_token {
                if !last_token.is_empty() {
                    trail.push(format!("+{:?} {last_token}", last_change.elapsed()));
                    if trail.len() > 8 {
                        trail.remove(0);
                    }
                }
                last_token = token;
                last_change = Instant::now();
            }
            assert!(
                last_change.elapsed() < Duration::from_secs(180),
                "[{label}] {what} stalled 3 minutes without progress (last movements:\n{}\n):\n{}",
                trail.join("\n"),
                self.picture()
            );
            assert!(
                start.elapsed() < Duration::from_secs(1200),
                "[{label}] {what} still not done after 20 minutes (last movements:\n{}\n):\n{}",
                trail.join("\n"),
                self.picture()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    pub(super) fn picture(&self) -> String {
        if self.project.is_empty() {
            return String::new();
        }
        let mut set = self.compose();
        let store = set
            .state_inputs()
            .unwrap()
            .state
            .project_store(&self.project)
            .unwrap();
        let mut out = String::from("\n--- picture\n");
        for coll in [
            "tasks",
            "runs",
            "messages",
            "review-records",
            "leader-inbox",
        ] {
            let rows = store.list(coll, &|_| true).unwrap_or_default();
            out.push_str(&format!("== {coll} ({})\n", rows.len()));
            for row in rows.iter().rev().take(6) {
                let line = format!("{} {:?}", row.id, row.fields);
                out.extend(line.chars().take(2000));
                out.push('\n');
            }
        }
        Self::close_set(&mut set);
        out
    }
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    wefton_foundation::sha256_hex::sha256_hex(bytes)
}

pub(super) fn git_cmd(dir: &Path, args: &[&str]) -> String {
    let out = wefton_testkit::git::command()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

pub(super) fn build_standin_bytes(cli: &str) -> Vec<u8> {
    build_standin_from(cli, STANDIN)
}

pub(super) fn build_standin_from(cli: &str, source: &str) -> Vec<u8> {
    let frames: Vec<&str> = MUSE_CAPTURE
        .lines()
        .filter(|line| line.starts_with('{'))
        .collect();
    macro_rules! codex_schema {
        ($file:literal) => {
            (
                $file,
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../transports/tests/it/fixtures/codex-schema/0.171.0/",
                    $file
                )),
            )
        };
    }
    let schemas: std::collections::BTreeMap<&str, &str> = [
        codex_schema!("v1/InitializeParams.json"),
        codex_schema!("v1/InitializeResponse.json"),
        codex_schema!("v2/ThreadStartParams.json"),
        codex_schema!("v2/ThreadStartResponse.json"),
        codex_schema!("v2/ThreadResumeParams.json"),
        codex_schema!("v2/ThreadResumeResponse.json"),
        codex_schema!("v2/TurnStartParams.json"),
        codex_schema!("v2/TurnStartResponse.json"),
        codex_schema!("v2/TurnInterruptParams.json"),
        codex_schema!("v2/TurnStartedNotification.json"),
        codex_schema!("v2/TurnCompletedNotification.json"),
        codex_schema!("v2/ItemCompletedNotification.json"),
        codex_schema!("v2/AgentMessageDeltaNotification.json"),
    ]
    .into_iter()
    .collect();
    let schemas_json = serde_json::to_string(&schemas).unwrap();
    // Use base64 so embedded quotes/backslashes cannot break Python string parsing.
    use base64::Engine as _;
    let schemas_b64 = base64::engine::general_purpose::STANDARD.encode(schemas_json.as_bytes());
    source
        .replace(
            "MUSE_FRAMES = []",
            &format!(
                "MUSE_FRAMES = [json.loads(l) for l in r\"\"\"\n{}\n\"\"\".split(\"\\n\") if l]",
                frames.join("\n")
            ),
        )
        .replace(
            "CODEX_SCHEMAS = {}",
            &format!(
                "CODEX_SCHEMAS = json.loads(__import__('base64').b64decode('{schemas_b64}').decode('utf-8'))"
            ),
        )
        .replace(
            "VENDOR_OVERRIDE = None",
            &format!("VENDOR_OVERRIDE = \"{cli}\""),
        )
        .into_bytes()
}

pub(super) fn signed_list_for(
    row: &VendorRow,
    bin_sha: &str,
    relpath: String,
    helpers: Vec<HelperEntry>,
) -> Vec<u8> {
    use base64::Engine as _;
    let mut doc = crate::harness::time_fmt::list_for_signing();
    doc.sequence += 100;
    let evidence_kind = doc
        .block(row.runtime)
        .map_or(row.evidence_kind, |block| block.vendor_evidence_kind);
    let is_npm = evidence_kind == EvidenceKind::NpmRegistrySignature;
    let needs_sri = matches!(
        evidence_kind,
        EvidenceKind::HttpsArchiveSha512 | EvidenceKind::HttpsBinarySha512
    );
    let platform = PlatformRow {
        download: None,
        os: "linux".into(),
        arch: std::env::consts::ARCH.into(),
        npm_platform_version: is_npm.then(|| format!("{}-linux-x64", row.version)),
        // This test admits the local stand-in. There is no archive to fetch,
        // but these evidence kinds require an SRI field in the signed row.
        archive_sri: needs_sri.then(|| {
            format!(
                "sha512-{}",
                base64::engine::general_purpose::STANDARD.encode([0_u8; 64])
            )
        }),
        package_root: is_npm.then(|| {
            if row.runtime == "openai.codex" {
                "package/vendor/x86_64-unknown-linux-musl".into()
            } else {
                "package".into()
            }
        }),
        manifest_sha256: row.manifest_url.map(|_| bin_sha.to_owned()),
        manifest_url: row.manifest_url.map(str::to_owned),
        executable: FileEntry {
            relpath,
            sha256: bin_sha.to_owned(),
        },
        helpers,
        egress_hosts: Vec::new(),
        fallback_models: None,
        replaces: None,
    };
    let version = VersionRow {
        version: row.version.into(),
        admission: "signed".into(),
        platforms: vec![platform],
    };
    if let Some(block) = doc.clis.iter_mut().find(|b| b.runtime_id == row.runtime) {
        block.protocol_id = row.protocol.into();
        block
            .versions
            .retain(|published| published.version != row.version);
        block.versions.push(version);
    } else {
        doc.clis.push(CliBlock {
            runtime_id: row.runtime.into(),
            protocol_id: row.protocol.into(),
            min_version: row.version.into(),
            vendor_evidence_kind: row.evidence_kind,
            npm_package: (row.evidence_kind == EvidenceKind::NpmRegistrySignature)
                .then(|| "@openai/codex".into()),
            versions: vec![version],
        });
    }
    let payload = wefton_contracts::runtime_list::document::render_document(&doc);
    wefton_contracts::runtime_list::document::parse_document(&payload)
        .unwrap_or_else(|error| panic!("{} fixture list: {error}", row.runtime));
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&LIST_SEED).unwrap();
    let enc = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    serde_json::to_vec(&json!({
        "key_id": "sr-rp-05-fixture",
        "payload": enc(&payload),
        "signature": enc(signer.sign(&payload).as_ref()),
    }))
    .unwrap()
}

pub(super) fn id_in(text: &str, prefix: &str) -> String {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .find(|tok| tok.starts_with(prefix) && tok.len() == prefix.len() + 32)
        .unwrap_or_else(|| panic!("no {prefix}<32hex> in:\n{text}"))
        .to_owned()
}

pub(super) fn extract_cmd(text: &str, prefix: &str) -> String {
    let start = text
        .find(prefix)
        .unwrap_or_else(|| panic!("no `{prefix}` in:\n{text}"));
    let tail = &text[start..];
    let end = [tail.find(" / "), tail.find([',', '`', '\n', ';', '(', ')'])]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(tail.len());
    tail[..end].trim().trim_end_matches('.').to_owned()
}

pub(super) fn paste(env: &Env, label: &str, cmd: &str) -> String {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    assert_eq!(parts.first().copied(), Some("wefton"), "{cmd}");
    env.ok(label, &parts[1..])
}

pub(super) fn paste_lang(env: &Env, label: &str, lang: &str, cmd: &str) -> String {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    assert_eq!(parts.first().copied(), Some("wefton"), "{cmd}");
    env.ok_lang(label, lang, &parts[1..])
}

pub(super) fn paste_mode(
    env: &Env,
    label: &str,
    lang: &str,
    actor: &str,
    bound: Option<&str>,
    cmd: &str,
) -> String {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    assert_eq!(parts.first().copied(), Some("wefton"), "{cmd}");
    env.ok_mode(label, lang, actor, bound, &parts[1..])
}

/// Paste a printed promote command; a lost leader lease is renewed
/// once and the promote pasted again, like the walk's own retry.
pub(super) fn promote_with_renew(
    env: &Env,
    label: &str,
    lang: &str,
    actor: &str,
    bound: Option<&str>,
    promote_cmd: &str,
) {
    let parts: Vec<&str> = promote_cmd.split_whitespace().collect();
    assert_eq!(parts.first().copied(), Some("wefton"), "{promote_cmd}");
    let (prom_ok, prom_out, prom_err) = env.cmd_mode(lang, actor, bound, &parts[1..]);
    if !prom_ok && prom_err.contains("wefton leader acquire") {
        let renew = extract_cmd(&prom_err, "wefton leader acquire");
        paste_mode(env, label, lang, actor, bound, &renew);
        paste_mode(env, label, lang, actor, bound, promote_cmd);
    } else {
        assert!(
            prom_ok,
            "[{label}] {promote_cmd} failed:\nstdout={prom_out}\nstderr={prom_err}"
        );
    }
}

/// The audit holds the true id. After a walk that
/// typed seat names, every `agent:` actor attribution — the audit
/// event, its data `actor` fields, spawn claims, the seat rows'
/// `spawnedByAgentId`, message senders and task reporters — names an
/// `agent_<32hex>` id, never one of the walked seat `names`.
pub(super) fn assert_audit_holds_ids(env: &Env, label: &str, names: &[&str]) {
    fn is_id(id: &str) -> bool {
        id.len() == 38
            && id.starts_with("agent_")
            && id.bytes().skip(6).all(|b| b.is_ascii_hexdigit())
    }
    fn actor_ids(value: &JsonValue, found: &mut Vec<String>) {
        match value {
            JsonValue::Object(fields) => {
                for (key, child) in fields {
                    if key == "actor"
                        && let JsonValue::String(actor) = child
                        && let Some(id) = actor.strip_prefix("agent:")
                    {
                        found.push(id.to_owned());
                    }
                    actor_ids(child, found);
                }
            }
            JsonValue::Array(items) => {
                for item in items {
                    actor_ids(item, found);
                }
            }
            _ => {}
        }
    }
    let mut set = env.compose();
    let state = set.state_inputs().unwrap().state.clone();
    let events = state.audit().read_since(0, &mut |_| {}).unwrap();
    assert!(!events.is_empty(), "[{label}] the walk wrote no audit");
    for event in &events {
        if let Some(id) = event.actor.strip_prefix("agent:") {
            assert!(
                is_id(id),
                "[{label}] audit {} names {} instead of the id",
                event.action,
                event.actor
            );
        }
        let mut attributed = Vec::new();
        actor_ids(&event.data, &mut attributed);
        for id in attributed {
            assert!(
                is_id(&id),
                "[{label}] audit {} data names agent:{id} instead of the id",
                event.action
            );
        }
    }
    let store = state.project_store(&env.project).unwrap();
    for row in store.list("spawn-claims", &|_| true).unwrap() {
        if let Some(JsonValue::String(actor)) = row.fields.get("actor")
            && let Some(id) = actor.strip_prefix("agent:")
        {
            assert!(
                is_id(id),
                "[{label}] spawn claim {} names {actor} instead of the id",
                row.id
            );
        }
    }
    for row in store.list("agents", &|_| true).unwrap() {
        if let Some(JsonValue::String(by)) = row.fields.get("spawnedByAgentId") {
            assert!(
                !names.contains(&by.as_str()),
                "[{label}] seat {} spawned by the name {by}",
                row.id
            );
        }
    }
    for row in store.list("messages", &|_| true).unwrap() {
        for key in ["from", "to"] {
            if let Some(JsonValue::String(end)) = row.fields.get(key) {
                assert!(
                    !names.contains(&end.as_str()),
                    "[{label}] message {} {key} names the seat {end}",
                    row.id
                );
            }
        }
    }
    for row in store.list("tasks", &|_| true).unwrap() {
        for key in ["assignee", "reportedBy"] {
            if let Some(JsonValue::String(who)) = row.fields.get(key) {
                assert!(
                    !names.contains(&who.as_str()),
                    "[{label}] task {} {key} names the seat {who}",
                    row.id
                );
            }
        }
    }
    Env::close_set(&mut set);
}

pub(super) fn seed_two_models(env: &Env, row: &VendorRow) {
    let mut set = env.compose();
    let store = set.state_inputs().unwrap().state.store();
    let s = |v: &str| JsonValue::String(v.into());
    let entry = |model: &str| {
        JsonValue::Object(
            [
                ("cli".into(), s(row.runtime)),
                ("model".into(), s(model)),
                ("cliId".into(), s(model)),
                (
                    "efforts".into(),
                    JsonValue::Array(row.efforts.iter().map(|e| s(e)).collect()),
                ),
            ]
            .into(),
        )
    };
    let catalog = JsonValue::Array(vec![entry(row.worker_model), entry(row.reviewer_model)]);
    if store.get("model-policy", "policy").unwrap().is_some() {
        store
            .update("model-policy", "policy", None, &mut |rec| {
                rec.fields.insert("catalog".into(), catalog.clone());
                Ok(Some(rec.clone()))
            })
            .unwrap();
    } else {
        store
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: [("catalog".into(), catalog)].into(),
                },
            )
            .unwrap();
    }
    Env::close_set(&mut set);
}
