//! Sandbox limits part 2, red first: `project limits spaces` after a run says what
//! is true in plain words, through the installed binary.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::StatePorts;

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repo)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

struct Fixture {
    _guard: tempfile::TempDir,
    _root: PathBuf,
    repo: PathBuf,
    data: PathBuf,
    project: String,
}

impl Fixture {
    fn run(&self, args: &[&str]) -> Output {
        wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .current_dir(&self.repo)
            .env("WEFTON_LANG", "en")
            .args(args)
            .arg("--data-dir")
            .arg(&self.data)
            .output()
            .unwrap()
    }

    fn state(&self) -> Box<dyn StatePorts> {
        use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
        let store = open_file_store(FileStoreOptions {
            dir: self.data.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: self.data.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        });
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&self.data).unwrap();
        let creds =
            wefton_host_state::signin_store::host_credential_store(&self.data, vec![]).unwrap();
        Box::new(storage_state_ports(
            store,
            audit,
            Box::new(fs),
            Box::new(creds),
        ))
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn skip_unmapped_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(metadata) = std::fs::metadata("/usr") else {
        return false;
    };
    if metadata.uid() == 0 {
        return false;
    }
    let Ok(map) = std::fs::read_to_string("/proc/self/uid_map") else {
        return false;
    };
    map.lines().any(|line| {
        let mut fields = line.split_whitespace();
        match (fields.next(), fields.next()) {
            (Some(inside), Some(outside)) => inside != "0" || outside != "0",
            _ => false,
        }
    })
}

