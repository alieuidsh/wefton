//! ACCEPTANCE:
#![cfg(any(target_os = "linux", windows))]

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use wefton_cli::compose::{ServiceSet, compose};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_maintenance::ops_maintenance::{
    MaintenanceCoordinator, MaintenancePassRequest, MaintenancePassResult, maintenance_coordinator,
    run_scheduled_maintenance_pass,
};
use wefton_maintenance::ops_maintenance_steps::{
    MaintenanceRunRequest, default_steps, run_maintenance,
};
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT: &str = "project_41000000000000000000000000000001";
const OTHER: &str = "project_41000000000000000000000000000002";
const IDLE: &str = "agent_41000000000000000000000000000001";
const ACTIVE: &str = "agent_41000000000000000000000000000002";
const DAY: Duration = Duration::from_secs(86_400);
const ENTRY_CAP: usize = 1024;
const NAME_CAP: usize = 128 * 1024;
const SIDECAR_CAP: usize = 16 * 1024;
const OLD_RUN: &str = "runs/run_11111111111111111111111111111111.log";

struct Fixture {
    services: ServiceSet,
    root: tempfile::TempDir,
    now: SystemTime,
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(fields.map(|(key, value)| (key.into(), value)).into())
}

fn put<const N: usize>(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: [(&str, JsonValue); N],
) {
    let JsonValue::Object(fields) = object(fields) else {
        unreachable!()
    };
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

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_path_buf();
        for directory in ["locks", "budget", "projects"] {
            fs::create_dir(path.join(directory)).unwrap();
        }
        #[cfg(target_os = "linux")]
        fs::write(path.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        let context = GlobalContext {
            data_dir: path,
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: if cfg!(windows) { "win32" } else { "linux" }.into(),
        };
        let services = compose(&wefton::n01_service_factories(), &context, None)
            .unwrap_or_else(|error| panic!("production compose failed: {:?}", error.cause));
        let state = &services.state_inputs().unwrap().state;
        let number = |value| JsonValue::Number(JsonNumber::Unsigned(value));
        for project in [PROJECT, OTHER] {
            put(
                state.store(),
                "projects",
                project,
                [
                    ("name", text(project)),
                    ("createdAt", text("2026-01-01T00:00:00.000Z")),
                    (
                        "policy",
                        object([(
                            "limits",
                            object([(
                                "retention",
                                object([
                                    ("run_log_days", number(2)),
                                    ("reports_days", number(30)),
                                    ("reports_max_mb", number(1)),
                                ]),
                            )]),
                        )]),
                    ),
                ],
            );
        }
        let project_store = state.project_store(PROJECT).unwrap();
        for id in [IDLE, ACTIVE] {
            put(
                project_store,
                "agents",
                id,
                [
                    ("projectId", text(PROJECT)),
                    ("status", text("IDLE")),
                    ("role", text("worker")),
                ],
            );
        }
        put(
            project_store,
            "runs",
            "active-maintenance-fixture",
            [
                ("projectId", text(PROJECT)),
                ("agentId", text(ACTIVE)),
                ("status", text("running")),
            ],
        );
        Self {
            services,
            root,
            now: SystemTime::now(),
        }
    }

    fn file(&self, relative: &str, bytes: &[u8], age_days: u32) -> PathBuf {
        let path = self.root.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = fs::File::create(&path).unwrap();
        std::io::Write::write_all(&mut file, bytes).unwrap();
        file.set_modified(self.now - DAY * age_days).unwrap();
        path
    }

    fn sidecar(project: &str, agent: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "projectId": project,
            "agentId": agent,
            "state": "done"
        }))
        .unwrap()
    }

    fn run_log(&self, relative: &str, project: &str, agent: &str, age_days: u32) -> PathBuf {
        let path = self.file(relative, b"recorded output", age_days);
        fs::write(path.with_extension("json"), Self::sidecar(project, agent)).unwrap();
        path
    }

    fn coordinator(&self) -> MaintenanceCoordinator {
        let state = self.services.state_inputs().unwrap();
        let execution = self.services.execution_inputs().unwrap();
        let handles = self.services.handles();
        maintenance_coordinator(
            state.state.clone(),
            execution.process.clone(),
            handles.clone(),
            (
                handles.clone(),
                handles.clone(),
                execution.probe.clone(),
                handles.clone(),
            ),
            handles.clone(),
            handles.clone(),
            handles,
            execution.clock.clone(),
        )
    }

    fn pass(&self) -> Result<MaintenancePassResult, WeftonError> {
        run_scheduled_maintenance_pass(
            &self.coordinator(),
            &MaintenancePassRequest {
                data_dir: self.services.state_inputs().unwrap().data_dir.clone(),
                project_id: PROJECT.into(),
                actor: "system:maintenance".into(),
                apply_models: false,
                now: self.now,
            },
        )
    }
}

