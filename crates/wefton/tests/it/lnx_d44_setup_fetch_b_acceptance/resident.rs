//! ACCEPTANCE: only the resident runner moves the signed fixture to the newer version.

use super::*;
use crate::harness::review_loop::{bind, put};
use crate::linux_prod_path::{PROJECT, TRACE, codex_app_server, seed};
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::Instant;
use wefton_state_ports::store::StorePort;

const LIST: &str = "/list";
const ARCHIVE: &str = "/@openai/codex/-/signed.tgz";
const MODEL_JSON: &str = r#"{"models":[{"slug":"gpt-5.6-terra","supported_reasoning_levels":[{"effort":"high"}]},{"slug":"clifresh-fixture-next","supported_reasoning_levels":[{"effort":"high"}]}]}"#;

struct Setup {
    run: Run,
    server: Router,
    next: Vec<u8>,
    old_path: PathBuf,
}

impl Setup {
    fn new(updates: bool, archive_ok: bool) -> Self {
        let fixture = codex_fixture();
        let next = next_program(fixture.newer_version);
        let archive = fixture_tarball(&fixture, &next);
        let old_script = table_script(&fixture);
        let old_archive = fixture_tarball(&fixture, &old_script);
        let mut old_list = signed_list(&fixture, &sha256_hex(&old_script), None, false, None);
        old_list
            .clis
            .iter_mut()
            .find(|block| block.runtime_id == fixture.id)
            .unwrap()
            .versions
            .retain(|row| row.version != fixture.newer_version);
        let mut new_list = codex_signed_download(&fixture, &next, &archive);
        new_list.sequence = old_list.sequence + 1;
        let server = Router::start(HashMap::from([
            (
                ARCHIVE.into(),
                if archive_ok {
                    Route::Bytes(archive)
                } else {
                    Route::Status(404)
                },
            ),
            (LIST.into(), Route::Bytes(signed_envelope(&new_list))),
            ("/table".into(), Route::Bytes(old_archive.clone())),
        ]));
        let table = table_for(&fixture, &format!("{}/table", server.url), &old_archive);
        let run = Run::open(&fixture, &table, &signed_envelope(&old_list));
        let workspace = run.data.join("repo");
        fs::create_dir(&workspace).unwrap();
        let bwrap = fs::canonicalize("/usr/bin/bwrap").expect("native Bubblewrap");
        seed(&run.data, &workspace, &bwrap, true);
        use wefton_foundation::core_error::{JsonNumber, JsonValue};
        bind(&run.data)
            .update("model-policy", "policy", None, &mut |row| {
                row.fields.insert(
                    "revision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                );
                row.fields.insert(
                    "assignments".into(),
                    JsonValue::Object([("leader".into(), JsonValue::Null)].into()),
                );
                Ok(Some(row.clone()))
            })
            .unwrap();
        // Keep the project and turn fixture. Install its runtime using only
        // the signed list and the two fixture archives.
        fs::remove_file(run.data.join("runtimes/registry.json")).unwrap();
        let old = fetch_signed(&run, &fixture, &server);
        assert_eq!(old["version"], fixture.table_version);
        assert_eq!(old["admission"], "signed");
        let old_path = ready_codex(&run.data);
        let context = run.data.join("context.json");
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&context).unwrap()).unwrap();
        value["answers"] = serde_json::json!({"cliUpdates": if updates { "on" } else { "off" }});
        fs::write(context, value.to_string()).unwrap();

