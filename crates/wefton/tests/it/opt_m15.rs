//! ACCEPTANCE:

// The measurement switches exist in test builds only.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]

use crate::harness::review_loop::*;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT_A: &str = "project_10000000000000000000000000000001";
const PROJECT_B: &str = "project_20000000000000000000000000000002";
const AGENT_A: &str = "agent_10000000000000000000000000000001";
const AGENT_B: &str = "agent_10000000000000000000000000000002";
const AGENT_C: &str = "agent_20000000000000000000000000000003";
const PROJECT_OB: &str = "project_90000000000000000000000000000009";
const FULL_LINE: &str = "full 12 state+execution+10ctors";
const FAST_LINE: &str = "fast 2 store+audit";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn bind(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn run(root: &Path, args: &[&str], extra: &[(&str, &str)]) -> Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args(args).arg("--data-dir").arg(root);
    for (key, value) in extra {
        command.env(key, value);
    }
    for key in ["WEFTON_ACTOR", "WEFTON_PROJECT_ID", "WEFTON_DATA_DIR"] {
        if extra.iter().all(|(name, _)| *name != key) {
            command.env_remove(key);
        }
    }
    command.output().unwrap()
}

fn armed_count(dir: &Path, name: &str) -> PathBuf {
    let count = dir.join(name);
    std::fs::write(&count, "").unwrap();
    count
}

