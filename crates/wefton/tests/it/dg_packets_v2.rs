#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::usage_records::UsageBinding;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue as V, WeftonError};
use wefton_state_ports::store::object_lease::{ObjectLeasePort, ObjectLiveness};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const OLD_MS: u64 = 1_577_836_800_000;
const PROJECT: &str = "project_00000000000000000000000000000b16";
const PROJECT_B: &str = "project_00000000000000000000000000000c17";

fn text(value: &str) -> V {
    V::String(value.into())
}

mod ports;
use ports::{NoAgents, OldClock};
#[path = "support/audit_watch.rs"]
mod audit_watch;

struct Scoped {
    inner: Arc<wefton_storage::st_store::StorageStatePorts>,
    pid: String,
}

impl StatePorts for Scoped {
    fn store(&self) -> &dyn StorePort {
        self.inner.project_store(&self.pid).expect("project store")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(project_id)
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data 包 test");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        println!("data dir: {}", root.display());
        std::fs::create_dir(root.join("locks")).unwrap();
        std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        for pid in [PROJECT, PROJECT_B] {
            std::fs::create_dir_all(root.join("projects").join(pid).join("locks")).unwrap();
        }
        let outside = temp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let outside = outside.canonicalize().unwrap();
        let fixture = Self {
            _temp: temp,
            root,
            outside,
        };
        fixture.register(PROJECT);
        fixture.register(PROJECT_B);
        fixture
    }

