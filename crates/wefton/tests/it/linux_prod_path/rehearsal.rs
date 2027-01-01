//! The rehearsal of a real run: the commands a leader agent types, the runner
//! they start, real sandboxes and seats. Only the two vendor programs are
//! stand-ins (`rehearsal_vendor.py`), launched and spoken to as the real ones.
//!
//! What a stand-in is let through here that a real program would not be: the
//! admission record is written by the test with a made-up vendor signature,
//! the registry and the model list are written by the test, and the sign-in
//! files are empty. Muse is admitted only by a signed list row, so the list is
//! signed with the published test key that debug builds trust on request.

use super::*;
use std::time::{Duration, Instant};

#[path = "copy_sweep.rs"]
mod copy_sweep;
#[path = "decisions.rs"]
mod decisions;
#[path = "masktwo.rs"]
mod masktwo;
#[path = "partsfit.rs"]
mod partsfit;
#[path = "quotahold.rs"]
mod quotahold;
#[path = "review_waits.rs"]
mod review_waits;
#[path = "secondturn.rs"]
mod secondturn;
#[path = "verifyfixa.rs"]
mod verifyfixa;

const VENDOR: &str = include_str!("rehearsal_vendor.py");
const MUSE_CAPTURE: &str =
    include_str!("../../../../transports/tests/it/fixtures/rt24/muse_tool_turn_capture.jsonl");
const MUSE: &str = "meta.muse";
/// A seat branch names its project by this many characters of the id.
const SEAT_BRANCH_PROJECT: usize = 16;
const MUSE_MODEL: &str = "muse-spark-1.3";
const MUSE_VERSION: &str = "1.4.29";
/// RFC 8032 section 7.1, test 1: the secret of the debug-only test key.
const LIST_SEED: [u8; 32] = [
    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4,
    0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
];

struct Run {
    /// The data folder, the person's home and their repository, each apart.
    _folders: [wefton_testkit::ForceTempDir; 3],
    home: PathBuf,
    root: PathBuf,
    sample: PathBuf,
    lead: String,
    command_timeout: Option<Duration>,
}

impl Drop for Run {
    fn drop(&mut self) {
        let actor = format!("agent:{}", self.lead);
        if !std::thread::panicking()
            && let Some(runner) = self.runner_pid()
        {
            wefton_testkit::runner_guard::assert_children_collected(runner);
        }
        // This flow auto-starts its runner: stop it through the product
        // and await every process that still holds the data folder before
        // the folders go, or the daemon's last writes recreate the folder
        // after its test had ended.
        let left = wefton_testkit::quiesce_data_dir(
            std::path::Path::new(env!("CARGO_BIN_EXE_wefton")),
            &self.root,
            &[(PROJECT.to_owned(), actor)],
            Duration::from_secs(60),
        );
        if !left.is_empty() {
            let message = format!(
                "TESTLEFT-LEFTOVER rehearsal: {} holder(s) of {} survived the stop: {}",
                left.len(),
                self.root.display(),
                left.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            );
            if std::thread::panicking() {
                eprintln!("{message}");
            } else {
                panic!("{message}");
            }
        }
    }
}

fn live_daemon_rounds(line: &str) -> Option<(u32, u64)> {
    let (_, payload) = line.split_once(": ")?;
    let daemon: serde_json::Value = serde_json::from_str(payload).ok()?;
    if daemon["alive"] != true {
        return None;
    }
    Some((
        u32::try_from(daemon["pid"].as_u64()?).ok()?,
        daemon["rounds_done"].as_u64()?,
    ))
}

#[test]
fn dead_daemon_cannot_satisfy_a_round_wait() {
    let line = r#"Daemon / 常駐程序: {"pid":42,"rounds_done":6,"status":"died","alive":false}"#;
    assert_eq!(live_daemon_rounds(line), None);
    assert_eq!(
        live_daemon_rounds(&line.replace("false", "true").replace("died", "running")),
        Some((42, 6))
    );
}

impl Run {
    /// The runner that holds this project now, if one does.
    fn runner_pid(&self) -> Option<u32> {
        let mut services = compose(&self.root);
        let row = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .ok()
            .and_then(|store| store.get("runner-control", PROJECT).ok().flatten());
        close(&mut services);
        match row?.fields.get("holder_pid") {
            Some(JsonValue::Number(JsonNumber::Unsigned(pid))) => u32::try_from(*pid).ok(),
            _ => None,
        }
    }

    /// One command of the installed program. Its output goes to files, so a
    /// runner it leaves behind holds no pipe of this test.
    fn command(&self, words: &[&str]) -> (bool, String) {
        self.command_with(words, |_| {})
    }

    fn command_with(
        &self,
        words: &[&str],
        configure: impl FnOnce(&mut std::process::Command),
    ) -> (bool, String) {
        use crate::harness::ext::{command_output, wait_for_command};

        let out = tempfile::tempfile_in(&self.root).unwrap();
        let mut spawned = if self.command_timeout.is_some() {
            // Apply the test umask to the child after the test pin.
            let mut command = wefton_testkit::command_from("/bin/sh");
            command.args([
                "-c",
                "umask 0002\nexec \"$0\" \"$@\"",
                env!("CARGO_BIN_EXE_wefton"),
            ]);
            command
        } else {
            wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        };
        spawned
            .args(words)
            .arg("--data-dir")
            .arg(&self.root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home)
            .env("WEFTON_LANG", "en")
            // This flow needs the auto-started background runner: its
            // explicit `runner start --daemon` runs in the foreground,
            // so without auto-start it never returns.
            .env("WEFTON_RUNNER_AUTO_START", "1")
            .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
            .env(
                "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
                self.root.join("list.json"),
            )
            .current_dir(&self.sample)
            .stdin(std::process::Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out.try_clone().unwrap());
        wefton_testkit::test_lang::pin_child_lang_after_clear(&mut spawned);
        configure(&mut spawned);
        let timeout = self.command_timeout.unwrap_or(Duration::from_secs(240));
        let (status, timed_out) = wait_for_command(spawned.spawn().unwrap(), timeout);
        if timed_out {
            if std::thread::panicking() {
                return (false, format!("timed out running {words:?}"));
            }
            panic!("timed out running {words:?}");
        }
        let limit = if self.command_timeout.is_some() {
            256 * 1024
        } else {
            8 << 20
        };
        let bytes = command_output(out, limit);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (status.success(), text)
    }

    fn typed(&self, words: &[&str]) -> String {
        let (ok, out) = self.command(words);
        assert!(ok, "{words:?}: {out}{}", self.picture());
        out
    }

    fn rows(&self, collection: &str) -> Vec<String> {
        let mut services = compose(&self.root);
        let rows = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap()
            .list(collection, &|_| true)
            .unwrap()
            .iter()
            .map(|row| format!("{} {:?}", row.id, row.fields))
            .collect();
        close(&mut services);
        rows
    }