fn count_lines(count: &Path) -> Vec<String> {
    std::fs::read_to_string(count)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn run_counted(root: &Path, args: &[&str], count: &Path, force_full: bool) -> Output {
    let path: &'static str = Box::leak(count.to_str().unwrap().to_owned().into_boxed_str());
    let mut extra = vec![("WEFTON_OPT_M15_COUNT", path)];
    if force_full {
        extra.push(("WEFTON_OPT_M15_FORCE_FULL", "1"));
    }
    run(root, args, &extra)
}

fn seed_projects(data: &Path) {
    let store = bind(data);
    put(
        &store,
        "projects",
        PROJECT_A,
        [
            ("name", text("alpha")),
            ("createdAt", text("2025-01-01T00:00:00.000Z")),
        ],
    );
    put(
        &store,
        "projects",
        PROJECT_B,
        [
            ("name", text("beta")),
            ("createdAt", text("2025-01-02T00:00:00.000Z")),
        ],
    );
}

fn seed_agents(data: &Path) {
    for (project, id, role, runtime) in [
        (PROJECT_A, AGENT_A, "worker", "openai.codex"),
        (PROJECT_A, AGENT_B, "leader", "anthropic.claude"),
        (PROJECT_B, AGENT_C, "worker", "openai.codex"),
    ] {
        let store = bind(&data.join("projects").join(project));
        let worktree = data.join(format!("worker-{id}"));
        put(
            &store,
            "agents",
            id,
            [
                ("projectId", text(project)),
                ("role", text(role)),
                ("name", text(role)),
                ("status", text("IDLE")),
                ("runtimePluginId", text(runtime)),
                ("modelId", text("fixture-model")),
                ("effort", text("high")),
                ("createdAt", text("2025-01-01T00:00:00.000Z")),
                (
                    "modelSelection",
                    JsonValue::Object(
                        [
                            ("model".to_string(), text("explicit")),
                            ("effort".to_string(), text("explicit")),
                        ]
                        .into(),
                    ),
                ),
                ("worktree", text(worktree.to_str().unwrap())),
            ],
        );
    }
}

fn seed_registry(data: &Path) {
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(
        data.join("runtimes/registry.json"),
        r#"{"version":1,"runtimes":[{"id":"example.tool","state":"READY","path":"/tmp/stub-codex"},{"id":"other.tool","state":"INSTALLED"}]}"#,
    )
    .unwrap();
}

fn seed_skills(data: &Path) {
    let store = bind(&data.join("projects").join(PROJECT_A));
    for (id, description) in [
        (
            "pdf",
            "assembles prompt tables; use when a task needs prompt tables",
        ),
        (
            "csv",
            "reads comma-separated values; use when a task needs csv rows",
        ),
    ] {
        // Beside the data folder, of which an agent sees nothing.
        let dir = data.with_extension("skills").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let body = format!("---\nname: {id}\ndescription: {description}\n---\n# {id}\nbody\n");
        std::fs::write(dir.join("SKILL.md"), &body).unwrap();
        let hash = wefton_skill_rules::format::version_hash(body.as_bytes(), &[]).unwrap();
        put(
            &store,
            "skills",
            id,
            [
                ("description", text(description)),
                ("folder", text(dir.to_str().unwrap())),
                ("hash", text(&hash)),
                ("approvedBy", text("human:test")),
            ],
        );
    }
}

fn seed_bootstrap(data: &Path) {
    std::fs::create_dir_all(data.join("locks")).unwrap();
    std::fs::create_dir_all(data.join("budget")).unwrap();
    for project in [PROJECT_A, PROJECT_B] {
        std::fs::create_dir_all(data.join("projects").join(project).join("locks")).unwrap();
    }
}

fn seed_limits(data: &Path) {
    let set = run(
        data,
        &[
            "project",
            "limits",
            "set",
            "retention.run_log_days=30",
            "--project",
            PROJECT_B,
            "--actor",
            "human:test",
        ],
        &[],
    );
    assert!(
        set.status.success(),
        "limits set seeds project B: {}",
        String::from_utf8_lossy(&set.stderr)
    );
}

fn seed_obligation(data: &Path, key: &str) {
    use wefton_state_ports::audit::sanitize_audit_event;
    use wefton_state_ports::store::{AuditObligation, AuditedChange, StatePorts};
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::storage_state_ports;
    let event_data =
        JsonValue::Object([("outboxKey".to_string(), JsonValue::String(key.to_string()))].into());
    let event = sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &event_data,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap();
    let crashed = storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 1,
        }),
        Box::new(filesystem),
        Box::new(credentials),
    );
    let outcome = crashed.store().commit_audited(
        &[AuditedChange::Insert {
            collection: "projects".into(),
            record: InsertRecord {
                id: PROJECT_OB.into(),
                fields: [
                    ("name".to_string(), text("obligation")),
                    ("createdAt".to_string(), text("2025-01-03T00:00:00.000Z")),
                ]
                .into(),
            },
        }],
        &[AuditObligation {
            key: key.into(),
            after_seq: 0,
            event,
        }],
    );
    assert!(outcome.is_err(), "the sabotaged audit refuses the append");
    assert!(
        crashed
            .store()
            .get("audit-obligations", key)
            .unwrap()
            .is_some(),
        "the obligation stays pending"
    );
}

fn obligation_state(data: &Path, key: &str) -> (bool, usize) {
    use wefton_state_ports::store::StatePorts;
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::storage_state_ports;
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap();
    let ports = storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        }),
        Box::new(filesystem),
        Box::new(credentials),
    );
    let pending = ports
        .store()
        .get("audit-obligations", key)
        .unwrap()
        .is_some();
    let logged = ports
        .audit()
        .read_since(0, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|record| {
            matches!(&record.data, JsonValue::Object(fields)
                if fields.get("outboxKey") == Some(&JsonValue::String(key.to_string())))
        })
        .count();
    (pending, logged)
}

fn normalize_live(stdout: &[u8]) -> String {
    let text = String::from_utf8(stdout.to_vec()).unwrap();
    let key = "\"resources\":\"";
    let start = text.find(key).expect("status carries resources") + key.len();
    let bytes = text.as_bytes();
    let mut end = start;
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
    assert!(end < bytes.len(), "the resources string terminates");
    let blanked = format!("{}<live>{}", &text[..start], &text[end..]);
    blank_live_number(
        &blank_live_number(&blanked, "\"freeBytes\":"),
        "\"freePercent\":",
    )
}