        // Make the cached list due without changing the host clock.
        let look = run.data.join("runtimes/runtime-look.json");
        if look.exists() {
            fs::remove_file(look).unwrap();
        }
        Self {
            run,
            server,
            next,
            old_path,
        }
    }

    fn port(&self) -> &str {
        self.server.url.rsplit_once(':').unwrap().1
    }

    fn start(&self, paused: bool) -> Resident {
        // This form of runner start enters the resident loop in this child.
        // The test retains its own Child handle for bounded cleanup.
        let log = tempfile::tempfile().unwrap();
        let mut command = wefton_testkit::command_from(wefton_binary());
        command.args([
            "runner",
            "start",
            "--daemon",
            "--no-restart",
            "--interval",
            "0.25",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
        ]);
        if paused {
            command.arg("--paused");
        }
        let child = command
            .arg("--data-dir")
            .arg(&self.run.data)
            .env("HOME", self.run.home.path())
            .env("WEFTON_TEST_FETCH_TABLE", &self.run.table_file)
            .env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05")
            .env("WEFTON_TEST_SIGNED_FETCH_PORT", self.port())
            .env(
                "WEFTON_RUNTIME_LIST_URL",
                format!("{}{LIST}", self.server.url),
            )
            .stdout(Stdio::null())
            .stderr(log.try_clone().unwrap())
            .spawn()
            .unwrap();
        Resident { child, log }
    }

    fn data(&self) -> &Path {
        &self.run.data
    }
}

fn next_program(version: &str) -> Vec<u8> {
    let schema = String::from_utf8(codex_script(version)).unwrap().replace(
        "if [ \"$1\" = \"app-server\" ]; then",
        "if [ \"$1\" = app-server ] && [ \"$2\" = generate-json-schema ]; then",
    );
    let app_server = codex_app_server().replace(
        "elif method == \"turn/start\":",
        &format!("elif method == \"turn/start\":\n        record({{\"signed-fixture-version\": \"{version}\"}})"),
    );
    let (schema, _) = schema.split_once("echo \"codex-cli ").unwrap();
    format!(
        "{schema}if [ \"$1\" = --version ]; then echo \"codex-cli {version}\"; exit 0; fi\nif [ \"$1\" = debug ] && [ \"$2\" = models ]; then\n  printf '%s\\n' '{MODEL_JSON}'\n  exit 0\nfi\nexec /usr/bin/python3 -c '{}' \"$@\"\n",
        app_server.replace('\'', "'\\''"),
    ).into_bytes()
}

struct Resident {
    child: Child,
    log: File,
}