fn assert_reason(error: &WeftonError, code: ErrorCode, reason: &str, en: &str, zh: &str) {
    assert_eq!(error.code, code, "{error:?}");
    assert_eq!(error.details.get("reason"), Some(&text(reason)));
    assert!(error.message.contains(en), "{error:?}");
    assert!(error.message.contains(zh), "{error:?}");
}

#[test]
fn scheduled_pass_prunes_owned_disk_data_and_preserves_other_projects_and_logins() {
    let fixture = Fixture::new();
    let expired_run = fixture.run_log(OLD_RUN, PROJECT, IDLE, 5);
    let live_run = fixture.run_log(
        "runs/run_22222222222222222222222222222222.log",
        PROJECT,
        ACTIVE,
        5,
    );
    let current_run = fixture.run_log(
        "runs/run_33333333333333333333333333333333.log",
        PROJECT,
        IDLE,
        0,
    );
    let foreign_run = fixture.run_log(
        "runs/run_44444444444444444444444444444444.log",
        OTHER,
        IDLE,
        5,
    );
    let expired_report = fixture.file(
        &format!("reports/{PROJECT}/old.md"),
        &vec![b'o'; 600_000],
        5,
    );
    let current_report = fixture.file(
        &format!("reports/{PROJECT}/current.md"),
        &vec![b'c'; 600_000],
        0,
    );
    let foreign_report = fixture.file(&format!("reports/{OTHER}/old.md"), &vec![b'f'; 600_000], 6);
    let login = fixture.file("logins/codex/auth.json", b"login fixture", 50);
    let credential_path = if cfg!(windows) {
        "credentials/credentials.json"
    } else {
        "credentials.json"
    };
    let credentials = fixture.file(credential_path, b"credential fixture", 50);
    let temp_login = fixture.run_log("temp/login.cache", PROJECT, IDLE, 50);

    let result = run_maintenance(
        &fixture.coordinator(),
        None,
        &MaintenanceRunRequest {
            data_dir: fixture.services.state_inputs().unwrap().data_dir.clone(),
            project_id: Some(PROJECT.into()),
            actor: "system:runner".into(),
            apply_models: false,
            dry_run: false,
            kinds: Vec::new(),
            agent_ids: None,
            force: false,
            only: vec!["prune".into()],
            now: fixture.now,
        },
        &default_steps(),
    )
    .unwrap();
    assert!(result.ok(), "{result:?}");
    assert!(
        foreign_report.exists(),
        "another project's report survives scheduled pruning"
    );
    assert_eq!(
        result.parts[0].outcome.fields.get("pruned"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
    );
    assert!(
        expired_report.exists(),
        "scheduled cleanup leaves even over-limit reports alone"
    );
    assert!(!expired_run.exists(), "the expired idle run is deleted");
    for file in [
        current_report,
        live_run,
        current_run,
        foreign_run,
        temp_login,
    ] {
        assert!(file.exists(), "scheduled pruning must retain {file:?}");
    }
    assert_eq!(fs::read(login).unwrap(), b"login fixture");
    assert_eq!(fs::read(credentials).unwrap(), b"credential fixture");
}

#[test]
fn unreadable_liveness_evidence_refuses_the_entire_pass() {
    use wefton_maintenance::ops_schedule::{LastPass, last_completed_pass_at};

    let fixture = Fixture::new();
    let state = &fixture.services.state_inputs().unwrap().state;
    let last_pass = || last_completed_pass_at(state.store(), state.audit(), PROJECT).unwrap();
    let eligible = fixture.run_log(OLD_RUN, PROJECT, IDLE, 5);
    let blocked = fixture.file(
        "runs/run_55555555555555555555555555555555.log",
        b"still here",
        5,
    );
    let evidence = blocked.with_extension("json");
    fs::create_dir(&evidence).unwrap();
    assert!(fs::read(&evidence).is_err());
    let report = fixture.file(&format!("reports/{PROJECT}/old.md"), b"report", 40);

    // The pass cannot record completion, but verified logs still make progress.
    assert_reason(
        &fixture.pass().unwrap_err(),
        ErrorCode::IoError,
        "retention_evidence_unreadable",
        "could not verify eligibility",
        "無法驗證清理資格",
    );
    assert_eq!(last_pass(), LastPass::NoneInCompleteHistory);
    assert!(!eligible.exists());
    assert!(eligible.with_extension("json").exists());
    assert_eq!(fs::read(&blocked).unwrap(), b"still here");
    assert!(evidence.is_dir());
    assert!(report.exists());

    fs::remove_dir(&evidence).unwrap();
    fs::write(&evidence, Fixture::sidecar(PROJECT, IDLE)).unwrap();
    let retry = fixture.pass().unwrap().retention.unwrap().data;
    assert_eq!(retry.counts["runs.pruned"].records, 1);
    assert!(!blocked.exists());
    assert!(evidence.exists());
    assert!(report.exists());
    assert!(matches!(last_pass(), LastPass::Found(_)));
}

#[test]
fn entry_inventory_over_the_limit_prunes_oldest_first_and_converges() {
    let fixture = Fixture::new();
    let eligible = fixture.run_log(OLD_RUN, PROJECT, IDLE, 5);
    for index in 0..ENTRY_CAP - 2 {
        fixture.file(&format!("replies/keep-{index}.json"), b"", 0);
    }
    let over_cap = fixture.file("temp/extra.json", b"", 0);

    // Past the entry cap the pass still removes a bounded oldest-first
    // batch instead of failing with zero removed.
    let result = fixture.pass().unwrap().retention.unwrap().data;
    assert_eq!(result.counts["runs.pruned"].records, 1);
    assert!(
        !eligible.exists(),
        "eligible data goes even when the inventory is over its cap"
    );
    assert!(over_cap.exists(), "young data stays");

    fs::remove_file(over_cap).unwrap();
    fixture.pass().unwrap();
}

#[test]
fn scheduled_pass_over_the_scan_cap_prunes_oldest_first_and_converges() {
    let fixture = Fixture::new();
    for index in 0..520 {
        let log = fixture.run_log(&format!("runs/run_{index:032x}.log"), PROJECT, IDLE, 90);
        // The helper writes the sidecar fresh; age it too, so the test
        // proves aged sidecars still stay: evidence is never eligible.
        let json = log.with_extension("json");
        fs::File::options()
            .write(true)
            .open(&json)
            .unwrap()
            .set_modified(fixture.now - DAY * 90)
            .unwrap();
    }
    let young = fixture.run_log(
        "runs/run_66666666666666666666666666666666.log",
        PROJECT,
        IDLE,
        0,
    );
    let old_sidecar = fixture
        .root
        .path()
        .join("runs/run_00000000000000000000000000000000.json");
    let old_log = fixture
        .root
        .path()
        .join("runs/run_00000000000000000000000000000000.log");
    assert_eq!(runs_files(&fixture), 521 * 2);

    for pass in 0..8 {
        let result = fixture.pass().unwrap().retention.unwrap().data;
        if pass == 0 {
            assert!(
                result.counts["runs.pruned"].records > 0,
                "the first pass past the cap makes progress"
            );
        }
        if runs_files(&fixture) == 522 {
            break;
        }
    }
    assert_eq!(runs_files(&fixture), 522);
    assert!(!old_log.exists(), "the old log goes");
    assert!(old_sidecar.exists(), "its aged sidecar stays");
    assert!(young.exists());
}

fn runs_files(fixture: &Fixture) -> usize {
    fs::read_dir(fixture.root.path().join("runs"))
        .unwrap()
        .count()
}

#[test]
fn name_inventory_over_the_limit_prunes_oldest_first_and_converges() {
    let fixture = Fixture::new();
    let eligible = fixture.run_log(OLD_RUN, PROJECT, IDLE, 5);
    let mut remaining = NAME_CAP
        - "run_11111111111111111111111111111111.log".len()
        - "run_11111111111111111111111111111111.json".len();
    for index in 0..remaining / 240 {
        let stem = format!("{index:04}{}", "x".repeat(231));
        fixture.file(&format!("replies/{stem}.json"), b"", 0);
        remaining -= 240;
    }
    let at_cap = fixture.file(&format!("temp/{}.json", "x".repeat(remaining - 5)), b"", 0);
    let over_cap = fixture.file("temp/extra.json", b"", 0);

    let result = fixture.pass().unwrap().retention.unwrap().data;
    assert_eq!(result.counts["runs.pruned"].records, 1);
    assert!(
        !eligible.exists(),
        "eligible data goes even when names are over their cap"
    );
    fs::remove_file(over_cap).unwrap();

    fixture.pass().unwrap();
    assert!(at_cap.exists());
}

#[test]
fn sidecar_payload_requires_a_complete_read_within_its_limit() {
    let fixture = Fixture::new();
    let eligible = fixture.run_log(OLD_RUN, PROJECT, IDLE, 5);
    let mut padded = Fixture::sidecar(PROJECT, IDLE);
    padded.resize(SIDECAR_CAP + 1, b' ');
    fs::write(eligible.with_extension("json"), &padded).unwrap();

    let outcome = fixture.pass();
    assert!(
        eligible.exists(),
        "oversized liveness evidence must leave eligible data in place"
    );
    assert_reason(
        &outcome.unwrap_err(),
        ErrorCode::IoError,
        "retention_evidence_unreadable",
        "could not verify eligibility",
        "無法驗證清理資格",
    );
    padded.pop();
    fs::write(eligible.with_extension("json"), &padded).unwrap();

    fixture.pass().unwrap();
    assert!(!eligible.exists());
}