fn blank_live_number(text: &str, key: &str) -> String {
    let start = text.find(key).expect("the live key is present") + key.len();
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
        end += 1;
    }
    assert!(end > start, "a live number follows the key");
    assert!(
        text[end..].find(key).is_none(),
        "the live key occurs exactly once"
    );
    format!("{}0{}", &text[..start], &text[end..])
}

#[test]
fn opt_m15_status_fast_path() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    seed_projects(&data);
    seed_agents(&data);
    seed_registry(&data);
    seed_bootstrap(&data);
    seed_limits(&data);
    seed_obligation(&data, "audit.obligation/6131");
    let fast_count = armed_count(root.path(), "fast.log");
    let fast = run_counted(&data, &["status"], &fast_count, false);
    assert!(
        fast.status.success(),
        "fast status succeeds: {}",
        String::from_utf8_lossy(&fast.stderr)
    );
    assert_eq!(
        count_lines(&fast_count),
        [FAST_LINE],
        "status composes only the store and the audit log"
    );
    let (pending, logged) = obligation_state(&data, "audit.obligation/6131");
    assert!(!pending, "the fast path relays the pending obligation");
    assert_eq!(logged, 1, "the relayed event reaches the audit log once");
    let full_count = armed_count(root.path(), "full.log");
    let full = run_counted(&data, &["status"], &full_count, true);
    assert!(
        full.status.success(),
        "full status succeeds: {}",
        String::from_utf8_lossy(&full.stderr)
    );
    assert_eq!(
        count_lines(&full_count),
        [FULL_LINE],
        "the forced run composes the whole graph"
    );
    assert_eq!(fast.status, full.status, "fast and full exit alike");
    assert_eq!(
        normalize_live(&fast.stdout),
        normalize_live(&full.stdout),
        "fast and full status agree on every byte but the live sample"
    );
    let value: serde_json::Value = serde_json::from_slice(&fast.stdout).unwrap();
    assert_eq!(value["projects"], 3, "all seeded projects are counted");
    assert_eq!(value["plugins"], 2, "both registry entries are counted");
    assert!(
        value["retention"][PROJECT_A].is_object(),
        "project A resolves"
    );
    assert!(
        value["retention"][PROJECT_B].is_object(),
        "project B resolves"
    );
    assert!(
        value["retention"][PROJECT_OB].is_object(),
        "the obligation project resolves"
    );
    let quota = value["quota"].as_str().unwrap();
    assert!(
        quota.contains("openai.codex"),
        "bindings feed quota: {quota}"
    );
    assert!(
        quota.contains("anthropic.claude"),
        "both runtimes appear: {quota}"
    );
    assert!(value["storage"].is_object(), "storage is reported");
    let resources = value["resources"].as_str().unwrap();
    assert!(
        resources.contains("cpu"),
        "live resources render: {resources}"
    );
    assert!(
        resources.contains("disk"),
        "disk figures render: {resources}"
    );
    let (pending, logged) = obligation_state(&data, "audit.obligation/6131");
    assert!(!pending, "the obligation stays cleared");
    assert_eq!(logged, 1, "the full run appends no duplicate");
}