    fn task(&self, id: &str) -> Option<wefton_state_ports::store::StoredRecord> {
        let mut services = compose(&self.root);
        let row = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap()
            .get("tasks", id)
            .unwrap();
        close(&mut services);
        row
    }

    fn field(&self, collection: &str, id: &str, name: &str) -> Option<String> {
        let mut services = compose(&self.root);
        let row = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap()
            .get(collection, id)
            .unwrap();
        close(&mut services);
        match row?.fields.get(name) {
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        }
    }

    fn picture(&self) -> String {
        let mut out = String::from("\n--- picture\n");
        for collection in [
            "messages",
            "tasks",
            "host-run-records",
            "review-records",
            "leader-inbox",
            "runs",
        ] {
            let rows = self.rows(collection);
            out.push_str(&format!("== {collection} {}\n", rows.len()));
            let skip = rows.len().saturating_sub(14);
            for row in rows.into_iter().skip(skip) {
                out.extend(row.chars().take(700));
                out.push('\n');
            }
        }
        out
    }

    /// The runner's daemon line (`pid`, `status`, `alive`, `rounds_done`,
    /// `interval_ms`) from `runner status`. The round count grows every
    /// round the daemon finishes, so the holds below wait for rounds (an
    /// event) instead of seconds.
    fn runner_daemon(&self, actor: &str) -> String {
        let (_, status) =
            self.command(&["runner", "status", "--project", PROJECT, "--actor", actor]);
        status
            .lines()
            .find(|line| line.starts_with("Daemon /"))
            .unwrap_or("")
            .to_string()
    }