    fn state(&self) -> Arc<wefton_storage::st_store::StorageStatePorts> {
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&self.root).unwrap();
        let creds =
            wefton_host_state::signin_store::host_credential_store(&self.root, vec![]).unwrap();
        Arc::new(wefton_storage::st_store::storage_state_ports(
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: self.root.clone(),
                lock_timeout: Duration::from_secs(2),
                max_cache_bytes: 0,
            }),
            wefton_storage::st_audit_log::open_audit_log(
                wefton_storage::st_audit_log::AuditLogOptions {
                    file: self.root.join("audit.log"),
                    lock_timeout: Duration::from_secs(2),
                    max_segment_bytes: 5_000_000,
                },
            ),
            Box::new(fs),
            Box::new(creds),
        ))
    }

    fn scoped(&self, pid: &str) -> Arc<Scoped> {
        Arc::new(Scoped {
            inner: self.state(),
            pid: pid.into(),
        })
    }

    fn register(&self, pid: &str) {
        let state = self.state();
        let _ = state.store().insert(
            "projects",
            &InsertRecord {
                id: pid.into(),
                fields: [
                    ("name".into(), text("packets")),
                    ("createdAt".into(), text("2020-01-01T00:00:00.000Z")),
                ]
                .into(),
            },
        );
    }

    fn leases(&self) -> wefton_storage::st_store::object_lease::ObjectLeaseService {
        wefton::store_lease::open_store_lease_service(&self.root)
    }

    fn make_task(&self, pid: &str, terminal: bool) -> String {
        use wefton_messages::task_lifecycle::{
            TaskCreateRequest, cancel_task, create_task, task_lifecycle,
        };
        let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
        let tasks = task_lifecycle(
            self.scoped(pid),
            Arc::new(NoAgents),
            Arc::new(wefton_feature_ports::compose::service_handles(&graph)),
            Arc::new(OldClock),
        );
        let task = create_task(
            &tasks,
            &TaskCreateRequest {
                tier: None,
                project_id: pid.into(),
                actor: "human:test".into(),
                description: "packet fixture task".into(),
                acceptance_criteria: vec!["done".into()],
                dependencies: vec![],
                assignee_agent_id: None,
                directive_source: None,
                meta: None,
                hops_max: None,
                mod_snapshot: None,
            },
        )
        .unwrap();
        if terminal {
            cancel_task(&tasks, &task.id, "human:test").unwrap();
        }
        task.id
    }

    fn file_sources(&self, pid: &str, task: &str, review: &str, source_dir: &Path) {
        std::fs::create_dir_all(source_dir.join("snap")).unwrap();
        std::fs::write(source_dir.join("brief.txt"), b"brief text").unwrap();
        std::fs::write(source_dir.join("report.txt"), b"report text").unwrap();
        std::fs::write(source_dir.join("cons.txt"), b"constraints text").unwrap();
        std::fs::write(source_dir.join("snap").join("a.txt"), b"A").unwrap();
        std::fs::write(source_dir.join("snap").join("b.txt"), b"B").unwrap();
        let store = self.scoped(pid);
        let store = store.store();
        let source = |id: &str, file: &str, extra: Vec<(&str, V)>| {
            let mut fields: BTreeMap<String, V> = [(
                "path".into(),
                text(&source_dir.join(file).to_string_lossy()),
            )]
            .into();
            fields.extend(extra.into_iter().map(|(k, v)| (k.to_string(), v)));
            store
                .insert(
                    "review_sources",
                    &InsertRecord {
                        id: id.into(),
                        fields,
                    },
                )
                .unwrap();
        };
        source(&format!("brief-{review}"), "brief.txt", vec![]);
        source(&format!("cons-{review}"), "cons.txt", vec![]);
        source(
            &format!("report-{review}"),
            "report.txt",
            vec![
                ("task_id", text(task)),
                ("request_id", text("Q")),
                ("report_revision", V::Number(JsonNumber::Unsigned(2))),
                ("artifact_id", text("A")),
            ],
        );
        let entries = ["a.txt", "b.txt"]
            .iter()
            .map(|name| {
                V::Object([("path".into(), text(name)), ("mode".into(), text("100644"))].into())
            })
            .collect();
        store
            .insert(
                "review_snapshots",
                &InsertRecord {
                    id: review.into(),
                    fields: [
                        (
                            "root".into(),
                            text(&source_dir.join("snap").to_string_lossy()),
                        ),
                        ("entries".into(), V::Array(entries)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }

    fn publish_packet(&self, pid: &str, task: &str, review: &str, source_dir: &Path) -> PathBuf {
        self.file_sources(pid, task, review, source_dir);
        let leases = self.leases();
        let published = wefton_review::review::packet::publish(
            &wefton_review::review::packet::PacketInput::DispatchedTask {
                task_id: task.into(),
                request_id: "Q".into(),
                report_revision: 2,
                artifact_id: "A".into(),
                review_id: review.into(),
                round: 1,
                base_commit: "c0ffee".into(),
                brief_ref: format!("brief-{review}"),
                constraints_ref: format!("cons-{review}"),
                report_ref: format!("report-{review}"),
                prior_finding_refs: vec![],
                fix_scope_ref: None,
            },
            &PlatformDeadline {
                operation_id: "op".into(),
                phase: "packet".into(),
                remaining_ms: 60_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
            self.scoped(pid).as_ref(),
            &leases,
        )
        .unwrap();
        assert_eq!(
            published.path,
            source_dir.join(format!("packet-{review}-1"))
        );
        published.path
    }

    fn project_dir(&self, pid: &str) -> PathBuf {
        self.root.join("projects").join(pid)
    }

    fn row_exists_in(&self, pid: &str, packet: &str) -> bool {
        self.state()
            .project_store(pid)
            .unwrap()
            .get("review_packets", packet)
            .unwrap()
            .is_some()
    }

    fn row_exists(&self, packet: &str) -> bool {
        self.row_exists_in(PROJECT, packet)
    }

    fn maintenance_for(&self, pid: &str, extra: &[&str]) -> (Output, Vec<serde_json::Value>) {
        let output = crate::harness::ext::wefton_command()
            .arg("maintenance")
            .arg("--only")
            .arg("review-packets")
            .arg("--project")
            .arg(pid)
            .arg("--actor")
            .arg("human:test")
            .args(extra)
            .arg("--data-dir")
            .arg(&self.root)
            .output()
            .unwrap();
        let lines = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|line| {
                serde_json::from_str(line).unwrap_or_else(|_| {
                    panic!(
                        "{line} / stderr: {}",
                        String::from_utf8_lossy(&output.stderr)
                    )
                })
            })
            .collect();
        (output, lines)
    }

    fn maintenance(&self, extra: &[&str]) -> (Output, Vec<serde_json::Value>) {
        self.maintenance_for(PROJECT, extra)
    }

    fn spawn_maintenance(&self) -> wefton_process::test_guard::ChildGuard {
        let mut cmd = crate::harness::ext::wefton_command();
        cmd.arg("maintenance")
            .arg("--only")
            .arg("review-packets")
            .arg("--project")
            .arg(PROJECT)
            .arg("--actor")
            .arg("human:test")
            .arg("--data-dir")
            .arg(&self.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap()
    }

    fn output_lines(&self, output: &Output) -> Vec<serde_json::Value> {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|line| {
                serde_json::from_str(line).unwrap_or_else(|_| {
                    panic!(
                        "{line} / stderr: {}",
                        String::from_utf8_lossy(&output.stderr)
                    )
                })
            })
            .collect()
    }

    fn packets_part<'a>(&self, lines: &'a [serde_json::Value]) -> &'a serde_json::Value {
        lines
            .iter()
            .find(|line| line["part"] == "review-packets")
            .unwrap_or_else(|| panic!("no review-packets part in {lines:?}"))
    }

    fn lease_file(&self, record_id: &str) -> PathBuf {
        self.root
            .join("object-leases")
            .join(format!("{record_id}.lease"))
    }
}

fn entry_id(entry: &serde_json::Value) -> &str {
    entry["id"].as_str().unwrap_or("<missing id>")
}

fn entry_reason(entry: &serde_json::Value) -> &str {
    entry["reason"].as_str().unwrap_or("<missing reason>")
}

#[test]
fn dg_packets_v2_p1_eligible_packet_removed_row_last() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT, true);
    let dir = f.publish_packet(PROJECT, &task, "rev-p1", &f.project_dir(PROJECT));

    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["ok"], true, "{lines:?}");
    assert_eq!(part["removed"], 1, "{lines:?}");
    assert_eq!(part["kept"], 0, "{lines:?}");
    assert_eq!(part["skipped"], 0, "{lines:?}");
    assert_eq!(part["failed"], 0, "{lines:?}");
    assert_eq!(
        part["summary"], "review-packets: 1 removed, 0 kept / 審查封包：1 已移除，0 保留",
        "{lines:?}"
    );
    assert!(!f.row_exists("rev-p1-1"), "{lines:?}");
    assert!(!dir.exists(), "{dir:?}");
}