impl Resident {
    fn wait_for(&mut self, what: &str, mut ready: impl FnMut() -> bool) {
        // The 50 ms poll matches the orphan reaper's period: the note keeps
        // a descheduled owner from losing the child to the reaper.
        let _noted = wefton_testkit::testproc::NotedSpawn::note(&self.child);
        let end = Instant::now() + Duration::from_secs(60);
        while !ready() {
            if self.child.try_wait().unwrap().is_some() || Instant::now() >= end {
                let mut diagnostics = [0; 8192];
                let len = self.log.read_at(&mut diagnostics, 0).unwrap();
                panic!(
                    "resident runner did not {what}: {}",
                    String::from_utf8_lossy(&diagnostics[..len])
                );
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Resident {
    fn drop(&mut self) {
        if self.child.id() > 1 && self.child.try_wait().ok() == Some(None) {
            let _ = self.child.kill();
            let end = Instant::now() + Duration::from_secs(60);
            while self.child.try_wait().ok() == Some(None) && Instant::now() < end {
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[test]
fn real_iso_clifresh_fetch_refreshes_models_before_return() {
    let setup = Setup::new(true, true);
    let fixture = codex_fixture();
    let archive = fixture_tarball(&fixture, &setup.next);
    let mut list = codex_signed_download(&fixture, &setup.next, &archive);
    list.sequence += 1;
    fs::write(&setup.run.list_file, signed_envelope(&list)).unwrap();
    let updated = fetch_signed(&setup.run, &fixture, &setup.server);
    assert_eq!(updated["version"], fixture.newer_version);
    let models = setup.run.command(&["models", "list"], &[]);
    let stdout = String::from_utf8_lossy(&models.stdout);
    assert!(
        models.status.success() && stdout.replace('-', " ").contains("clifresh fixture next"),
        "{stdout}"
    );
    let current: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(
        current["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["model"] == "clifresh fixture next" && row["available"] == true }),
        "{stdout}"
    );
    // Simulate the interruption between publishing READY and publishing
    // the matching catalog. Listing must label the previous answer and
    // a retry must not fetch or install the program a second time.
    {
        let global = bind(setup.data());
        global
            .update("runtime-model-sources", fixture.id, None, &mut |row| {
                row.fields.insert(
                    "install_id".into(),
                    wefton_foundation::core_error::JsonValue::String(format!(
                        "{}:{}",
                        fixture.table_version,
                        sha256_hex(&table_script(&fixture))
                    )),
                );
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    let stale = setup.run.command(&["models", "list"], &[]);
    assert!(stale.status.success());
    let stale: serde_json::Value = serde_json::from_slice(&stale.stdout).unwrap();
    assert!(
        stale["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["model"] == "clifresh fixture next"
                && row["available"] == true
                && row["readWithVersion"] == fixture.table_version),
        "{stale}"
    );
    let again = fetch_signed(&setup.run, &fixture, &setup.server);
    assert_eq!(again["version"], fixture.newer_version);
    assert!(
        String::from_utf8_lossy(&setup.run.command(&["models", "list"], &[]).stdout)
            .contains("clifresh")
    );
    assert_eq!(setup.server.hits(ARCHIVE), 1);
}

#[test]
fn real_iso_clifresh_resident_runner_installs_signed_update() {
    use wefton_foundation::core_error::JsonValue;
    const LEADER: &str = "agent_33333333333333333333333333333333";
    let fixture = Setup::new(true, true);
    let data = fixture.data();
    let global = bind(data);
    let project = bind(&data.join("projects").join(PROJECT));
    put(
        &project,
        "leader-record",
        PROJECT,
        [("leaderId", JsonValue::String(LEADER.into()))],
    );
    use crate::harness::review_loop::text;
    use wefton_foundation::core_error::JsonNumber;
    put(
        &project,
        "agents",
        LEADER,
        [
            ("projectId", text(PROJECT)),
            ("role", text("leader")),
            ("status", text("IDLE")),
        ],
    );
    put(
        &project,
        "leases",
        PROJECT,
        [
            ("holderId", text(LEADER)),
            ("leaderId", text(LEADER)),
            ("expiresAt", text("2036-01-01T00:00:00.000Z")),
            ("epoch", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );
    let mut runner = fixture.start(false);
    runner.wait_for("install the newer signed Codex", || {
        ready_codex(data) != fixture.old_path
    });
    assert_eq!(fs::read(ready_codex(data)).unwrap(), fixture.next);
    assert_eq!(fixture.server.hits(LIST), 1);
    assert_eq!(fixture.server.hits(ARCHIVE), 1);
    runner.wait_for("discover models from the new version", || {
        global
            .get("model-policy", "policy")
            .unwrap()
            .is_some_and(|row| format!("{:?}", row.fields).contains("clifresh-fixture-next"))
    });
    let notices = || {
        wefton_state_ports::leader_inbox::peek(&project, PROJECT)
            .0
            .into_iter()
            .filter(|notice| notice.kind == "runtime_updated")
            .collect::<Vec<_>>()
    };
    let delivered = notices();
    assert_eq!(delivered.len(), 1, "{delivered:?}");
    assert!(
        delivered[0]
            .text
            .contains("openai.codex is ready at 0.200.0")
    );
    let leader_actor = format!("agent:{LEADER}");
    let heard = fixture.run.command(
        &[
            "wait",
            "--project",
            PROJECT,
            "--actor",
            &leader_actor,
            "--timeout",
            "1",
        ],
        &[],
    );
    assert!(heard.status.success(), "{heard:?}");
    assert_eq!(
        String::from_utf8_lossy(&heard.stdout)
            .matches("runtime_updated")
            .count(),
        1,
        "{heard:?}"
    );
    assert!(notices().is_empty());
    runner.wait_for("complete the next turn", || {
        project
            .list("reply-settlements", &|_| true)
            .is_ok_and(|rows| rows.len() == 1)
    });
    let trace = fs::read_to_string(data.join("repo").join(TRACE)).unwrap();
    assert!(
        trace.contains(r#""signed-fixture-version": "0.200.0""#),
        "{trace}"
    );
    drop(runner);

    let mut restarted = fixture.start(true);
    let pid = restarted.child.id();
    assert!(pid > 1);
    restarted.wait_for("become the restarted holder", || {
        holder_pid(&project) == Some(u64::from(pid))
    });
    thread::sleep(Duration::from_secs(1));
    assert!(notices().is_empty());
    assert_eq!(fixture.server.hits(LIST), 1);
    assert_eq!(fixture.server.hits(ARCHIVE), 1);
}

fn holder_pid(project: &dyn StorePort) -> Option<u64> {
    use wefton_foundation::core_error::JsonValue;
    let row = project.get("runner-control", PROJECT).unwrap();
    match row.as_ref().and_then(|row| row.fields.get("holder_pid")) {
        Some(JsonValue::Number(pid)) => pid.as_u64(),
        _ => None,
    }
}

#[test]
fn real_iso_clifresh_resident_runner_respects_cli_updates_off() {
    let fixture = Setup::new(false, true);
    let mut runner = fixture.start(true);
    let global = bind(fixture.data());
    let project = bind(&fixture.data().join("projects").join(PROJECT));
    runner.wait_for("record all four skipped update steps", || {
        [
            (
                &global as &dyn StorePort,
                "runner-runtime-schedule",
                "runtime-list",
            ),
            (&global, "runner-runtime-schedule", "runtime-updates"),
            (&project, "runner-maintenance", "runtime-models"),
        ]
        .into_iter()
        .all(|(store, collection, key)| {
            store.get(collection, key).unwrap().is_some_and(|row| {
                row.fields.contains_key("last_ok") && !row.fields.contains_key("retry_at")
            })
        })
    });
    assert_eq!(fixture.server.hits(LIST), 0);
    assert_eq!(fixture.server.hits(ARCHIVE), 0);
    assert_eq!(ready_codex(fixture.data()), fixture.old_path);
}

#[test]
fn real_iso_clifresh_resident_runner_backs_off_failed_install_across_restart() {
    let fixture = Setup::new(true, false);
    let data = fixture.data();
    let global = bind(data);
    let project = bind(&data.join("projects").join(PROJECT));
    let mut runner = fixture.start(true);
    // The runner reserves retry_at before its effects and re-records it
    // after the failed fetch. Waiting for the reservation alone observes
    // it before the fetch under load; the fetch attempt is awaited too.
    runner.wait_for("attempt the archive fetch and record the retry", || {
        fixture.server.hits(ARCHIVE) >= 1
            && global
                .get("runner-runtime-schedule", "runtime-updates")
                .unwrap()
                .is_some_and(|row| row.fields.contains_key("retry_at"))
    });
    assert_eq!(fixture.server.hits(ARCHIVE), 1);
    let failed = global
        .get("runner-runtime-schedule", "runtime-updates")
        .unwrap()
        .unwrap();
    assert!(failed.fields.contains_key("retry_at"));
    assert!(!failed.fields.contains_key("last_ok"));
    assert_eq!(ready_codex(data), fixture.old_path);
    drop(runner);

    let mut restarted = fixture.start(true);
    let pid = restarted.child.id();
    assert!(pid > 1);
    restarted.wait_for("become the restarted holder", || {
        holder_pid(&project) == Some(u64::from(pid))
    });
    thread::sleep(Duration::from_secs(1));
    assert_eq!(fixture.server.hits(ARCHIVE), 1);
    assert_eq!(
        global
            .get("runner-runtime-schedule", "runtime-updates")
            .unwrap()
            .unwrap()
            .version,
        failed.version
    );
}