#[test]
fn opt_m15_each_reader_same_output() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    seed_projects(&data);
    seed_agents(&data);
    seed_registry(&data);
    seed_skills(&data);
    seed_bootstrap(&data);
    seed_limits(&data);
    let fast_count = armed_count(root.path(), "status-fast.log");
    let fast = run_counted(&data, &["status"], &fast_count, false);
    let full_count = armed_count(root.path(), "status-full.log");
    let full = run_counted(&data, &["status"], &full_count, true);
    assert!(fast.status.success() && full.status.success());
    assert_eq!(count_lines(&fast_count), [FAST_LINE]);
    assert_eq!(count_lines(&full_count), [FULL_LINE]);
    assert_eq!(fast.status, full.status);
    assert_eq!(normalize_live(&fast.stdout), normalize_live(&full.stdout));
    let task = "assembled prompt tables";
    let args = [
        "skill",
        "route",
        "--project",
        PROJECT_A,
        "--task",
        task,
        "--top",
        "3",
    ];
    let fast_count = armed_count(root.path(), "skill-fast.log");
    let fast = run_counted(&data, &args, &fast_count, false);
    let full_count = armed_count(root.path(), "skill-full.log");
    let full = run_counted(&data, &args, &full_count, true);
    assert!(
        fast.status.success(),
        "fast skill route succeeds: {}",
        String::from_utf8_lossy(&fast.stderr)
    );
    assert!(full.status.success());
    assert_eq!(count_lines(&fast_count), [FAST_LINE]);
    assert_eq!(count_lines(&full_count), [FULL_LINE]);
    assert_eq!(fast.status, full.status);
    assert_eq!(fast.stdout, full.stdout, "route lines are byte-identical");
    let lines: Vec<&str> = std::str::from_utf8(&fast.stdout).unwrap().lines().collect();
    assert_eq!(lines.len(), 1, "only the matching entry ranks");
    assert!(lines[0].starts_with("pdf | "), "the pack line ranks pdf");
    assert!(
        lines[0].contains("prompt, tables"),
        "the line says why: {}",
        lines[0]
    );
    for project in [PROJECT_A, PROJECT_B] {
        let args = ["project", "limits", "show", "--project", project];
        let fast_count = armed_count(root.path(), &format!("limits-fast-{project}.log"));
        let fast = run_counted(&data, &args, &fast_count, false);
        let full_count = armed_count(root.path(), &format!("limits-full-{project}.log"));
        let full = run_counted(&data, &args, &full_count, true);
        assert!(
            fast.status.success(),
            "fast limits show succeeds: {}",
            String::from_utf8_lossy(&fast.stderr)
        );
        assert!(full.status.success());
        assert_eq!(count_lines(&fast_count), [FAST_LINE]);
        assert_eq!(count_lines(&full_count), [FULL_LINE]);
        assert_eq!(fast.status, full.status);
        assert_eq!(fast.stdout, full.stdout, "limits show is byte-identical");
    }
    let show_a = run(
        &data,
        &["project", "limits", "show", "--project", PROJECT_A],
        &[],
    );
    assert!(
        show_a.status.success(),
        "limits show succeeds for the policyless project: {}",
        String::from_utf8_lossy(&show_a.stderr)
    );
    let text_a = String::from_utf8(show_a.stdout).unwrap();
    assert!(
        text_a.contains("\"memory\"")
            && text_a.contains("\"worker\"")
            && text_a.contains("6g")
            && text_a.contains("\"reviewer\"")
            && text_a.contains("2g"),
        "the policyless project shows default memory limits: {text_a}"
    );
    let show_b = run(
        &data,
        &["project", "limits", "show", "--project", PROJECT_B],
        &[],
    );
    assert!(
        String::from_utf8(show_b.stdout).unwrap().contains("30"),
        "the seeded override is shown"
    );
}

#[test]
fn opt_m15_missing_dir_falls_back() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    assert!(!data.join("locks").exists(), "no bootstrap dirs are seeded");
    let attempt_count = armed_count(root.path(), "attempt.log");
    let attempt = run_counted(&data, &["status"], &attempt_count, false);
    assert!(
        attempt.status.success(),
        "the fallback succeeds: {}",
        String::from_utf8_lossy(&attempt.stderr)
    );
    assert_eq!(
        count_lines(&attempt_count),
        ["declined bootstrap", FULL_LINE],
        "the fast path declines before opening anything, then the full graph runs"
    );
    assert!(data.join("locks").is_dir(), "the full path creates locks");
    assert!(data.join("budget").is_dir(), "the full path creates budget");
    let full_count = armed_count(root.path(), "full.log");
    let full = run_counted(&data, &["status"], &full_count, true);
    assert!(full.status.success());
    assert_eq!(count_lines(&full_count), [FULL_LINE]);
    assert_eq!(attempt.status, full.status);
    assert_eq!(
        normalize_live(&attempt.stdout),
        normalize_live(&full.stdout),
        "the fallback output matches the full path"
    );
}