fn fixture() -> Fixture {
    let guard = tempfile::tempdir().unwrap();
    let root = guard.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("one.txt"), "one").unwrap();
    git(&repo, &["add", "one.txt"]);
    git(&repo, &["commit", "-qm", "one"]);
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["podman", "bwrap"] {
        let path = bin.join(name);
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
    }
    let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .current_dir(&repo)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .args([
            "--exact",
            "space_limits_acceptance::sandbox_test_support::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
        .env("WEFTON_TEST_SANDBOX_DATA", &data)
        .output()
        .unwrap();
    assert!(init.status.success(), "{}", stderr(&init));
    let open = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .current_dir(&repo)
        .env("WEFTON_LANG", "en")
        .args([
            "project",
            "open",
            "--actor",
            "human:test",
            "--name",
            "spaces",
            "--repo",
        ])
        .arg(&repo)
        .arg("--data-dir")
        .arg(&data)
        .output()
        .unwrap();
    assert!(open.status.success(), "{}", stderr(&open));
    let body: serde_json::Value = serde_json::from_slice(&open.stdout).unwrap();
    let project = body
        .get("id")
        .or_else(|| body.get("project").and_then(|project| project.get("id")))
        .and_then(|id| id.as_str())
        .unwrap()
        .to_string();
    Fixture {
        _guard: guard,
        _root: root,
        repo,
        data,
        project,
    }
}

fn insert_agent(fixture: &Fixture, id: &str, role: &str, worktree: Option<&str>) {
    let state = fixture.state();
    let mut fields = BTreeMap::new();
    fields.insert(
        "projectId".to_string(),
        JsonValue::String(fixture.project.clone()),
    );
    fields.insert("role".to_string(), JsonValue::String(role.into()));
    fields.insert("status".to_string(), JsonValue::String("IDLE".into()));
    fields.insert(
        "worktree".to_string(),
        worktree
            .map(|path| JsonValue::String(path.into()))
            .unwrap_or(JsonValue::Null),
    );
    let row = wefton_state_ports::store::InsertRecord {
        id: id.to_string(),
        fields,
    };
    let project_store = state.project_store(&fixture.project).unwrap();
    if project_store.insert("agents", &row).is_err() {
        state.store().insert("agents", &row).unwrap();
    }
}

fn num(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().try_into().unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// A closed launch row as `close_launch_row` writes it, with the stored
/// final peaks and the final read result.
#[allow(clippy::too_many_arguments)]
fn insert_closed_launch(
    fixture: &Fixture,
    space: &str,
    tree: &str,
    epoch: u64,
    memory_peak: Option<u64>,
    pids_peak: Option<u64>,
    breaches_known: bool,
) {
    let state = fixture.state();
    let mut fields = BTreeMap::from([
        ("spaceId".to_string(), text(space)),
        ("treeId".to_string(), text(tree)),
        ("launchEpoch".to_string(), num(epoch)),
        ("mechanism".to_string(), text("cgroup_scope")),
        ("coverage".to_string(), text("whole_space")),
        ("memoryValue".to_string(), text("6g")),
        ("memoryBytes".to_string(), num(6 * 1024 * 1024 * 1024)),
        ("memorySource".to_string(), text("role_default")),
        (
            "cpuCores".to_string(),
            JsonValue::Number(JsonNumber::Float(2.0)),
        ),
        ("cpuSource".to_string(), text("role_default")),
        ("cpuQuotaBp".to_string(), num(20000)),
        ("cpuMachineBp".to_string(), num(2500)),
        ("processesValue".to_string(), num(256)),
        ("processesUnit".to_string(), text("tasks")),
        ("processesSource".to_string(), text("role_default")),
        ("diskValue".to_string(), text("8g")),
        ("diskBytes".to_string(), num(8 * 1024 * 1024 * 1024)),
        ("diskSource".to_string(), text("role_default")),
        ("launchTimeoutMs".to_string(), num(30_000)),
        ("turnDeadlineMs".to_string(), num(6 * 60 * 60_000)),
        ("atMs".to_string(), num(now_ms().saturating_sub(600_000))),
        (
            "closedAtMs".to_string(),
            num(now_ms().saturating_sub(300_000)),
        ),
        ("closeReason".to_string(), text("turn_closed")),
        ("breachesKnown".to_string(), JsonValue::Bool(breaches_known)),
        ("finalMemoryMax".to_string(), num(6 * 1024 * 1024 * 1024)),
        ("finalCpuQuota".to_string(), num(200000)),
        ("finalCpuPeriod".to_string(), num(100000)),
        ("finalCpuUsedUsec".to_string(), num(12_000_000)),
        ("finalPidsMax".to_string(), num(256)),
    ]);
    if let Some(peak) = memory_peak {
        fields.insert("finalMemoryPeak".to_string(), num(peak));
    }
    if let Some(peak) = pids_peak {
        fields.insert("finalPidsPeak".to_string(), num(peak));
    }
    let id = wefton::space_inventory::launch_row_id(space, tree, epoch);
    let row = wefton_state_ports::store::InsertRecord { id, fields };
    let project_store = state.project_store(&fixture.project).unwrap();
    if project_store
        .insert(wefton::space_inventory::LAUNCHES, &row)
        .is_err()
    {
        state
            .store()
            .insert(wefton::space_inventory::LAUNCHES, &row)
            .unwrap();
    }
}

#[allow(clippy::too_many_arguments)]
fn insert_breach(
    fixture: &Fixture,
    space: &str,
    tree: &str,
    epoch: u64,
    resource: &str,
    limit: &str,
    observed: &str,
    at_ms: u64,
) {
    let state = fixture.state();
    let id = wefton::space_inventory::breach_id(&fixture.project, space, tree, epoch, resource);
    let fields = BTreeMap::from([
        ("spaceId".to_string(), text(space)),
        ("treeId".to_string(), text(tree)),
        ("launchEpoch".to_string(), num(epoch)),
        ("resource".to_string(), text(resource)),
        ("limitValue".to_string(), text(limit)),
        ("unit".to_string(), text("bytes")),
        ("observedValue".to_string(), text(observed)),
        ("enforcement".to_string(), text("hard_cap")),
        ("action".to_string(), text("stopped")),
        ("detectedBy".to_string(), text("kernel_counter")),
        ("atMs".to_string(), num(at_ms)),
    ]);
    let row = wefton_state_ports::store::InsertRecord { id, fields };
    let project_store = state.project_store(&fixture.project).unwrap();
    if project_store
        .insert(wefton::space_inventory::BREACHES, &row)
        .is_err()
    {
        state
            .store()
            .insert(wefton::space_inventory::BREACHES, &row)
            .unwrap();
    }
}

/// A stale usage file for a tree: sampled a minute ago, so the live view
/// withholds its values.
fn write_stale_usage(fixture: &Fixture, space: &str, tree: &str) {
    write_usage(fixture, space, tree, now_ms().saturating_sub(60_000));
}

fn write_usage(fixture: &Fixture, space: &str, tree: &str, sampled: u64) {
    let path = wefton_process::space_observe::usage_path(&fixture.data, space).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body = serde_json::json!({
        "schema": 1,
        "spaceId": space,
        "treeId": tree,
        "sampledAtMs": sampled,
        "memoryCurrent": 1_000_000,
        "memoryPeak": 2_000_000,
        "memoryMax": 6442450944u64,
        "cpuUsedUsec": 1000,
        "cpuThrottledUsec": 0,
        "cpuQuota": 200000,
        "cpuPeriod": 100000,
        "pidsCurrent": 3,
        "pidsPeak": 9,
        "pidsMax": 256,
        "oomKill": 0,
        "pidsMaxEvents": 0,
        "pidsAtCapSamples": 0,
        "killedFor": null,
        "cgroup": "/sys/fs/cgroup/wefton-bwrap-gone.scope",
    });
    std::fs::write(path, serde_json::to_string(&body).unwrap()).unwrap();
}

#[test]
fn real_iso_sandbox_limits_never_started_says_so_in_plain_words() {
    if skip_unmapped_root() {
        eprintln!("SKIP: unmapped root in the sandbox");
        return;
    }
    let fixture = fixture();
    insert_agent(&fixture, "agent_w1", "worker", None);
    let out = fixture.run(&["project", "limits", "spaces", "--project", &fixture.project]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("never started since the limits update"),
        "{text}"
    );
    assert!(text.contains("自限額更新後尚未啟動"), "{text}");
    assert!(
        !text.contains("not_applied") && !text.contains("launch_refused"),
        "{text}"
    );
}

#[test]
fn real_iso_sandbox_limits_closed_turn_keeps_fresh_peak_but_is_idle() {
    if skip_unmapped_root() {
        eprintln!("SKIP: unmapped root in the sandbox");
        return;
    }
    let fixture = fixture();
    insert_agent(&fixture, "agent_w1", "worker", None);
    insert_closed_launch(
        &fixture,
        "agent_w1",
        "tree_past",
        1,
        Some(2_000_000),
        Some(9),
        true,
    );
    write_usage(&fixture, "agent_w1", "tree_past", now_ms());
    let out = fixture.run(&[
        "project",
        "limits",
        "spaces",
        "--project",
        &fixture.project,
        "--json",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let body: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let row = &body["spaces"][0];
    assert_eq!(row["live"]["status"], "recorded");
    assert_eq!(row["live"]["memoryPeak"], 2_000_000);
    assert_eq!(row["state"], "idle");
    let text =
        stdout(&fixture.run(&["project", "limits", "spaces", "--project", &fixture.project]));
    assert!(text.contains("idle: no sandbox is running now"), "{text}");
}

#[test]
fn real_iso_sandbox_limits_closed_turn_shows_limits_peak_and_no_breach() {
    if skip_unmapped_root() {
        eprintln!("SKIP: unmapped root in the sandbox");
        return;
    }
    let fixture = fixture();
    insert_agent(&fixture, "agent_w1", "worker", None);
    insert_closed_launch(
        &fixture,
        "agent_w1",
        "tree_past",
        1,
        Some(3 * 1024 * 1024 * 1024),
        Some(41),
        true,
    );
    write_stale_usage(&fixture, "agent_w1", "tree_past");
    let out = fixture.run(&["project", "limits", "spaces", "--project", &fixture.project]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("no sandbox is running now"), "{text}");
    assert!(text.contains("目前沒有沙盒在運行"), "{text}");
    assert!(text.contains("last turn had limits"), "{text}");
    assert!(text.contains("used at most"), "{text}");
    assert!(text.contains("3.0 GiB"), "{text}");
    assert!(text.contains("last turn: no breach"), "{text}");
    assert!(text.contains("無違規"), "{text}");
    assert!(!text.contains("values withheld"), "{text}");
}

#[test]
fn real_iso_sandbox_limits_closed_turn_shows_one_breach_on_its_day() {
    if skip_unmapped_root() {
        eprintln!("SKIP: unmapped root in the sandbox");
        return;
    }
    let fixture = fixture();
    insert_agent(&fixture, "agent_w1", "worker", None);
    insert_closed_launch(
        &fixture,
        "agent_w1",
        "tree_past",
        1,
        Some(6 * 1024 * 1024 * 1024),
        Some(256),
        true,
    );
    write_stale_usage(&fixture, "agent_w1", "tree_past");
    // 2026-11-14 (UTC): the summary names the breach's day.
    insert_breach(
        &fixture,
        "agent_w1",
        "tree_past",
        1,
        "memory",
        "6g",
        "6.0 GiB",
        1_794_614_400_000,
    );
    let out = fixture.run(&["project", "limits", "spaces", "--project", &fixture.project]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("1 breach"), "{text}");
    assert!(text.contains("2026-11-14"), "{text}");
    assert!(!text.contains("values withheld"), "{text}");
}

#[test]
fn real_iso_sandbox_limits_closed_turn_without_final_read_says_unknown() {
    if skip_unmapped_root() {
        eprintln!("SKIP: unmapped root in the sandbox");
        return;
    }
    let fixture = fixture();
    insert_agent(&fixture, "agent_w1", "worker", None);
    insert_closed_launch(&fixture, "agent_w1", "tree_past", 1, None, None, false);
    write_stale_usage(&fixture, "agent_w1", "tree_past");
    let out = fixture.run(&["project", "limits", "spaces", "--project", &fixture.project]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("no sandbox is running now"), "{text}");
    assert!(text.contains("not recorded"), "{text}");
    assert!(text.contains("breaches not known"), "{text}");
    assert!(text.contains("final read failed"), "{text}");
}