#[test]
fn dg_packets_v2_p2_other_project_open_packet_kept() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT_B, false);
    let dir = f.publish_packet(PROJECT_B, &task, "rev-p2", &f.root);

    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["ok"], true, "{lines:?}");
    assert_eq!(part["removed"], 0, "{lines:?}");
    assert_eq!(part["failed"], 0, "{lines:?}");
    assert!(part["kept"].as_u64().unwrap() >= 1, "{lines:?}");
    assert!(f.row_exists_in(PROJECT_B, "rev-p2-1"), "{lines:?}");
    assert!(dir.is_dir(), "{dir:?}");
}

#[test]
fn maintenance_preserves_another_projects_expired_packet_at_shared_root() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT_B, true);
    let packet = f.publish_packet(PROJECT_B, &task, "rev-scope-b", &f.root);

    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    assert!(packet.is_dir(), "{lines:?}");
    assert!(f.row_exists_in(PROJECT_B, "rev-scope-b-1"));
}

#[test]
fn maintenance_preserves_another_projects_packet_delete_receipt() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT_B, true);
    let packet = f.publish_packet(PROJECT_B, &task, "rev-scope-recovery", &f.root);
    let state = f.scoped(PROJECT_B);
    let store = state.store();
    let owner = store
        .get("review_packets", "rev-scope-recovery-1")
        .unwrap()
        .unwrap();
    std::fs::remove_dir_all(&packet).unwrap();
    store
        .insert(
            "packet-delete-receipts",
            &InsertRecord {
                id: "receipt-scope".into(),
                fields: BTreeMap::from([
                    ("actor".into(), text("human:test")),
                    ("root".into(), text(f.root.to_str().unwrap())),
                    (
                        "name".into(),
                        text(packet.file_name().unwrap().to_str().unwrap()),
                    ),
                    (
                        "ownerVersion".into(),
                        V::Number(JsonNumber::Unsigned(owner.version)),
                    ),
                ]),
            },
        )
        .unwrap();

    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    assert!(f.row_exists_in(PROJECT_B, "rev-scope-recovery-1"));

    let (output, lines) = f.maintenance_for(PROJECT_B, &[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    assert!(!f.row_exists_in(PROJECT_B, "rev-scope-recovery-1"));
}

#[test]
fn dg_packets_v2_p3_unowned_packet_dir_kept_and_reported() {
    let f = Fixture::new();
    let dir = f.project_dir(PROJECT).join("packet-ghost-1");
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["brief.md", "worker-report.md", "diff", "constraints.md"] {
        std::fs::write(dir.join(name), b"orphan payload").unwrap();
    }

    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["ok"], true, "{lines:?}");
    assert_eq!(part["removed"], 0, "{lines:?}");
    assert_eq!(part["failed"], 0, "{lines:?}");
    let unowned = part["keptUnowned"].as_array().unwrap();
    assert_eq!(unowned.len(), 1, "{lines:?}");
    assert_eq!(entry_id(&unowned[0]), "ghost-1", "{lines:?}");
    assert_eq!(entry_reason(&unowned[0]), "unowned", "{lines:?}");
    assert!(dir.is_dir(), "{dir:?}");
}