#[test]
fn opt_m15_writer_full_graph() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    seed_projects(&data);
    seed_bootstrap(&data);

    let count = armed_count(root.path(), "writer.log");
    let set = run_counted(
        &data,
        &[
            "project",
            "limits",
            "set",
            "retention.run_log_days=30",
            "--project",
            PROJECT_A,
            "--actor",
            "human:test",
        ],
        &count,
        false,
    );
    assert!(
        set.status.success(),
        "limits set succeeds: {}",
        String::from_utf8_lossy(&set.stderr)
    );
    assert_eq!(
        count_lines(&count),
        [FULL_LINE],
        "a writer still composes the whole graph"
    );
    assert!(
        String::from_utf8(set.stdout).unwrap().contains("30"),
        "the write lands"
    );
}

#[test]
fn opt_m15_read_error_falls_back() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    put(&bind(&data), "projects", PROJECT_A, []);
    seed_bootstrap(&data);
    let attempt_count = armed_count(root.path(), "attempt.log");
    let attempt = run_counted(&data, &["status"], &attempt_count, false);
    assert!(
        !attempt.status.success(),
        "the corrupt row fails the command"
    );
    assert_eq!(
        count_lines(&attempt_count),
        ["declined read", FULL_LINE],
        "a failed fast read declines, then the full graph runs"
    );
    let full_count = armed_count(root.path(), "full.log");
    let full = run_counted(&data, &["status"], &full_count, true);
    assert_eq!(count_lines(&full_count), [FULL_LINE]);
    assert_eq!(attempt.status, full.status, "both paths exit alike");
    assert_eq!(
        attempt.stderr, full.stderr,
        "both paths report the same error"
    );
}

#[test]
fn opt_m15_symlink_bootstrap_falls_back() {
    check_symlink_bootstrap("budget", &[FULL_LINE]);
}

#[test]
fn opt_m15_symlink_locks_refused_before_composition_finishes() {
    check_symlink_bootstrap("locks", &[]);
}

fn check_symlink_bootstrap(name: &str, composed: &[&str]) {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().canonicalize().unwrap().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    seed_projects(&data);
    seed_registry(&data);
    seed_bootstrap(&data);
    std::fs::remove_dir(data.join(name)).unwrap();
    let outside = root.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, data.join(name)).unwrap();
    let attempt_count = armed_count(root.path(), "symlink.log");
    let attempt = run_counted(&data, &["status"], &attempt_count, false);
    assert!(
        !attempt.status.success(),
        "the symlinked bootstrap dir fails the command"
    );
    assert_eq!(
        count_lines(&attempt_count),
        [&["declined bootstrap"][..], composed].concat(),
        "the fast path declines on the symlink before falling back"
    );
    let full_count = armed_count(root.path(), "symlink-full.log");
    let full = run_counted(&data, &["status"], &full_count, true);
    assert!(!full.status.success(), "the full path refuses the symlink");
    assert_eq!(count_lines(&full_count), composed);
    assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
    assert_eq!(attempt.status, full.status, "both paths exit alike");
    assert_eq!(
        attempt.stderr, full.stderr,
        "both paths report the same boundary error"
    );
    let stderr = String::from_utf8(attempt.stderr.clone()).unwrap();
    assert!(
        stderr.contains(&*data.join(name).to_string_lossy())
            && stderr.contains("links are refused"),
        "the refusal names the link and why it was refused: {stderr}"
    );
    assert!(
        stderr.contains("EUNSAFE"),
        "the refusal carries EUNSAFE: {stderr}"
    );
}

#[test]
fn opt_m15_unclassified_full_graph() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    seed_projects(&data);
    seed_bootstrap(&data);
    let count = armed_count(root.path(), "unclassified.log");
    let status = run_counted(
        &data,
        &["runner", "status", "--project", PROJECT_A],
        &count,
        false,
    );
    assert_eq!(
        count_lines(&count),
        [FULL_LINE],
        "an unclassified command composes the whole graph"
    );
    assert!(
        status.status.success(),
        "runner status succeeds: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}