    /// Waits until the task's field is set (present and not null).
    fn until_set(&self, task: &str, field: &str) {
        let start = Instant::now();
        loop {
            let set = self
                .task(task)
                .is_some_and(|row| !matches!(row.fields.get(field), None | Some(JsonValue::Null)));
            if set {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "{task} never set {field}{}",
                self.picture()
            );
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// The daemon's pid and finished-round count, from its status line.
    fn daemon_rounds(&self, actor: &str) -> (u32, u64) {
        let line = self.runner_daemon(actor);
        live_daemon_rounds(&line).unwrap_or_else(|| {
            panic!(
                "expected a live daemon with a round count: {line:?}{}",
                self.picture()
            )
        })
    }

    /// Waits until the same live daemon has finished `rounds` more rounds.
    /// The 60s bound only fails a stuck daemon loudly; the window itself
    /// counts rounds, never seconds.
    fn wait_rounds(&self, actor: &str, rounds: u64) {
        let (pid, before) = self.daemon_rounds(actor);
        let target = before + rounds;
        let start = Instant::now();
        loop {
            let (now_pid, now_rounds) = self.daemon_rounds(actor);
            assert_eq!(
                now_pid,
                pid,
                "the daemon changed mid-window{}",
                self.picture()
            );
            if now_rounds >= target {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "daemon rounds stuck at {now_rounds} (wanted {target}){}",
                self.picture()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Waits until the runner waits on `agent` for quota: a waiting row
    /// `runner status` shows once the daemon tries a turn and the hold
    /// refuses it. A momentary lock or busy refusal does not match, so the
    /// hold itself must have engaged.
    fn until_waiting(&self, actor: &str, agent: &str) {
        let start = Instant::now();
        loop {
            // Human output puts outside error details on a separate line.
            // Match the reason and detail belonging to this seat together.
            let status = quotahold::status_json(self, actor);
            let waiting = status["waiting"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["agent_id"] == agent
                        && ["reason", "explanation", "error"].iter().any(|field| {
                            row[*field].as_str().is_some_and(|text| {
                                ["quota", "pacing", "exhaust", "held", "hold"]
                                    .iter()
                                    .any(|word| text.contains(word))
                            })
                        })
                })
            });
            if waiting {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "runner never waited on {agent}: {status}{}",
                self.picture()
            );
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// How many "could not start" notices the leader has been told.
    fn told_count(&self) -> usize {
        self.rows("messages")
            .iter()
            .filter(|row| row.contains("could not start"))
            .count()
    }

    /// Waits until the runner's own try of a review that cannot start has
    /// told the leader. The 60s bound only fails a stuck runner loudly;
    /// the wait itself ends on the notice.
    fn until_told(&self) {
        let start = Instant::now();
        loop {
            if self.told_count() > 0 {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "runner never told a failed start{}",
                self.picture()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Waits until the task's field is `value`.
    fn until(&self, task: &str, field: &str, value: &str) {
        let store = project_reader(&self.root);
        let _reader = store.hold_read_connection();
        let start = Instant::now();
        let wanted = text(value);
        while !store
            .get("tasks", task)
            .unwrap()
            .is_some_and(|row| row.fields.get(field) == Some(&wanted))
        {
            assert!(
                start.elapsed() < Duration::from_secs(240),
                "{task} never had {field} {value}{}",
                self.picture()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Waits for a passed review of the task's tip, and where the task is
    /// under managed review for the current report to also reach the leader,
    /// as long as records move.
    fn passed(&self, task: &str) -> String {
        let store = project_reader(&self.root);
        let _reader = store.hold_read_connection();
        let rows = |collection: &str| {
            let wefton_state_ports::store::Bounded::Complete(rows) = store
                .list_bounded(collection, &|_| true, 2048, 2048)
                .unwrap()
            else {
                panic!("too many {collection} for a rehearsal");
            };
            rows
        };
        let start = Instant::now();
        let mut still = Instant::now();
        let mut seen = 0;
        loop {
            let row = store.get("tasks", task).unwrap();
            let tip = row.as_ref().and_then(|row| match row.fields.get("tip") {
                Some(JsonValue::String(tip)) => Some(tip.as_str()),
                _ => None,
            });
            let reviews = rows("review-records");
            // A hand-assigned review without instruction changes carries no
            // review plan, so no leader delivery ever comes for it; its PASS
            // on record is the whole completion. A managed review delivers
            // the verdict to the leader, and promote requires the task to
            // stay stable during the import.
            let pass_recorded = tip.is_some_and(|tip| {
                reviews.iter().any(|row| {
                    let row = format!("{} {:?}", row.id, row.fields);
                    row.contains(tip) && row.contains("\"PASS\"")
                })
            });
            let managed = row.as_ref().is_some_and(|row| {
                !matches!(row.fields.get("reviewPlan"), None | Some(JsonValue::Null))
            });
            // Delivery updates the task after the verdict is recorded.
            let delivered = match (&row, tip) {
                (Some(row), Some(tip)) => {
                    wefton_feature_ports::messages::report_revision(&row.fields).is_some_and(
                        |revision| {
                            wefton_feature_ports::messages::report_delivery(&row.fields, revision)
                                .is_some()
                        },
                    ) && wefton_feature_ports::review_freshness::compare(&row.fields, Some(tip))
                        .state()
                        == "fresh"
                }
                _ => false,
            };
            if pass_recorded && (!managed || delivered) {
                return tip.unwrap_or_default().to_owned();
            }
            let moved = rows("messages").len() + rows("host-run-records").len() + reviews.len();
            if moved != seen {
                seen = moved;
                still = Instant::now();
            }
            assert!(
                still.elapsed() < Duration::from_secs(90)
                    && start.elapsed() < Duration::from_secs(420),
                "no passed review of {task}, tip {tip:?}{}",
                self.picture()
            );
            std::thread::sleep(Duration::from_millis(150));
        }
    }
}

/// The two stand-ins, admitted as vendor programs of this data folder.
fn admit_stand_ins(root: &Path, home: &Path, vendor: &str) {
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
    let muse = root.join("runtimes/muse/bin/muse");
    fs::create_dir_all(muse.parent().unwrap()).unwrap();
    let codex = root.join("runtimes/codex/bin/codex");
    fs::remove_file(&codex).unwrap();
    // Two different files, as two vendors' programs are.
    let [digest, muse_digest] = [
        (&codex, "codex-cli 0.171.0"),
        (&muse, "Muse Code 1.4.29 (1.4.29)"),
    ]
    .map(|(binary, line)| {
        let own = program.replace("VERSION_LINE", &format!("\"{line}\""));
        wefton_testkit::exec_fixture::write_executable(binary, own.as_bytes(), 0o700).unwrap();
        digest_bytes(own.as_bytes())
    });
    let row = |id: &str, path: &Path, version: &str, digest: &str| {
        json!({"id": id, "state": "READY", "path": path,
               "plugin_version": version, "digest": digest,
               "schema_hash": format!("sha256:{digest}")})
    };
    fs::write(
        root.join("runtimes/registry.json"),
        json!({"version": 1, "runtimes": [
            row(RUNTIME, &codex, VERSION, &digest),
            row(MUSE, &muse, MUSE_VERSION, &muse_digest),
        ]})
        .to_string(),
    )
    .unwrap();
    let machine_id = fs::read_to_string("/etc/machine-id").unwrap();
    let helpers = [
        ("codex-code-mode-host", "bin/codex-code-mode-host"),
        ("bwrap", "codex-resources/bwrap"),
        ("rg", "codex-path/rg"),
    ]
    .map(|(name, relpath)| AdmittedHelper {
        name: name.into(),
        relpath: relpath.into(),
        sha256: digest_bytes(&fs::read(root.join("runtimes/codex").join(relpath)).unwrap()),
    });
    let admission =
        |id: &str, version: &str, protocol: &str, package: &str, helpers| LocalAdmission {
            runtime_id: id.into(),
            version: version.into(),
            os: "linux".into(),
            arch: std::env::consts::ARCH.into(),
            admission: LocalKind::LocalVerified,
            executable_sha256: digest.clone(),
            helpers,
            protocol_id: protocol.into(),
            contract_digest: digest_bytes(protocol.as_bytes()),
            vendor_evidence: Some(VendorEvidence {
                kind: "npm-registry-signature".into(),
                package: package.into(),
                npm_platform_version: format!("{version}-linux-fixture"),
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
        wefton_contracts::runtime_list::admissions::render_admissions(&[admission(
            RUNTIME,
            VERSION,
            "openai.codex.app-server.v2",
            "@openai/codex",
            helpers.into(),
        )]),
    )
    .unwrap();
    fs::write(root.join("list.json"), signed_list(&muse_digest)).unwrap();
    // Seed both vendors inside `<data_dir>/logins/<vendor>/`
    // with private 0700/0600 permissions (never only `$HOME`).
    let logins = root.join("logins");
    fs::create_dir_all(&logins).unwrap();
    fs::set_permissions(&logins, fs::Permissions::from_mode(0o700)).unwrap();
    let codex_dir = logins.join("openai.codex");
    fs::create_dir_all(&codex_dir).unwrap();
    fs::set_permissions(&codex_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let codex_login = codex_dir.join("auth.json");
    fs::write(&codex_login, "{}").unwrap();
    fs::set_permissions(&codex_login, fs::Permissions::from_mode(0o600)).unwrap();
    let muse_root = logins.join("meta.muse");
    let muse_dir = muse_root.join("muse");
    fs::create_dir_all(&muse_dir).unwrap();
    fs::set_permissions(&muse_root, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&muse_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let own_auth = muse_dir.join("auth.json");
    fs::write(&own_auth, "{}").unwrap();
    fs::set_permissions(&own_auth, fs::Permissions::from_mode(0o600)).unwrap();
    // Keep person-home decoys out of wefton's resolution path.
    let _ = home;
    let muse_lock = muse_dir.join(".auth.json.lock");
    fs::write(&muse_lock, "").unwrap();
    fs::set_permissions(&muse_lock, fs::Permissions::from_mode(0o600)).unwrap();
}

/// The shipped list plus one signed Linux row for the Muse stand-in.
fn signed_list(digest: &str) -> Vec<u8> {
    use base64::Engine as _;
    use wefton_contracts::runtime_list::document::{FileEntry, PlatformRow, VersionRow};
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence += 10;
    // The shipped list has no Muse block yet; the fixture floor's one.
    if document.block(MUSE).is_none() {
        document.clis.extend(
            wefton_contracts::runtime_list::document::parse_document(include_bytes!(
                "../fixtures/lnx_d47_muse_floor.json"
            ))
            .unwrap()
            .clis,
        );
    }
    let block = document
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == MUSE)
        .expect("the list names Muse");
    block.versions.push(VersionRow {
        version: MUSE_VERSION.into(),
        admission: "signed".into(),
        platforms: vec![PlatformRow {
            download: None,
            os: "linux".into(),
            arch: std::env::consts::ARCH.into(),
            npm_platform_version: None,
            archive_sri: None,
            package_root: None,
            manifest_sha256: Some(digest.into()),
            manifest_url: Some(
                "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.28&file=manifest.json"
                    .into(),
            ),
            executable: FileEntry {
                relpath: "muse".into(),
                sha256: digest.into(),
            },
            helpers: Vec::new(),
            egress_hosts: Vec::new(),
            fallback_models: None,
            replaces: None,
        }],
    });
    let payload = wefton_contracts::runtime_list::document::render_document(&document);
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&LIST_SEED).unwrap();
    let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    serde_json::to_vec(&json!({
        "key_id": "sr-rp-05-fixture",
        "payload": encode(&payload),
        "signature": encode(signer.sign(&payload).as_ref()),
    }))
    .unwrap()
}

fn start() -> Run {
    start_with_vendor(VENDOR, None)
}

fn start_with_vendor(vendor: &str, command_timeout: Option<Duration>) -> Run {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let folders = [(); 3].map(|()| wefton_testkit::ForceTempDir::named("rehearsal").unwrap());
    let [root, home, person] = folders
        .each_ref()
        .map(|folder| folder.path().canonicalize().unwrap());
    let sample = person.join("sample");
    fs::create_dir_all(sample.join("textkit")).unwrap();
    fs::write(sample.join("textkit/__init__.py"), "").unwrap();
    local_git(&sample, &["init", "-q", "-b", "main"]);
    local_git(&sample, &["add", "-A"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    local_git(&sample, &[&who[..], &["commit", "-qm", "start"]].concat());
    fs::create_dir_all(root.join("runtimes")).unwrap();
    seed(&root, &sample, &bwrap, true);
    admit_stand_ins(&root, &home, vendor);
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    let efforts = |names: &[&str]| JsonValue::Array(names.iter().map(|name| text(name)).collect());
    let entry = |model: &str, cli: &str, names: &[&str]| {
        object([
            ("model", text(model)),
            ("cli", text(cli)),
            ("cliId", text(model)),
            ("efforts", efforts(names)),
        ])
    };
    state
        .store()
        .update("model-policy", "policy", None, &mut |row| {
            row.fields.insert(
                "catalog".into(),
                JsonValue::Array(vec![
                    entry(MODEL, RUNTIME, &["low", "medium", "high"]),
                    entry(MUSE_MODEL, MUSE, &["high"]),
                ]),
            );
            Ok(None)
        })
        .unwrap();
    // The queued message of the shared fixture is not part of this run.
    state
        .project_store(PROJECT)
        .unwrap()
        .update("messages", MESSAGE, None, &mut |row| {
            row.fields
                .insert("delivery_state".into(), text("ACKNOWLEDGED"));
            Ok(None)
        })
        .unwrap();
    close(&mut services);
    Run {
        _folders: folders,
        home,
        root,
        sample,
        lead: String::new(),
        command_timeout,
    }
}

#[test]
fn real_iso_pack6_runner_rechecks_the_login_fixture_after_change() {
    eprintln!("Pack 6 runner program {}", env!("CARGO_BIN_EXE_wefton"));
    let mut run = start();
    run.lead = id_in(
        &run.typed(&[
            "agent",
            "spawn",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--name",
            "lead",
            "--role",
            "leader",
            "--runtime",
            RUNTIME,
            "--model",
            MODEL,
            "--effort",
            "low",
            "--seat",
        ]),
        "agent_",
    );
    run.typed(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--agent",
        &run.lead,
        "--ttl",
        "7200",
    ]);
    let actor = format!("agent:{}", run.lead);
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);

    // The runner's sign-in hold rests on wefton's own file under
    // `<data_dir>/logins/meta.muse/muse/auth.json`.
    let fixture = run.root.join("logins/meta.muse/muse/auth.json");
    let _ = fs::remove_file(&fixture);
    let mut services = compose(&run.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    store
        .update("agents", AGENT, None, &mut |row| {
            row.fields.insert("runtimePluginId".into(), text(MUSE));
            row.fields.insert("modelId".into(), text(MUSE_MODEL));
            Ok(None)
        })
        .unwrap();
    store
        .update("messages", MESSAGE, None, &mut |row| {
            row.fields.insert("delivery_state".into(), text("QUEUED"));
            Ok(None)
        })
        .unwrap();
    close(&mut services);

    let started = Instant::now();
    let (ok, output) = run.command_with(
        &[
            "runner",
            "start",
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--interval",
            "0.5",
            "--daemon",
        ],
        |_command| {},
    );
    assert!(ok, "{output}");
    let waiting_id = format!("{PROJECT}:{AGENT}");
    let reason = || run.field("runner-waiting", &waiting_id, "reason");
    while reason().as_deref() != Some("sign_in_required") {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no sign-in hold: {:?}",
            reason()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let (pid, _) = run.daemon_rounds(&actor);
    let logins = run.root.join("logins");
    let muse_dir = fixture.parent().unwrap();
    fs::create_dir_all(muse_dir).unwrap();
    fs::set_permissions(&logins, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(logins.join("meta.muse"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(muse_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&fixture, "{}").unwrap();
    fs::set_permissions(&fixture, fs::Permissions::from_mode(0o600)).unwrap();
    run.wait_rounds(&actor, 3);
    assert_eq!(run.daemon_rounds(&actor).0, pid);
    assert_ne!(reason().as_deref(), Some("sign_in_required"));
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "cache could expire naturally"
    );
}

/// The script of the real run. `held` replaces the lift at the start by a hold
/// that comes up after the first task and is cleared then.
/// `plain` promotes as a leader who names no branch of a seat does.
fn rehearse(held: bool, plain: bool) -> Run {
    let mut run = start();
    let human = ["--project", PROJECT, "--actor", "human:test"];
    let spawn = |run: &Run, who: &[&str], seat: [&str; 5]| {
        let [name, role, runtime, model, effort] = seat;
        let mut words = vec!["agent", "spawn"];
        words.extend(who);
        words.extend([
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
            "--seat",
        ]);
        id_in(&run.typed(&words), "agent_")
    };
    run.lead = spawn(&run, &human, ["lead", "leader", RUNTIME, MODEL, "low"]);
    let lead = run.lead.clone();
    let mut words = vec!["leader", "acquire"];
    words.extend(human);
    words.extend(["--agent", &lead, "--ttl", "7200"]);
    run.typed(&words);
    let actor = format!("agent:{lead}");
    let agent = ["--project", PROJECT, "--actor", &actor];
    let mut who = agent.to_vec();
    who.extend(["--from", &lead]);
    let disp = spawn(&run, &who, ["disp", "dispatcher", RUNTIME, MODEL, "low"]);
    let eng = spawn(&run, &who, ["eng", "worker", RUNTIME, MODEL, "medium"]);
    spawn(&run, &who, ["rev", "reviewer", MUSE, MUSE_MODEL, "high"]);
    let meng = spawn(&run, &who, ["meng", "worker", MUSE, MUSE_MODEL, "high"]);
    let crev = spawn(&run, &who, ["crev", "reviewer", RUNTIME, MODEL, "medium"]);
    let lift = |run: &Run| {
        for pool in [RUNTIME, MUSE] {
            run.typed(&[
                "runtime-hold",
                "clear",
                "--pool",
                pool,
                "--project",
                PROJECT,
                "--for",
                "2h",
                "--actor",
                &actor,
            ]);
        }
    };
    // The quota test's lifts clear the stored hold only: with --project the
    // pacing lift would also admit everything under 100% for two hours, and
    // the later 96/97% holds could never engage. A person clears a hold.
    let lift_quota = |run: &Run| {
        for pool in [RUNTIME, MUSE] {
            run.typed(&[
                "runtime-hold",
                "clear",
                "--pool",
                pool,
                "--actor",
                "human:test",
            ]);
        }
    };
    // The pool's usage, as every codex seat sees it: readings are kept per
    // seat's binding, so each seat's admission needs its own. Lowered before
    // each lift: the quota has recovered, so nothing re-holds after the
    // clear.
    let save_all = |root: &Path, pct: f64| {
        for seat in [&disp, &eng, &crev] {
            save_reading(root, seat, pct, 0);
        }
    };
    if !held {
        lift(&run);
    }
    let create = |run: &Run, file: &str, goal: &str, entry: &str| {
        let brief = run.root.join(file);
        fs::write(
            &brief,
            format!(
                "TIER: T1\nGOAL: {goal}\nENTRIES: textkit/{entry}.py\nCHECKS: the file is committed.\n\
                 LIMITS: change only textkit.\nREPORT: what changed and the commit id.\n"
            ),
        )
        .unwrap();
        // The direct assignments below leave review to the leader.
        let mut words = vec!["task", "create", "--tier", "T1"];
        words.extend(agent);
        words.extend(["--brief-file", brief.to_str().unwrap()]);
        id_in(&run.typed(&words), "task_")
    };
    let first = create(&run, "brief1.md", "Add size. REHEARSE-REWORK", "size");
    let second = create(
        &run,
        "brief2.md",
        "Add duration. REHEARSE-MISPLACED",
        "duration",
    );
    // The seat of the first direction again, after two results are in main.
    let third = create(
        &run,
        "brief3.md",
        "Add one more file. REHEARSE-ASKS",
        "extra",
    );
    // A 1s heartbeat: the misplaced turn (1.5s) still spans more than one.
    // A failed start retries after 1s instead of 60s: the run would
    // otherwise wait minutes for the runner's own retry.
    run.typed(&[
        "project",
        "limits",
        "set",
        "heartbeat_s=1",
        "review.start_retry_s=1",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    if held {
        // Pacing is off until a person switches it on; this run's holds
        // need it.
        run.typed(&[
            "project",
            "limits",
            "set",
            "usage.pacing.enabled=true",
            "--project",
            PROJECT,
            "--actor",
            &actor,
        ]);
    }
    // The auto-started daemon runs 10s rounds; this run wants 0.1s ones,
    // so stop it (confirmed stopped) and start an owned one before any work
    // queues. Neither command queues work, so nothing re-ensures the 10s
    // daemon in between.
    run.command(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
    run.typed(&[
        "runner",
        "start",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--interval",
        "0.1",
        "--daemon",
    ]);
    let hand_over = |run: &Run, task: &str| {
        let mut words = vec!["agent", "ask"];
        words.extend(agent);
        words.extend(["--agent", &disp, "--task", task]);
        run.typed(&words);
    };
    let mut main = local_git(&run.sample, &["rev-parse", "main"]);
    for (task, worker) in [(&first, "eng"), (&second, "meng"), (&third, "eng")] {
        let waiting = held && worker == "meng";
        if waiting {
            save_all(&run.root, 95.0);
        }
        hand_over(&run, task);
        // Where a seat stands is decided when the task is given: at the main of
        // that moment, whatever its earlier results were promoted as.
        if task == &third {
            run.passed(task);
            let seat = run.root.join("worktrees").join(PROJECT).join(worker);
            let under = local_git(&seat, &["rev-parse", "HEAD~1"]);
            assert_eq!(under.trim(), main.trim(), "{}", run.picture());
        }
        if waiting {
            // The hold engages: the runner tries disp's turn and waits on quota.
            run.until_waiting(&actor, &disp);
            assert!(
                run.field("tasks", task, "assignee").as_deref() != Some(meng.as_str()),
                "dispatched while held{}",
                run.picture()
            );
            save_all(&run.root, 12.0);
            lift_quota(&run);
            // And again once the worker has the task: now the review is held.
            run.until(task, "assignee", &meng);
            save_all(&run.root, 96.0);
            run.until(task, "state", "REPORTED");
            // The review is assigned (the request is out) but its seat is
            // held. The runner decides once per round (0.1s here), so six
            // rounds while the same live daemon is up cover the old 20s at
            // 10s rounds.
            run.until_set(task, "reviewRequestMessageId");
            // Six finished rounds of the same live daemon cover the old
            // 20s at 10s rounds: a window of rounds, never of seconds.
            run.wait_rounds(&actor, 6);
            assert!(
                !run.rows("review-records")
                    .iter()
                    .any(|row| row.contains(task.as_str())),
                "the hold did not hold the review{}",
                run.picture()
            );
            save_all(&run.root, 12.0);
            lift_quota(&run);
        }
        let tip = run.passed(task);
        // The review and the promote rest on the main of the hand-over.
        assert_eq!(
            run.field("tasks", task, "assignedBase").as_deref(),
            Some(main.trim()),
            "{}",
            run.picture()
        );
        // The seat's commit is in its own clone; promote brings it over under
        // the seat's branch name. The person's repository stays on main.
        let prefix: String = PROJECT.chars().take(SEAT_BRANCH_PROJECT).collect();
        let branch = format!("refs/heads/wefton/{prefix}/{worker}");
        let mut words = vec!["review", "promote", "--task", task];
        words.extend(agent);
        if plain {
            words.extend(["--expect-main", main.trim()]);
        } else {
            words.extend(["--integration-ref", &branch, "--expect-main", main.trim()]);
        }
        run.typed(&words);
        main = local_git(&run.sample, &["rev-parse", "main"]);
        assert_eq!(main.trim(), tip, "{}", run.picture());
        if task == &third {
            // The result holds its own file only: it was built on that main.
            let changed = local_git(
                &run.sample,
                &["diff", "--name-only", &format!("{tip}~1"), &tip],
            );
            assert_eq!(
                changed.trim().lines().count(),
                1,
                "{changed}{}",
                run.picture()
            );
            let reviews = run.rows("review-records").join("\n");
            assert!(
                !reviews.contains("\"verdict\":\"FAIL\"")
                    || reviews.matches("\"verdict\":\"FAIL\"").count() == 1,
                "{}",
                run.picture()
            );
        }
    }
    // A review the leader assigns by hand while the pool is held starts by
    // itself once the hold is lifted.
    if held {
        let fourth = create(&run, "brief4.md", "Add one more file.", "more");
        let mut words = vec!["agent", "ask"];
        words.extend(agent);
        words.extend(["--agent", &eng, "--task", &fourth]);
        run.typed(&words);
        run.until(&fourth, "state", "REPORTED");
        save_all(&run.root, 97.0);
        let mut words = vec!["review", "assign", "--task", &fourth];
        words.extend(agent);
        words.extend(["--reviewer", &crev]);
        run.typed(&words);
        // The request is out and its seat is held: six finished rounds
        // of the same live daemon cover the old 20s at 10s rounds.
        run.wait_rounds(&actor, 6);
        assert!(
            !run.rows("review-records")
                .iter()
                .any(|row| row.contains(fourth.as_str())),
            "the hold did not hold the review{}",
            run.picture()
        );
        save_all(&run.root, 12.0);
        lift_quota(&run);
        run.passed(&fourth);
    }
    // The run had what stand-ins did not use to show: a turn that
    // took longer than a heartbeat, which must end as stopped, and a report that
    // names no commit.
    let records = run.rows("host-run-records").join("\n");
    assert!(
        !records.contains("cleanup_unconfirmed"),
        "{}",
        run.picture()
    );
    let reviews = run.rows("messages").join("\n");
    assert!(reviews.contains("tip read by wefton"), "{}", run.picture());
    // What a turn left running cannot write in the seat once its run is over,
    // so no later turn starts beside it.
    let common = run.root.join("worktrees").join(PROJECT).join("meng/.git");
    let late = common.join(format!("late-writes-{second}"));
    let mut marker = [0; 6];
    std::io::Read::read_exact(&mut fs::File::open(&late).unwrap(), &mut marker).unwrap();
    assert_eq!(&marker, b"ready\n");
    let lock = fs::File::open(common.join(format!("late-lock-{second}"))).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while lock.try_lock().is_err() {
        assert!(
            Instant::now() < deadline,
            "late writer still holds its lock"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // The way the first real run failed: tasks given straight to a seat that
    // already has a result on main, the second one in the file of the first.
    let direct: &[(&str, &str)] = if plain {
        &[
            ("brief5.md", "Add a first line."),
            ("brief6.md", "Add a second line to the same file."),
        ]
    } else {
        &[]
    };
    for &(file, goal) in direct {
        let task = create(&run, file, goal, "same");
        let mut words = vec!["agent", "ask"];
        words.extend(agent);
        words.extend(["--agent", &meng, "--task", &task]);
        run.typed(&words);
        run.until(&task, "state", "REPORTED");
        assert_eq!(
            run.field("tasks", &task, "assignedBase").as_deref(),
            Some(main.trim()),
            "{}",
            run.picture()
        );
        let mut words = vec!["review", "assign", "--task", &task];
        words.extend(agent);
        words.extend(["--reviewer", &crev]);
        run.typed(&words);
        let tip = run.passed(&task);
        let mut words = vec!["review", "promote", "--task", &task];
        words.extend(agent);
        words.extend(["--expect-main", main.trim()]);
        run.typed(&words);
        let changed = local_git(&run.sample, &["diff", "--name-only", main.trim(), &tip]);
        assert_eq!(changed.trim(), "textkit_same.py", "{}", run.picture());
        main = local_git(&run.sample, &["rev-parse", "main"]);
        assert_eq!(main.trim(), tip, "{}", run.picture());
    }
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
    run
}

#[test]
fn real_iso_rehearsal_of_a_run_in_both_directions() {
    rehearse(false, false);
}

#[test]
fn real_iso_rehearsal_a_seats_next_task_starts_at_the_main_of_that_moment() {
    rehearse(false, true);
}

#[test]
fn real_iso_rehearsal_with_a_quota_hold_that_is_cleared() {
    rehearse(true, false);
}

#[test]
fn real_iso_firsttask_worker_named_worker_reaches_main() {
    // The first task of a new user: one vendor, a Python project without
    // .gitignore, a worker named `worker`. Project open already holds
    // worktrees/<project>/worker (its own copy on an agent-* branch), so
    // the seat stands in worker-2 on branch .../worker; folder and branch
    // as written down with the seat are what promote reads.
    let mut run = start();
    let prefix: String = PROJECT.chars().take(SEAT_BRANCH_PROJECT).collect();
    let occupied = run.root.join("worktrees").join(PROJECT).join("worker");
    fs::create_dir_all(occupied.parent().unwrap()).unwrap();
    local_git(
        &run.sample,
        &[
            "clone",
            "-q",
            run.sample.to_str().unwrap(),
            occupied.to_str().unwrap(),
        ],
    );
    local_git(
        &occupied,
        &["checkout", "-qb", &format!("wefton/{prefix}/agent-97a0f4")],
    );
    let human = ["--project", PROJECT, "--actor", "human:test"];
    let spawn = |run: &Run, who: &[&str], name: &str, role: &str| {
        let mut words = vec!["agent", "spawn"];
        words.extend(who.iter().copied());
        words.extend([
            "--name",
            name,
            "--role",
            role,
            "--runtime",
            RUNTIME,
            "--model",
            MODEL,
            "--effort",
            "low",
            "--seat",
        ]);
        id_in(&run.typed(&words), "agent_")
    };
    run.lead = spawn(&run, &human, "lead", "leader");
    let lead = run.lead.clone();
    let mut words = vec!["leader", "acquire"];
    words.extend(human);
    words.extend(["--agent", &lead, "--ttl", "7200"]);
    run.typed(&words);
    let actor = format!("agent:{lead}");
    let agent = ["--project", PROJECT, "--actor", &actor];
    let mut who = agent.to_vec();
    who.extend(["--from", &lead]);
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "prefer",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    let worker = spawn(&run, &who, "worker", "worker");
    let reviewer = spawn(&run, &who, "reviewer", "reviewer");
    assert!(
        run.field("agents", &worker, "worktree")
            .unwrap()
            .ends_with("/worker-2"),
        "{}",
        run.picture()
    );
    assert_eq!(
        run.field("agents", &worker, "branch").as_deref(),
        Some(format!("wefton/{prefix}/worker").as_str()),
        "{}",
        run.picture()
    );
    let brief = run.root.join("brief-first.md");
    fs::write(
        &brief,
        "TIER: T1\nGOAL: Add slugify. FIRSTTASK-SLUG\nENTRIES: slug.py; test_slug.py\nCHECKS: python3 -m unittest -q\nLIMITS: add only slug.py and test_slug.py; standard library only.\nREPORT: what changed and the commit id.\n",
    )
    .unwrap();
    let mut words = vec!["task", "create"];
    words.extend(agent);
    words.extend(["--brief-file", brief.to_str().unwrap()]);
    let task = id_in(&run.typed(&words), "task_");
    run.command(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
    run.typed(&[
        "runner",
        "start",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--interval",
        "0.1",
        "--daemon",
    ]);
    let mut words = vec!["agent", "ask"];
    words.extend(agent);
    words.extend(["--agent", &worker, "--task", &task]);
    run.typed(&words);
    run.until(&task, "state", "REPORTED");
    // The proven cache stayed behind: the report, and `task show` from it,
    // name what was not taken along.
    let mut words = vec!["task", "show", &task];
    words.extend(agent);
    let shown = run.typed(&words);
    assert!(
        shown.contains("not taken along: 1 cache file of Python"),
        "{shown}{}",
        run.picture()
    );
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(agent);
    words.extend(["--reviewer", &reviewer]);
    run.typed(&words);
    let tip = run.passed(&task);
    let main = local_git(&run.sample, &["rev-parse", "main"]);
    let branch = format!("refs/heads/wefton/{prefix}/worker");
    let mut words = vec!["review", "promote", "--task", &task];
    words.extend(agent);
    words.extend(["--integration-ref", &branch, "--expect-main", main.trim()]);
    run.typed(&words);
    assert_eq!(
        local_git(&run.sample, &["rev-parse", "main"]).trim(),
        tip,
        "{}",
        run.picture()
    );
    assert!(run.sample.join("slug.py").exists(), "{}", run.picture());
    assert!(!run.sample.join(".gitignore").exists());
    let tree = local_git(&run.sample, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(!tree.contains("__pycache__"), "{tree}");
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
}

/// Seats for a first-task flow: a lead that holds the lease, one worker of
/// the given name and one reviewer, in that order. Returns the worker id,
/// the reviewer id and the leader's actor word.
fn firsttask_seats(run: &mut Run, worker_name: &str) -> (String, String, String) {
    let human = ["--project", PROJECT, "--actor", "human:test"];
    let spawn = |run: &Run, who: &[&str], name: &str, role: &str| {
        let mut words = vec!["agent", "spawn"];
        words.extend(who.iter().copied());
        words.extend([
            "--name",
            name,
            "--role",
            role,
            "--runtime",
            RUNTIME,
            "--model",
            MODEL,
            "--effort",
            "low",
            "--seat",
        ]);
        id_in(&run.typed(&words), "agent_")
    };
    run.lead = spawn(run, &human, "lead", "leader");
    let lead = run.lead.clone();
    let mut words = vec!["leader", "acquire"];
    words.extend(human);
    words.extend(["--agent", &lead, "--ttl", "7200"]);
    run.typed(&words);
    let actor = format!("agent:{lead}");
    let agent = ["--project", PROJECT, "--actor", &actor];
    let mut who = agent.to_vec();
    who.extend(["--from", &lead]);
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "prefer",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    let worker = spawn(run, &who, worker_name, "worker");
    let reviewer = spawn(run, &who, "reviewer", "reviewer");
    (worker, reviewer, actor)
}

/// Creates the slug task, (re)starts the runner and asks the worker.
fn firsttask_ask(run: &Run, actor: &str, worker: &str, marker: &str) -> String {
    let agent = ["--project", PROJECT, "--actor", actor];
    let brief = run.root.join(format!("brief-{}.md", marker.to_lowercase()));
    fs::write(
        &brief,
        format!(
            "TIER: T1\nGOAL: Add slugify. {marker}\nENTRIES: slug.py; test_slug.py\nCHECKS: python3 -m unittest -q\nLIMITS: add only slug.py and test_slug.py; standard library only.\nREPORT: what changed and the commit id.\n"
        ),
    )
    .unwrap();
    let mut words = vec!["task", "create"];
    words.extend(agent);
    words.extend(["--brief-file", brief.to_str().unwrap()]);
    let task = id_in(&run.typed(&words), "task_");
    run.command(&["runner", "stop", "--project", PROJECT, "--actor", actor]);
    run.typed(&[
        "runner",
        "start",
        "--project",
        PROJECT,
        "--actor",
        actor,
        "--interval",
        "0.1",
        "--daemon",
    ]);
    let mut words = vec!["agent", "ask"];
    words.extend(agent);
    words.extend(["--agent", worker, "--task", &task]);
    run.typed(&words);
    task
}

/// Runs one printed command (as the leader would paste it), with the
/// installed program in place of its `wefton` word.
fn run_printed(run: &Run, command: &str) -> (bool, String) {
    use crate::harness::ext::{command_output, wait_for_command};
    let binary = env!("CARGO_BIN_EXE_wefton");
    let script = command.replacen("wefton ", &format!("'{binary}' "), 1);
    assert!(
        script.contains(binary),
        "printed command is not a wefton line: {command}"
    );
    let out = tempfile::tempfile_in(&run.root).unwrap();
    let mut spawned = wefton_testkit::command_from("/bin/sh");
    spawned
        .args(["-c", &script])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &run.home)
        .env("WEFTON_LANG", "en")
        .env("WEFTON_RUNNER_AUTO_START", "1")
        .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
        .env(
            "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
            run.root.join("list.json"),
        )
        .current_dir(&run.sample)
        .stdin(std::process::Stdio::null())
        .stdout(out.try_clone().unwrap())
        .stderr(out.try_clone().unwrap());
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut spawned);
    let (status, timed_out) = wait_for_command(spawned.spawn().unwrap(), Duration::from_secs(120));
    assert!(!timed_out, "printed command timed out: {command}");
    let bytes = command_output(out, 8 << 20);
    (
        status.success(),
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

/// The deferred row's curing command out of a promote plan answer.
fn deferred_command(out: &str) -> String {
    let at = out.find("\"command\"").expect("a deferred curing command");
    let rest = &out[at + "\"command\"".len()..];
    let colon = rest.find(':').expect("command value");
    let after_colon = rest[colon + 1..].trim_start();
    let mut end = 1;
    let bytes = after_colon.as_bytes();
    while end < bytes.len() {
        if bytes[end] == b'\\' {
            end += 2;
            continue;
        }
        if bytes[end] == b'"' {
            break;
        }
        end += 1;
    }
    serde_json::from_str(&after_colon[..=end]).expect("command is a JSON string")
}

#[test]
fn real_iso_review_firsttask_cache_work_must_block_report() {
    // The review's five cases, through the installed command: tracked
    // bytecode and tracked source under `__pycache__` change, an untracked
    // source and two unproven bytecode files appear, and only the ordinary
    // task files are committed. The report must not be filed.
    let mut run = start();
    // The tracked files are in the sample before any seat is made.
    fs::write(run.sample.join("tracked.pyc"), b"tracked").unwrap();
    fs::create_dir_all(run.sample.join("__pycache__")).unwrap();
    fs::write(run.sample.join("__pycache__/tracked.py"), "TRACKED = 1\n").unwrap();
    local_git(&run.sample, &["add", "-A"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    local_git(
        &run.sample,
        &[&who[..], &["commit", "-qm", "tracked cache-shaped files"]].concat(),
    );
    let (worker, _reviewer, actor) = firsttask_seats(&mut run, "worker");
    let task = firsttask_ask(&run, &actor, &worker, "FIRSTTASK-CACHE-WORK");
    // Wait until the runner has tried the report and been refused: the
    // task never reaches REPORTED and the seat keeps all five paths.
    let worktree = run.field("agents", &worker, "worktree").unwrap();
    let start = Instant::now();
    loop {
        let status = local_git(std::path::Path::new(&worktree), &["status", "--porcelain"]);
        let named = [
            "__pycache__/tracked.py",
            "tracked.pyc",
            "__pycache__/leftover.pyc",
            "__pycache__/new.py",
            "new.pyc",
        ]
        .iter()
        .filter(|path| status.contains(**path))
        .count();
        let refused = run
            .rows("messages")
            .iter()
            .any(|row| row.contains("worktree_dirty"))
            || run.picture().contains("worktree_dirty");
        if named == 5 && refused {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "report refusal never showed all five paths (saw {named}): {status}{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    assert_ne!(
        run.field("tasks", &task, "state").as_deref(),
        Some("REPORTED"),
        "{}",
        run.picture()
    );
    let agent = ["--project", PROJECT, "--actor", &actor];
    let mut words = vec!["task", "show", &task];
    words.extend(agent);
    let shown = run.typed(&words);
    assert!(!shown.contains("not taken along"), "{shown}");
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
}

#[test]
fn real_iso_firsttask_promote_mismatch_names_report_then_review() {
    // After a PASS, the worker's seat gains a commit the review never saw.
    // Promote must name the cure (report again, then review), and running
    // the printed command once must lead there, not back to promote.
    let mut run = start();
    let prefix: String = PROJECT.chars().take(SEAT_BRANCH_PROJECT).collect();
    let occupied = run.root.join("worktrees").join(PROJECT).join("worker");
    fs::create_dir_all(occupied.parent().unwrap()).unwrap();
    local_git(
        &run.sample,
        &[
            "clone",
            "-q",
            run.sample.to_str().unwrap(),
            occupied.to_str().unwrap(),
        ],
    );
    local_git(
        &occupied,
        &["checkout", "-qb", &format!("wefton/{prefix}/agent-97a0f4")],
    );
    let (worker, reviewer, actor) = firsttask_seats(&mut run, "worker");
    let agent = ["--project", PROJECT, "--actor", &actor];
    let task = firsttask_ask(&run, &actor, &worker, "FIRSTTASK-SLUG");
    run.until(&task, "state", "REPORTED");
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(agent);
    words.extend(["--reviewer", &reviewer]);
    run.typed(&words);
    let _reviewed = run.passed(&task);
    // The worker commits again in its seat: the reviewed commit is stale.
    let worktree = run.field("agents", &worker, "worktree").unwrap();
    let seat = std::path::Path::new(&worktree);
    fs::write(
        seat.join("slug.py"),
        "import re\n\n\ndef slugify(title):\n    return title.lower()\n",
    )
    .unwrap();
    local_git(seat, &["add", "slug.py"]);
    let who = [
        "-c",
        "user.name=seat",
        "-c",
        "user.email=seat@example.invalid",
    ];
    local_git(
        seat,
        &[&who[..], &["commit", "-qm", "after review"]].concat(),
    );
    let moved = local_git(seat, &["rev-parse", "HEAD"]);
    // Promote is refused, with the report-again cure printed, run once here.
    let main = local_git(&run.sample, &["rev-parse", "main"]);
    let branch = format!("refs/heads/wefton/{prefix}/worker");
    let mut words = vec!["review", "promote", "--task", &task];
    words.extend(agent);
    words.extend(["--integration-ref", &branch, "--expect-main", main.trim()]);
    let (ok, out) = run.command(&words);
    assert!(!ok, "{out}{}", run.picture());
    assert!(out.contains("promote_review_mismatch"), "{out}");
    let command = deferred_command(&out);
    assert!(
        command.contains("task return"),
        "cure is not the return: {command} in {out}"
    );
    assert!(command.contains("report again"), "{command}");
    assert!(!command.contains("review promote"), "{command}");
    let (ok, printed_out) = run_printed(&run, &command);
    assert!(ok, "printed cure failed: {printed_out}{}", run.picture());
    // The return asks the worker, who reports the moved commit again.
    run.until(&task, "state", "REPORTED");
    assert_eq!(
        run.field("tasks", &task, "tip").as_deref(),
        Some(moved.trim()),
        "{}",
        run.picture()
    );
    // Then a fresh review, and only then promote lands the moved commit.
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(agent);
    words.extend(["--reviewer", &reviewer]);
    run.typed(&words);
    let tip = run.passed(&task);
    assert_eq!(tip, moved.trim(), "{}", run.picture());
    let main = local_git(&run.sample, &["rev-parse", "main"]);
    let mut words = vec!["review", "promote", "--task", &task];
    words.extend(agent);
    words.extend(["--integration-ref", &branch, "--expect-main", main.trim()]);
    run.typed(&words);
    assert_eq!(
        local_git(&run.sample, &["rev-parse", "main"]).trim(),
        moved.trim()
    );
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
}

#[test]
fn real_iso_firsttask_worker_with_a_chinese_name_reaches_main() {
    // A worker whose name is in Chinese: the folder keeps the name, the
    // branch is the sanitized form written down with the seat, and the
    // stored pair is what promote reads.
    let mut run = start();
    let (worker, reviewer, actor) = firsttask_seats(&mut run, "工人甲");
    let worktree = run.field("agents", &worker, "worktree").unwrap();
    assert!(worktree.contains("工人甲"), "{worktree}");
    let stored_branch = run.field("agents", &worker, "branch").unwrap();
    assert!(!stored_branch.is_empty(), "{}", run.picture());
    let agent = ["--project", PROJECT, "--actor", &actor];
    let task = firsttask_ask(&run, &actor, &worker, "FIRSTTASK-SLUG");
    run.until(&task, "state", "REPORTED");
    let mut words = vec!["review", "assign", "--task", &task];
    words.extend(agent);
    words.extend(["--reviewer", &reviewer]);
    run.typed(&words);
    let tip = run.passed(&task);
    let main = local_git(&run.sample, &["rev-parse", "main"]);
    let branch = format!("refs/heads/{stored_branch}");
    let mut words = vec!["review", "promote", "--task", &task];
    words.extend(agent);
    words.extend(["--integration-ref", &branch, "--expect-main", main.trim()]);
    run.typed(&words);
    assert_eq!(local_git(&run.sample, &["rev-parse", "main"]).trim(), tip);
    assert!(run.sample.join("slug.py").exists(), "{}", run.picture());
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
}

#[test]
fn real_iso_firsttask_precheck_accepts_only_proven_python_caches() {
    let mut run = start();
    let (worker, _, actor) = firsttask_seats(&mut run, "worker");
    let task = firsttask_ask(&run, &actor, &worker, "FIRSTTASK-SLUG-PRECHECK");
    run.until(&task, "state", "REPORTED");
    let shown = run.typed(&[
        "task",
        "show",
        &task,
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    assert!(
        shown.contains("staged_refused=True precheck_rc=0"),
        "{shown}"
    );
    assert!(
        shown.contains("not taken along: 1 cache file of Python"),
        "{shown}"
    );
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
}

#[test]
fn real_iso_firsttask_unicode_cache_needs_no_completion_turn() {
    let mut run = start();
    fs::write(run.sample.join("測試.py"), "VALUE = 3\n").unwrap();
    local_git(&run.sample, &["add", "測試.py"]);
    local_git(
        &run.sample,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "module",
        ],
    );
    let (worker, _, actor) = firsttask_seats(&mut run, "worker");
    let task = firsttask_ask(&run, &actor, &worker, "FIRSTTASK-SLUG-UNICODE");
    let start = Instant::now();
    loop {
        let reported = run.field("tasks", &task, "state").as_deref() == Some("REPORTED");
        assert!(
            !run.rows("messages")
                .iter()
                .any(|row| row.contains("worker_complete_tip_missing")),
            "a cache cost the worker a completion turn {}",
            run.picture()
        );
        if reported {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(240),
            "{}",
            run.picture()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    let shown = run.typed(&[
        "task",
        "show",
        &task,
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    assert!(
        shown.contains("not taken along: 2 cache files of Python"),
        "{shown}"
    );
    run.typed(&["runner", "stop", "--project", PROJECT, "--actor", &actor]);
}