#[test]
fn dg_packets_v2_p4_unowned_staged_leftover_never_deleted() {
    let f = Fixture::new();
    let dir = f.project_dir(PROJECT).join("packet-old-9.staged-7");
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["brief.md", "worker-report.md", "diff", "constraints.md"] {
        std::fs::write(dir.join(name), b"staged leftover").unwrap();
    }

    for _ in 0..2 {
        let (output, lines) = f.maintenance(&[]);
        assert_eq!(output.status.code(), Some(0), "{lines:?}");
        let part = f.packets_part(&lines);
        assert_eq!(part["ok"], true, "{lines:?}");
        assert_eq!(part["removed"], 0, "{lines:?}");
        assert_eq!(part["failed"], 0, "{lines:?}");
        let unowned = part["keptUnowned"].as_array().unwrap();
        assert_eq!(unowned.len(), 1, "{lines:?}");
        assert_eq!(entry_id(&unowned[0]), "old-9", "{lines:?}");
        assert_eq!(entry_reason(&unowned[0]), "unowned_staged", "{lines:?}");
        assert!(dir.is_dir(), "{dir:?}");
    }
}

#[test]
fn dg_packets_v2_p5_blocked_removal_failed_then_retried() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT, true);
    let dir = f.publish_packet(PROJECT, &task, "rev-p5", &f.project_dir(PROJECT));
    let fifo = dir.join("fifo-block");
    let status = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(status.success(), "mkfifo failed: {status}");

    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(1), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["ok"], false, "{lines:?}");
    assert_eq!(part["removed"], 0, "{lines:?}");
    assert_eq!(part["failed"], 1, "{lines:?}");
    let failed = part["failedPackets"].as_array().unwrap();
    assert_eq!(failed.len(), 1, "{lines:?}");
    assert_eq!(entry_id(&failed[0]), "rev-p5-1", "{lines:?}");
    assert!(f.row_exists("rev-p5-1"), "{lines:?}");
    assert!(dir.is_dir(), "{dir:?}");

    std::fs::remove_file(&fifo).unwrap();
    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["removed"], 1, "{lines:?}");
    assert_eq!(part["failed"], 0, "{lines:?}");
    assert!(!f.row_exists("rev-p5-1"), "{lines:?}");
    assert!(!dir.exists(), "{dir:?}");
}

#[test]
fn dg_packets_v2_p6_replaced_packet_skipped_row_and_link_kept() {
    let f = Fixture::new();

    let trigger_task = f.make_task(PROJECT, true);
    let trigger_dir = f.publish_packet(PROJECT, &trigger_task, "rev-a-p6", &f.project_dir(PROJECT));
    let task = f.make_task(PROJECT, true);
    let dir = f.publish_packet(PROJECT, &task, "rev-p6", &f.project_dir(PROJECT));
    std::fs::write(f.outside.join("secret.txt"), b"do not touch").unwrap();

    let audit_lock = wefton_storage::st_store::acquire_file_lock(
        &f.root.join("audit.log.lock"),
        &wefton_state_ports::store::LockOptions {
            timeout: Duration::from_secs(10),
            stale_after: Duration::from_secs(5),
        },
    )
    .unwrap();
    let mut child = f.spawn_maintenance();

    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while trigger_dir.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("maintenance exited ({status}) before the trigger deletion started");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "trigger deletion never started"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    std::fs::remove_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(&f.outside, &dir).unwrap();
    drop(audit_lock);

    let output = child.wait_with_output().unwrap();
    let lines = f.output_lines(&output);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["ok"], true, "{lines:?}");
    assert_eq!(part["removed"], 1, "{lines:?}");
    assert_eq!(part["skipped"], 1, "{lines:?}");
    assert_eq!(part["failed"], 0, "{lines:?}");
    let skipped = part["skippedPackets"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{lines:?}");
    assert_eq!(entry_id(&skipped[0]), "rev-p6-1", "{lines:?}");
    assert_eq!(entry_reason(&skipped[0]), "escape", "{lines:?}");
    assert!(f.row_exists("rev-p6-1"), "{lines:?}");
    assert!(!f.row_exists("rev-a-p6-1"), "{lines:?}");
    assert!(!trigger_dir.exists(), "{trigger_dir:?}");
    assert!(
        dir.symlink_metadata().unwrap().file_type().is_symlink(),
        "{dir:?}"
    );
    assert_eq!(
        std::fs::read(f.outside.join("secret.txt")).unwrap(),
        b"do not touch"
    );
}

include!("dg_packets_v2/revalidation.rs");
