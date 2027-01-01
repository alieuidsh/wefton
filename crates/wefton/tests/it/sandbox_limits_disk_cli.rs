//! Sandbox limits part 3, red first: the disk figure counts everything the
//! agent's sandbox can fill on the host disk, through the installed binary.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
use wefton_foundation::core_error::JsonValue;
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

/// Scratch that cleans itself up. The kept build slot refuses tmpfs, so
/// every fixture here lives next to the test binary, on a real disk.
struct DiskGuard(PathBuf);

impl Drop for DiskGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Fixture {
    _guard: DiskGuard,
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

fn on_disk_root(label: &str) -> PathBuf {
    let mut base = std::env::current_exe().unwrap();
    base.pop();
    if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
        base.pop();
        base.pop();
    }
    let dir = base.join(format!(
        "wefton-sandbox_limits-disk-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn fixture(label: &str) -> Fixture {
    let root = on_disk_root(label);
    let guard = DiskGuard(root.clone());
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

/// Allocate `bytes` of real blocks instantly: the walk charges allocated
/// bytes, so a sparse file would read as nearly zero.
fn allocate(path: &Path, bytes: u64) {
    use std::os::fd::AsFd;
    let file = std::fs::File::create(path).unwrap();
    rustix::fs::fallocate(file.as_fd(), rustix::fs::FallocateFlags::empty(), 0, bytes).unwrap();
    file.sync_all().unwrap();
}

#[test]
fn real_iso_sandbox_limits_disk_reports_kept_builds_outside_seat_total() {
    if skip_unmapped_root() {
        eprintln!("SKIP: unmapped root in the sandbox");
        return;
    }
    let fixture = fixture("counts");
    let worktree = fixture._root.join("wt");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(worktree.join("file.bin"), vec![0xABu8; 1 << 20]).unwrap();
    insert_agent(
        &fixture,
        "agent_w1",
        "worker",
        Some(worktree.to_str().unwrap()),
    );
    let slot =
        wefton_host_state::cargo_targets::prepare(&fixture.data, &fixture.project, &worktree)
            .unwrap();
    std::fs::write(slot.path().join("lib.rmeta"), vec![0xCDu8; 2 << 20]).unwrap();
    let out = fixture.run(&["project", "limits", "spaces", "--project", &fixture.project]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    let disk_line = text
        .lines()
        .find(|line| line.contains("agent_w1") && line.contains(" disk "))
        .unwrap_or("")
        .to_string();
    assert!(disk_line.contains("work 1.0 MiB"), "{text}");
    assert!(disk_line.contains("kept_builds 2.0 MiB"), "{text}");
    assert!(disk_line.contains("live 1.0 MiB"), "{text}");
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn num(value: u64) -> JsonValue {
    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().try_into().unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// A closed launch row as `close_launch_row` writes it.
fn insert_closed_launch(fixture: &Fixture, space: &str, tree: &str) {
    let state = fixture.state();
    let fields = BTreeMap::from([
        ("spaceId".to_string(), text(space)),
        ("treeId".to_string(), text(tree)),
        ("launchEpoch".to_string(), num(1)),
        ("mechanism".to_string(), text("cgroup_scope")),
        ("coverage".to_string(), text("whole_space")),
        ("memoryValue".to_string(), text("6g")),
        ("memoryBytes".to_string(), num(6 * 1024 * 1024 * 1024)),
        ("memorySource".to_string(), text("role_default")),
        ("cpuSource".to_string(), text("role_default")),
        ("cpuQuotaBp".to_string(), num(20000)),
        ("cpuMachineBp".to_string(), num(2500)),
        ("processesValue".to_string(), num(256)),
        ("processesUnit".to_string(), text("tasks")),
        ("processesSource".to_string(), text("role_default")),
        ("diskValue".to_string(), text("8g")),
        ("diskBytes".to_string(), num(8 * 1024 * 1024 * 1024)),
        ("diskSource".to_string(), text("role_default")),
        ("atMs".to_string(), num(now_ms().saturating_sub(600_000))),
        (
            "closedAtMs".to_string(),
            num(now_ms().saturating_sub(300_000)),
        ),
        ("closeReason".to_string(), text("turn_closed")),
        ("breachesKnown".to_string(), JsonValue::Bool(true)),
    ]);
    let id = wefton::space_inventory::launch_row_id(space, tree, 1);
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

fn insert_disk_breach(fixture: &Fixture, space: &str, tree: &str) {
    let state = fixture.state();
    let id = wefton::space_inventory::breach_id(&fixture.project, space, tree, 1, "disk");
    let fields = BTreeMap::from([
        ("spaceId".to_string(), text(space)),
        ("treeId".to_string(), text(tree)),
        ("launchEpoch".to_string(), num(1)),
        ("resource".to_string(), text("disk")),
        ("limitValue".to_string(), text("8g")),
        ("unit".to_string(), text("bytes")),
        ("observedValue".to_string(), text("8.1 GiB")),
        ("enforcement".to_string(), text("hard_cap")),
        ("action".to_string(), text("stopped")),
        ("detectedBy".to_string(), text("supervisor")),
        ("atMs".to_string(), num(now_ms().saturating_sub(300_000))),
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

fn write_stale_usage(fixture: &Fixture, space: &str, tree: &str) {
    let path = wefton_process::space_observe::usage_path(&fixture.data, space).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let sampled = now_ms().saturating_sub(60_000);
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
        "killedFor": "disk",
        "cgroup": "/sys/fs/cgroup/wefton-bwrap-gone.scope",
    });
    std::fs::write(path, serde_json::to_string(&body).unwrap()).unwrap();
}

#[test]
fn real_iso_sandbox_limits_disk_stop_ends_turn_with_reason_and_command() {
    if skip_unmapped_root() {
        eprintln!("SKIP: unmapped root in the sandbox");
        return;
    }
    let fixture = fixture("stop");
    let worktree = fixture._root.join("wt");
    std::fs::create_dir(&worktree).unwrap();
    insert_agent(
        &fixture,
        "agent_w1",
        "worker",
        Some(worktree.to_str().unwrap()),
    );
    insert_closed_launch(&fixture, "agent_w1", "tree_past");
    write_stale_usage(&fixture, "agent_w1", "tree_past");
    insert_disk_breach(&fixture, "agent_w1", "tree_past");
    let out = fixture.run(&["project", "limits", "spaces", "--project", &fixture.project]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("last turn ended: disk over budget"), "{text}");
    assert!(text.contains("因磁碟超出預算而結束"), "{text}");
    let inspect = "wefton project limits spaces --space agent_w1";
    assert!(text.contains(inspect), "{text}");
    let breach_line = text
        .lines()
        .find(|line| line.contains("breach disk"))
        .unwrap_or("")
        .to_string();
    assert!(
        breach_line.contains("observed 8.1 GiB action stopped"),
        "{text}"
    );
    assert!(breach_line.contains(inspect), "{text}");
    // Nothing of the user's is deleted: the worktree stands as it was.
    assert!(worktree.is_dir(), "{text}");
    let json = fixture.run(&[
        "project",
        "limits",
        "spaces",
        "--project",
        &fixture.project,
        "--json",
    ]);
    assert!(json.status.success(), "{}", stderr(&json));
    let body: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(body["spaces"][0]["breaches"][0]["resource"], "disk");
    assert_eq!(body["spaces"][0]["breaches"][0]["inspectCommand"], inspect);
    assert_eq!(
        body["spaces"][0]["lastTurn"]["latestBreachAction"],
        "stopped"
    );
}

#[test]
fn real_iso_sandbox_limits_disk_warns_at_80_percent() {
    if skip_unmapped_root() {
        eprintln!("SKIP: unmapped root in the sandbox");
        return;
    }
    let fixture = fixture("warn");
    let worktree = fixture._root.join("wt");
    std::fs::create_dir(&worktree).unwrap();
    insert_agent(
        &fixture,
        "agent_w1",
        "worker",
        Some(worktree.to_str().unwrap()),
    );
    let set = fixture.run(&[
        "project",
        "limits",
        "set",
        "disk.worker=1g",
        "--project",
        &fixture.project,
        "--actor",
        "human:test",
    ]);
    assert!(set.status.success(), "{}", stderr(&set));
    allocate(&worktree.join("big.bin"), 850 * 1024 * 1024);
    let out = fixture.run(&["project", "limits", "spaces", "--project", &fixture.project]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("warning disk over 80% of budget"), "{text}");
    assert!(text.contains("超過預算的 80%"), "{text}");
    let json = fixture.run(&[
        "project",
        "limits",
        "spaces",
        "--project",
        &fixture.project,
        "--json",
    ]);
    assert!(json.status.success(), "{}", stderr(&json));
    let body: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(body["spaces"][0]["live"]["diskNearBudget"], true);
}
