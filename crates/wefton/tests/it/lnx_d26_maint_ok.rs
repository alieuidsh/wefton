#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_foundation::core_error::{JsonNumber, JsonValue as V};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const PROJECT: &str = "project_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn text(value: &str) -> V {
    V::String(value.into())
}

fn days(n: i64) -> V {
    V::Number(JsonNumber::Signed(n))
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        std::fs::write(
            root.join("sandbox.json"),
            r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
        )
        .unwrap();
        std::fs::create_dir_all(root.join("projects").join(PROJECT).join("locks")).unwrap();
        let retention: BTreeMap<String, V> = [
            ("run_log_days", days(14)),
            ("temp_days", days(7)),
            ("reports_days", days(90)),
            ("reports_max_mb", days(200)),
            ("review_copies_retained_days", days(14)),
            ("review_copies_retained_max_mb", days(2048)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
        let policy = V::Object(BTreeMap::from([(
            "limits".into(),
            V::Object(BTreeMap::from([("retention".into(), V::Object(retention))])),
        )]));
        let store = open_file_store(FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: BTreeMap::from([
                        ("name".into(), text("lnx-d26")),
                        ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                        ("policy".into(), policy),
                    ]),
                },
            )
            .unwrap();
        let log = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 5_242_880,
        });
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "human:test",
            "test",
            &V::Null,
            &V::Null,
            &V::Null,
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        use wefton_state_ports::audit::AuditPort;
        log.append(&event, &mut |_| {}).unwrap();
        // A valid root database (as a finished setup leaves), and no project
        // database yet: the state the Ubuntu VM repro ran maintenance against.
        let root_db = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
        root_db
            .execute_batch("CREATE TABLE IF NOT EXISTS probe(v);")
            .unwrap();
        drop(root_db);
        let project_store = open_file_store(FileStoreOptions {
            dir: root.join("projects").join(PROJECT),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        for (id, role) in [("lead", "leader"), ("worker", "worker")] {
            project_store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: id.into(),
                        fields: BTreeMap::from([
                            ("projectId".into(), text(PROJECT)),
                            ("role".into(), text(role)),
                            ("status".into(), text("IDLE")),
                            ("name".into(), text(id)),
                            ("createdAt".into(), text("2026-01-02T00:00:00.000Z")),
                        ]),
                    },
                )
                .unwrap();
        }
        Self { _temp: temp, root }
    }

    fn context(&self) -> wefton_feature_ports::commands::GlobalContext {
        wefton_feature_ports::commands::GlobalContext {
            data_dir: self.root.clone(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        }
    }

    fn run_maintenance(&self) -> (wefton_cli::cli_output::ExitCode, Vec<serde_json::Value>) {
        let argv: Vec<String> = [
            "maintenance",
            "--only",
            "storage",
            "--actor",
            "human:test",
            "--project",
            PROJECT,
            "--data-dir",
            self.root.to_str().unwrap(),
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let mut out = Vec::new();
        let code = wefton::maintenance_command::maintenance(&argv, &self.context(), &mut out)
            .expect("maintenance handler");
        let lines = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        (code, lines)
    }

    fn project_dir(&self) -> PathBuf {
        self.root.join("projects").join(PROJECT)
    }

    fn remove_project_db(&self) {
        // Seeding through the file store creates the project sqlite file;
        // a just-opened project has none yet.
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(self.project_dir().join(format!("wefton.db{suffix}")));
        }
    }
}

fn storage_part(lines: &[serde_json::Value]) -> &serde_json::Value {
    lines
        .iter()
        .find(|line| line["part"] == "storage")
        .expect("storage part")
}

fn summary(lines: &[serde_json::Value]) -> &serde_json::Value {
    lines
        .iter()
        .find(|line| line.get("parts").is_some())
        .expect("summary line")
}

fn assert_no_error(value: &serde_json::Value, path: &str) {
    match value {
        serde_json::Value::Object(map) => {
            assert!(
                !map.contains_key("error"),
                "unexpected error at {path}: {value}"
            );
            for (key, entry) in map {
                assert_no_error(entry, &format!("{path}.{key}"));
            }
        }
        serde_json::Value::Array(items) => {
            for (index, entry) in items.iter().enumerate() {
                assert_no_error(entry, &format!("{path}[{index}]"));
            }
        }
        _ => {}
    }
}

#[test]
fn maintenance_without_project_database_reports_no_error() {
    let fixture = Fixture::new();
    fixture.remove_project_db();
    let project_db: &Path = &fixture.project_dir().join("wefton.db");
    assert!(
        !project_db.exists(),
        "fixture must start with no project db"
    );
    let (code, lines) = fixture.run_maintenance();
    assert_eq!(code, wefton_cli::cli_output::ExitCode::Success, "{lines:?}");
    assert_eq!(summary(&lines)["ok"], true, "{lines:?}");
    let storage = storage_part(&lines);
    assert_eq!(storage["ok"], true, "{lines:?}");
    let project_records = &storage["project_records"];
    assert_no_error(project_records, "project_records");
    assert_no_error(&storage["root_records"], "root_records");
    assert_eq!(
        project_records["compact"]["skipped"], "no_database",
        "missing project database must be reported as skipped with a reason: {lines:?}"
    );
}

#[test]
fn maintenance_with_unopenable_project_database_fails_the_run() {
    let fixture = Fixture::new();
    // Make the (valid) project database file read-only: the file store can
    // still read project records, but sqlite compaction opens the database
    // read-write and really fails. The root part succeeds, so a dishonest
    // "any part ok" aggregation would mask this failure.
    let project_db = fixture.project_dir().join("wefton.db");
    assert!(
        project_db.is_file(),
        "fixture seeding must create the project db"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&project_db, std::fs::Permissions::from_mode(0o444)).unwrap();
    }
    let (code, lines) = fixture.run_maintenance();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&project_db, std::fs::Permissions::from_mode(0o644));
    }
    assert_ne!(
        code,
        wefton_cli::cli_output::ExitCode::Success,
        "a failed compaction must make the exit non-zero: {lines:?}"
    );
    assert_eq!(summary(&lines)["ok"], false, "{lines:?}");
    let storage = storage_part(&lines);
    assert_eq!(storage["ok"], false, "{lines:?}");
    let compact_error = &storage["project_records"]["compact"]["error"];
    assert!(
        compact_error.is_object(),
        "the real compaction failure must stay visible: {lines:?}"
    );
}
