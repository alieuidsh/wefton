//! Check runs through the production composition: `compose_executor` or
//! `compose_batch_executor`, the books wrapper, the real sandbox backend and
//! a real systemd scope. Each needs a real sandbox.

use super::*;
use crate::app_entry::n01_check_books::CheckBooksBackend;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::isolation_backend::{
    CheckExecutionRequest, CheckExecutionResult, CheckLimitsRequest, CheckSandboxKind,
    CheckScopeBudget, IsolationBackend,
};
use wefton_review::verify_checks::{CheckDefinition, CheckLimitsSpec};
use wefton_review::verify_exec::{CheckRunEvidence, RunChecksRequest, run_checks};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

const A: &str = "proj_0000000000000000000000000000000a";
const B: &str = "proj_0000000000000000000000000000000b";

struct Rig {
    _live: tempfile::TempDir,
    _data: tempfile::TempDir,
    live: std::path::PathBuf,
    data: std::path::PathBuf,
}

fn task_of(project: &str) -> String {
    format!("task_{}", project.trim_start_matches("proj_"))
}

fn agent_of(project: &str) -> String {
    format!("agent_{}", project.trim_start_matches("proj_"))
}

fn leader_of(project: &str) -> String {
    format!("leader-{}", project.trim_start_matches("proj_"))
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn object(rows: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(rows.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn insert(store: &dyn StorePort, collection: &str, id: &str, rows: Vec<(&str, JsonValue)>) {
    let JsonValue::Object(fields) = object(rows) else {
        unreachable!()
    };
    let record = InsertRecord {
        id: id.into(),
        fields,
    };
    store.insert(collection, &record).expect("insert");
}

/// Two projects, each with its own memory limit, a leader, an agent and a
/// task. `pids` adds a sandbox process limit to both.
fn rig(memory_a: &str, memory_b: &str, pids: Option<u64>) -> Rig {
    let live_dir = tempfile::tempdir().expect("live");
    let data_dir = tempfile::tempdir().expect("data");
    let live = live_dir.path().canonicalize().unwrap();
    let data = data_dir.path().canonicalize().unwrap();
    std::fs::write(live.join("marker.txt"), b"live tree").unwrap();
    // The data dir's initialized sandbox: what the check backend starts from.
    std::fs::write(
        data.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    std::fs::create_dir(data.join("sandbox")).unwrap();
    std::fs::write(
        data.join("sandbox/authority.json"),
        r#"{"backend":"bwrap","binary":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    let base = open_base(&data).expect("open");
    for (project, memory) in [(A, memory_a), (B, memory_b)] {
        ensure_project_dirs(base.filesystem(), &data, project).expect("dirs");
        let limits = object(vec![("memory", object(vec![("worker", text(memory))]))]);
        let mut policy = vec![("limits", limits)];
        if let Some(pids) = pids {
            let number =
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(pids));
            let sandbox = object(vec![
                ("runtime", text("bubblewrap")),
                ("executable", text("/usr/bin/bwrap")),
                ("image", text("name:tag")),
                ("network", text("none")),
                ("pidsLimit", number),
            ]);
            policy.push(("sandbox", sandbox));
        }
        insert(
            base.store(),
            "projects",
            project,
            vec![("policy", object(policy))],
        );
        let store = base.project_store(project).expect("project store");
        let task = vec![
            ("state", text("REPORTED")),
            ("projectId", text(project)),
            ("assignee", text(&agent_of(project))),
            ("summary", text("done")),
        ];
        insert(store, "tasks", &task_of(project), task);
        let agent = vec![("worktree", text(&live.to_string_lossy()))];
        insert(store, "agents", &agent_of(project), agent);
        let leader = vec![("role", text("leader"))];
        insert(store, "agents", &leader_of(project), leader);
    }
    Rig {
        _live: live_dir,
        _data: data_dir,
        live,
        data,
    }
}

impl Rig {
    fn state(&self, project: &str) -> Arc<dyn StatePorts> {
        route(
            open_base(&self.data).unwrap(),
            &self.data,
            &task_of(project),
        )
        .expect("route")
    }

    /// The request the check step of this project's task makes.
    fn request(&self, project: &str, script: &str) -> RunChecksRequest {
        // A check's command line may not carry code: the script is a file
        // of the tree under check.
        let name = format!("probe-{}.sh", &task_of(project)[5..]);
        std::fs::write(self.live.join(&name), script).unwrap();
        RunChecksRequest {
            hidden: None,
            root: self.live.clone(),
            temp_parent: self.data.join("tmp"),
            cwd: self.live.to_string_lossy().into_owned(),
            commands: vec![CheckDefinition {
                name: "probe".into(),
                argv: vec!["sh".into(), name],
                sandbox: true,
                timeout_s: 30,
                limits: CheckLimitsSpec {
                    wall_s: 30,
                    cpu_s: 30,
                    memory: None,
                    processes: None,
                    write: None,
                    measured_ms: None,
                },
            }],
            timeout_ms: 30_000,
            log_dir: "verify".into(),
            allowed_executables: vec!["sh".into()],
            sandbox_work_read_write: true,
            data_dir: None,
            project_id: Some(project.into()),
            space_id: agent_of(project),
            refs: Vec::new(),
            cancel_ref: Some(task_of(project)),
            cancel_phase: wefton_review::verify_copy_holds::CheckTaskPhase::Reported,
        }
    }

    fn run(&self, project: &str, script: &str) -> CheckRunEvidence {
        let request = self.request(project, script);
        self.run_request(project, &request).expect("check ran")
    }

    fn run_request(
        &self,
        project: &str,
        request: &RunChecksRequest,
    ) -> Result<CheckRunEvidence, WeftonError> {
        let executor = compose_executor(&self.data, self.state(project))?;
        Ok(run_checks(&executor, request)?.remove(0))
    }

    fn rows(&self, project: &str, space: &str) -> Vec<StoredRecord> {
        crate::space_inventory::launch_rows_for_space(self.state(project).as_ref(), project, space)
            .unwrap()
    }

    fn row(&self, project: &str, space: &str) -> StoredRecord {
        let mut rows = self.rows(project, space);
        assert_eq!(rows.len(), 1, "one check, one launch row: {rows:?}");
        rows.remove(0)
    }

    fn breaches(&self, project: &str, space: &str) -> Vec<String> {
        crate::space_inventory::breach_rows_for_space(self.state(project).as_ref(), project, space)
            .unwrap()
            .iter()
            .map(|row| match row.fields.get("resource") {
                Some(JsonValue::String(resource)) => resource.clone(),
                _ => String::new(),
            })
            .collect()
    }
}

fn number(row: &StoredRecord, key: &str) -> Option<u64> {
    match row.fields.get(key) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => Some(*n),
        _ => None,
    }
}

fn known(row: &StoredRecord) -> Option<bool> {
    match row.fields.get("breachesKnown") {
        Some(JsonValue::Bool(value)) => Some(*value),
        _ => None,
    }
}

const GIB: u64 = 1024 * 1024 * 1024;

/// The row records `memory` bytes, and the kernel said the same of the scope.
fn assert_in_force(row: &StoredRecord, memory: u64, shared_cpu: bool) {
    assert_eq!(
        number(row, "memoryBytes"),
        Some(memory),
        "recorded: {row:?}"
    );
    assert_eq!(
        number(row, "finalMemoryMax"),
        Some(memory),
        "in force: {row:?}"
    );
    assert!(number(row, "finalPidsMax").is_some(), "{row:?}");
    assert_eq!(
        number(row, "finalCpuQuota").is_none(),
        shared_cpu,
        "{row:?}"
    );
    assert!(number(row, "finalCpuPeriod").is_some(), "{row:?}");
    assert!(row.fields.contains_key("closedAtMs"), "{row:?}");
    assert_eq!(known(row), Some(true), "{row:?}");
}

/// No check unit of this process is left behind, failed or running.
fn assert_no_unit_left() {
    let dir = format!(
        "/run/user/{}",
        std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap())
    );
    let output = std::process::Command::new("/usr/bin/systemctl")
        .env("XDG_RUNTIME_DIR", dir)
        .args([
            "--user",
            "list-units",
            "--all",
            "--plain",
            "--no-legend",
            "--full",
        ])
        .arg(format!("wefton-bwrap-{}-*.scope", std::process::id()))
        .output()
        .expect("systemctl");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "", "unit left");
}

#[test]
fn real_iso_check_takes_the_limits_of_its_own_project() {
    let rig = rig("1g", "3g", None);
    for (project, memory) in [(B, 3 * GIB), (A, GIB)] {
        let evidence = rig.run(project, "exit 0");
        assert_eq!(evidence.exit_code, Some(0), "{evidence:?}");
        let space = agent_of(project);
        let row = rig.row(project, &space);
        assert_in_force(&row, memory, true);
        let cpus = wefton_isolation_rules::space_budget::HostCaps::linux().logical_cpus;
        assert_eq!(
            number(&row, "finalPidsMax"),
            Some(wefton_isolation_rules::iso_policy::default_task_limit(
                "worker", cpus
            ))
        );
        let view = crate::space_inventory::space_view(
            rig.state(project).as_ref(),
            &rig.data,
            project,
            &space,
            "worker",
            None,
            &JsonValue::Null,
            None,
            u64::MAX / 2,
        )
        .unwrap();
        let words = [
            view.applied.memory.map(|limit| limit.enforcement),
            view.applied.cpu_enforcement,
            view.applied.processes.map(|limit| limit.enforcement),
        ];
        assert_eq!(
            words,
            ["hard_cap", "shared", "hard_cap"].map(|state| Some(state.to_owned()))
        );
    }
    assert_no_unit_left();
}

#[test]
fn real_iso_check_of_a_leader_batch_takes_the_project_limits() {
    let rig = rig("1g", "3g", None);
    for (project, memory) in [(B, 3 * GIB), (A, GIB)] {
        let base = open_base(&rig.data).unwrap();
        let executor =
            compose_batch_executor(&rig.data, base, project, &leader_of(project)).expect("batch");
        let mut request = rig.request(project, "exit 0");
        request.space_id = leader_of(project);
        request.cancel_ref = None;
        let evidence = run_checks(&executor, &request)
            .expect("batch check")
            .remove(0);
        assert_eq!(evidence.exit_code, Some(0), "{evidence:?}");
        assert_in_force(&rig.row(project, &leader_of(project)), memory, false);
    }
    assert_no_unit_left();
}

#[test]
fn real_iso_check_exit_code_and_output_stay_the_checks_own() {
    let rig = rig("1g", "1g", None);
    let evidence = rig.run(A, "echo out; echo err >&2; exit 7");
    assert_eq!(evidence.exit_code, Some(7), "{evidence:?}");
    assert_eq!(
        evidence.stdout_tail.as_deref(),
        Some("out\n"),
        "{evidence:?}"
    );
    assert_eq!(
        evidence.stderr_tail.as_deref(),
        Some("err\n"),
        "{evidence:?}"
    );
    assert_in_force(&rig.row(A, &agent_of(A)), GIB, true);
    // A check that ends by a signal keeps its 128-plus-signal exit, mapped
    // by the supervisor; nothing of ours is added to its output.
    let evidence = rig.run(B, "kill -SEGV $$");
    assert_eq!(evidence.exit_code, Some(139), "{evidence:?}");
    assert_eq!(
        evidence.stderr_tail.as_deref().unwrap_or(""),
        "",
        "{evidence:?}"
    );
    assert_no_unit_left();
}

#[test]
fn real_iso_check_crash_keeps_its_signal_and_the_core_limit_is_one() {
    let rig = rig("1g", "1g", None);
    // The crash keeps its 128-plus-signal exit: silencing the person's
    // crash window changes nothing the result says.
    let evidence = rig.run(A, "kill -SEGV $$");
    assert_eq!(evidence.exit_code, Some(139), "{evidence:?}");
    // The core limit read inside the box is 1, soft and hard, so the
    // kernel skips the person's crash helper. 0 only when the host
    // itself forbids cores, which the launch then leaves alone. Read
    // from the kernel's own file: `ulimit` prints 512-byte blocks and
    // reads 1 byte back as 0. Builtins only, so it needs no tool mount.
    let read = "while read -r a b c d e f rest; do if [ \"$a $b $c $d\" = \"Max core file size\" ]; then echo \"$e $f\"; fi; done </proc/self/limits";
    let evidence = rig.run(B, read);
    assert_eq!(evidence.exit_code, Some(0), "{evidence:?}");
    let host = std::process::Command::new("/bin/sh")
        .args(["-c", read])
        .output()
        .expect("host core limit");
    let expected = if host.stdout == b"0 0\n" {
        "0 0\n"
    } else {
        "1 1\n"
    };
    assert_eq!(
        evidence.stdout_tail.as_deref(),
        Some(expected),
        "{evidence:?}"
    );
    assert_no_unit_left();
}

/// Thirty processes at once: the shell starts every stage of a pipeline
/// before it waits for any, so the process cap is met every time.
const FORK_FLOOD: &str = ": | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | : | :";

#[test]
fn real_iso_check_fork_flood_that_ends_at_once_is_counted() {
    let rig = rig("1g", "1g", Some(16));
    // Quiet for a while first, then the flood and the end at once: nothing
    // that only looks while the check runs sees it.
    let quiet = "i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done";
    let evidence = rig.run(A, &format!("{quiet}; {FORK_FLOOD}"));
    assert_eq!(evidence.exit_code, Some(2), "{evidence:?}");
    let row = rig.row(A, &agent_of(A));
    assert_eq!(number(&row, "finalPidsMax"), Some(16), "{row:?}");
    assert_eq!(number(&row, "finalMemoryMax"), Some(GIB), "{row:?}");
    assert_eq!(known(&row), Some(true), "{row:?}");
    assert_eq!(rig.breaches(A, &agent_of(A)), ["processes"]);
    assert_no_unit_left();
}

#[test]
fn real_iso_check_ended_by_its_timeout_keeps_an_earlier_breach() {
    let rig = rig("1g", "1g", Some(16));
    let mut request = rig.request(A, &format!("({FORK_FLOOD}); while :; do :; done"));
    request.commands[0].timeout_s = 3;
    request.timeout_ms = 3_000;
    let evidence = rig.run_request(A, &request).expect("check ran");
    assert!(evidence.timed_out, "{evidence:?}");
    let row = rig.row(A, &agent_of(A));
    assert_eq!(number(&row, "finalPidsMax"), Some(16), "{row:?}");
    assert_eq!(number(&row, "finalMemoryMax"), Some(GIB), "{row:?}");
    assert_eq!(known(&row), Some(true), "{row:?}");
    assert_eq!(rig.breaches(A, &agent_of(A)), ["processes"]);
    assert_no_unit_left();
}

/// Doubles a shell variable until the scope's memory cap ends it.
const MEMORY_HOG: &str = "x=aaaaaaaaaaaaaaaa; while :; do x=\"$x$x\"; done";

#[test]
fn real_iso_check_memory_breach_that_ends_the_scope_is_counted() {
    let rig = rig("64m", "64m", None);
    let evidence = rig.run(A, MEMORY_HOG);
    assert_ne!(evidence.exit_code, Some(0), "{evidence:?}");
    let row = rig.row(A, &agent_of(A));
    assert_eq!(known(&row), Some(true), "{row:?}");
    assert_eq!(
        number(&row, "finalMemoryMax"),
        Some(64 * 1024 * 1024),
        "{row:?}"
    );
    assert_eq!(rig.breaches(A, &agent_of(A)), ["memory"]);
    let state = rig.state(A);
    let store = state.project_store(A).unwrap();
    let (notices, overflow) = wefton_state_ports::leader_inbox::peek(store, A);
    assert_eq!(overflow, 0);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].agent, agent_of(A));
    assert_eq!(notices[0].kind, "memory_kill");
    assert!(notices[0].text.contains("64.0 MiB requested"));
    assert!(notices[0].text.contains("check"));
    assert!(notices[0].text.contains("fewer parallel jobs"));
    crate::app_entry::memory_notice::report(state.as_ref(), A, &row.id, u64::MAX).unwrap();
    assert_eq!(wefton_state_ports::leader_inbox::peek(store, A).0.len(), 1);
    assert_no_unit_left();
}

#[test]
fn real_iso_check_memory_kill_with_successful_parent_and_exit_137() {
    let rig = rig("64m", "64m", None);
    let evidence = rig.run(A, &format!("({MEMORY_HOG}); exit 0"));
    assert_eq!(evidence.exit_code, Some(0), "{evidence:?}");
    assert_eq!(
        evidence.limit.unwrap().kind,
        wefton_review::verify_exec::CheckLimitKind::Memory
    );
    assert_eq!(
        wefton_state_ports::leader_inbox::peek(rig.state(A).project_store(A).unwrap(), A)
            .0
            .len(),
        1
    );
    let other = rig.run(B, "exit 137");
    assert_eq!(other.exit_code, Some(137));
    assert!(other.limit.is_none());
    assert!(
        wefton_state_ports::leader_inbox::peek(rig.state(B).project_store(B).unwrap(), B)
            .0
            .is_empty()
    );
    assert_no_unit_left();
}

#[test]
fn memory_notice_reserves_one_banner_per_burst_and_one_entry_per_launch() {
    use crate::app_entry::memory_notice::{deliver, notices_enabled};
    let rig = rig("64m", "64m", None);
    let state = rig.state(A);
    let store = state.project_store(A).unwrap();
    let mut banners = Vec::new();
    for (id, at) in [("first", 1), ("first", 2), ("next", 3), ("later", 60_001)] {
        if store
            .get(crate::space_inventory::LAUNCHES, id)
            .unwrap()
            .is_none()
        {
            insert(
                store,
                crate::space_inventory::LAUNCHES,
                id,
                vec![
                    ("treeId", text(id)),
                    ("spaceId", text(&agent_of(A))),
                    (
                        "memoryBytes",
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::from_u64(
                            64 << 20,
                        )),
                    ),
                ],
            );
        }
        deliver(state.as_ref(), A, id, at, |text| {
            banners.push(text.to_owned())
        })
        .unwrap();
    }
    deliver(state.as_ref(), A, "unknown", 999_999, |_| {
        panic!("foreign launch")
    })
    .unwrap();
    let (office, overflow) = wefton_state_ports::leader_inbox::peek(store, A);
    assert_eq!(overflow, 0);
    assert_eq!(office.len(), 3);
    assert_eq!(banners, [office[0].text.clone(), office[2].text.clone()]);
    assert!(banners[0].contains("turn"));
    assert!(!notices_enabled(Some("off")));
    assert!(notices_enabled(Some("on")));
}

/// About a second of shell work (the image has no `sleep`), then `code`.
fn busy(code: u8) -> String {
    format!("i=0; while [ $i -lt 300000 ]; do i=$((i+1)); done; exit {code}")
}

#[test]
fn real_iso_two_checks_at_once_keep_their_own_books() {
    let rig = rig("1g", "3g", None);
    // The data dir's folders exist from an earlier check, as in use.
    compose_executor(&rig.data, rig.state(A)).expect("first compose");
    // Both scripts are written first: the tree under check must not change
    // while the other check copies it.
    let first = rig.request(A, &busy(3));
    let second = rig.request(B, &busy(4));
    std::thread::scope(|scope| {
        let first = scope.spawn(|| rig.run_request(A, &first).expect("check ran"));
        let second = scope.spawn(|| rig.run_request(B, &second).expect("check ran"));
        assert_eq!(first.join().unwrap().exit_code, Some(3));
        assert_eq!(second.join().unwrap().exit_code, Some(4));
    });
    assert_in_force(&rig.row(A, &agent_of(A)), GIB, true);
    assert_in_force(&rig.row(B, &agent_of(B)), 3 * GIB, true);
    assert_no_unit_left();
}

/// A wefton process that ended before it could clear its failed unit leaves
/// it listed; the next check clears it.
#[test]
fn real_iso_failed_check_unit_of_an_ended_process_is_cleared() {
    let dir = format!(
        "/run/user/{}",
        std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap())
    );
    // The owner stays alive until the unit is failed, so a sweep of another
    // check cannot clear it before this test has seen it. The owner is a
    // child this test started; it is ended only when its id is above 1.
    let mut owner = std::process::Command::new("/bin/sleep")
        .arg("60")
        .spawn()
        .expect("owner");
    let owner_id = owner.id();
    assert!(owner_id > 1, "owner id {owner_id}");
    let unit = format!("wefton-bwrap-{owner_id}-1-{:016x}", std::process::id());
    let user = |program: &str, args: &[&str]| {
        wefton_testkit::command_from(program)
            .env("XDG_RUNTIME_DIR", &dir)
            .args(args)
            .output()
            .expect(program)
    };
    let name = format!("--unit={unit}");
    user(
        "/usr/bin/systemd-run",
        &[
            "--user",
            "--scope",
            "--quiet",
            &name,
            "--property=MemoryMax=32M",
            "--property=MemorySwapMax=0",
            "--property=OOMPolicy=kill",
            "--",
            "/bin/sh",
            "-c",
            MEMORY_HOG,
        ],
    );
    let scoped = format!("{unit}.scope");
    let failed = || {
        let args = ["--user", "is-failed", scoped.as_str()];
        user("/usr/bin/systemctl", &args).status.success()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if failed() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let setup_failed = failed();
    if owner_id > 1 {
        let _ = owner.kill();
    }
    let _ = owner.wait();
    assert!(setup_failed, "the setup left a failed unit");
    let rig = rig("1g", "1g", None);
    rig.run(A, "exit 0");
    let left = failed();
    user("/usr/bin/systemctl", &["--user", "reset-failed", &scoped]);
    assert!(!left, "the failed unit of an ended process was cleared");
}

#[test]
fn real_iso_check_identity_guards_refuse() {
    let rig = rig("1g", "1g", None);
    // A batch check never carries a task to cancel by.
    let base = open_base(&rig.data).unwrap();
    let batch = compose_batch_executor(&rig.data, base, A, &leader_of(A)).expect("batch");
    let mut request = rig.request(A, "exit 0");
    request.space_id = leader_of(A);
    let batch_cancel = run_checks(&batch, &request).map(|_| ());
    // Another project than the task's.
    let mut request = rig.request(B, "exit 0");
    request.project_id = Some(A.into());
    request.space_id = agent_of(A);
    let wrong_project = rig.run_request(B, &request).map(|_| ());
    // A task that does not exist.
    let mut request = rig.request(A, "exit 0");
    request.cancel_ref = Some("task_00000000000000000000000000000099".into());
    let missing_task = rig.run_request(A, &request).map(|_| ());
    let refused: Vec<String> = [batch_cancel, wrong_project, missing_task]
        .into_iter()
        .map(|result| result.map_or_else(|error| error.message, |()| "accepted".into()))
        .collect();
    assert!(
        refused[0].contains("owner scope mismatch")
            && refused[1].contains("owner scope mismatch")
            && refused[2].contains("check task disappeared"),
        "{refused:?}"
    );
    assert_no_unit_left();
}

/// A turn bind of the same space may close a running check's row on a guess
/// (it has no live sample); the check's own end still writes what was in
/// force.
#[test]
fn a_check_end_is_written_over_a_close_made_while_it_ran() {
    let rig = rig("1g", "1g", None);
    let state = rig.state(A);
    let space = agent_of(A);
    let budget = wefton_isolation_rules::space_budget::resolve(
        &JsonValue::Null,
        None,
        "worker",
        &wefton_isolation_rules::space_budget::HostCaps::linux(),
    )
    .unwrap();
    crate::space_inventory::record_applied(
        state.as_ref(),
        A,
        &space,
        "check-run",
        "cgroup_scope",
        "whole_space",
        &budget,
        &crate::space_inventory::LaunchBaseline::default(),
        "agent:test",
        1,
    )
    .unwrap();
    let close = |reason: &str, finals: &crate::space_inventory::FinalFacts| {
        crate::space_inventory::close_launch_row(
            state.as_ref(),
            A,
            &space,
            "check-run",
            reason,
            2,
            finals,
        )
        .unwrap()
    };
    let none = crate::space_inventory::FinalFacts::default();
    assert!(close("tree_gone", &none));
    let finals = crate::space_inventory::FinalFacts {
        cgroup: String::new(),
        sample: Some(wefton_process::space_observe::CgroupSample {
            memory_max: Some(GIB),
            ..Default::default()
        }),
        read_ok: true,
    };
    close("check_closed", &finals);
    let row = rig.row(A, &space);
    assert_eq!(number(&row, "finalMemoryMax"), Some(GIB), "{row:?}");
    assert_eq!(known(&row), Some(true), "{row:?}");
    assert!(!close("check_closed", &none), "its own close is final");
}

#[test]
fn real_iso_two_composers_on_a_fresh_data_dir_both_succeed() {
    for _ in 0..20 {
        let rig = rig("1g", "1g", None);
        std::thread::scope(|scope| {
            let a = scope.spawn(|| compose_executor(&rig.data, rig.state(A)).map(|_| ()));
            let b = scope.spawn(|| compose_executor(&rig.data, rig.state(B)).map(|_| ()));
            a.join().unwrap().expect("fresh-dir compose raced");
            b.join().unwrap().expect("fresh-dir compose raced");
        });
    }
}

/// A check backend that never launches: either the host has no usable
/// scope, or the run ends with no kernel facts.
enum InnerAnswer {
    ScopeGone,
    SilentOk,
    /// Ends like `SilentOk` and keeps the limits the backend was given.
    Keep(Arc<std::sync::Mutex<Option<CheckScopeBudget>>>),
}

struct FakeInner(InnerAnswer);

#[rustfmt::skip]
impl wefton_execution_ports::isolation_backend::IsolationBackend for FakeInner {
    fn engine_command(&self, _: &[String], _: std::time::Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { panic!("no engine in a books test") }
    fn probe(&self, _: &wefton_contracts::platform_records::BackendProbeRequest) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> { panic!("no probe in a books test") }
    fn spawn(&self, _: &wefton_contracts::platform_records::BackendSpawnRequest) -> wefton_contracts::platform_records::BackendLaunchResult { panic!("no spawn in a books test") }
    fn network_apply(&self, _: &wefton_contracts::platform_records::NetworkApplyRequest) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> { panic!("no network in a books test") }
    fn exec_bounded(&self, _: &wefton_contracts::platform_records::BoundedExecRequest) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> { panic!("no exec in a books test") }
    fn run_check(&self, request: &CheckExecutionRequest, _: &dyn wefton_execution_ports::clock::ClockPort, _: &dyn Fn() -> Result<bool, WeftonError>, _: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>) -> Result<CheckExecutionResult, WeftonError> {
        match &self.0 {
            InnerAnswer::ScopeGone => Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "sandbox user scope unavailable".into(),
                details: [("reason".into(), JsonValue::String("sandbox_user_scope_unavailable".into()))].into(),
            }),
            InnerAnswer::SilentOk => Ok(CheckExecutionResult::new(CheckSandboxKind::Native)),
            InnerAnswer::Keep(kept) => { *kept.lock().unwrap() = request.limits.clone(); Ok(CheckExecutionResult::new(CheckSandboxKind::Native)) }
        }
    }
}

struct TestClock;

impl wefton_execution_ports::clock::ClockPort for TestClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        panic!("unexpected clock reconciliation")
    }
}

fn check_request(
    project: &str,
    space: &str,
    task: &str,
    run: &str,
    operation: &str,
) -> CheckExecutionRequest {
    CheckExecutionRequest {
        project_id: project.into(),
        space_id: space.into(),
        task_id: task.into(),
        run_id: run.into(),
        limits: None,
        check_limits: Some(CheckLimitsRequest {
            wall_s: 10,
            cpu_s: 10,
            memory: None,
            processes: None,
            write: None,
        }),
        kind: CheckSandboxKind::Native,
        sandbox: JsonValue::Null,
        copy_path: std::env::temp_dir(),
        cwd: std::env::temp_dir(),
        argv: vec!["sh".into()],
        work_read_write: false,
        deadline: PlatformDeadline {
            operation_id: operation.into(),
            phase: "test".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: None,
        output_cap_bytes: 1024,
        cancel_slice_ms: 100,
        cleanup_timeout: std::time::Duration::from_secs(5),
    }
}

/// One check through the books wrapper only: no sandbox, no scope.
fn run_direct(
    rig: &Rig,
    project: &str,
    inner: InnerAnswer,
    request: &CheckExecutionRequest,
) -> Result<CheckExecutionResult, WeftonError> {
    let backend = CheckBooksBackend::new(
        Arc::new(FakeInner(inner)),
        rig.state(project),
        false,
        rig.data.clone(),
    );
    let clock = TestClock;
    let mut on_output = |_: bool, _: &[u8]| Ok::<(), WeftonError>(());
    backend.run_check(
        request,
        &clock,
        &|| Ok::<bool, WeftonError>(false),
        &mut on_output,
    )
}

fn tree_id(row: &StoredRecord) -> &str {
    match row.fields.get("treeId") {
        Some(JsonValue::String(tree)) => tree,
        _ => "",
    }
}

fn reason(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason,
        _ => "",
    }
}

#[test]
fn check_with_unreadable_settings_is_refused_before_any_launch() {
    let rig = rig("1g", "1g", None);
    let base = open_base(&rig.data).unwrap();
    insert(
        base.store(),
        "projects",
        "proj_0000000000000000000000000000000c",
        vec![("policy", text("garbage"))],
    );
    for (request, message) in [
        (
            check_request(
                "proj_00000000000000000000000000000009",
                "agent_x",
                "task_x",
                "run-1",
                "op-1",
            ),
            "the project of the check was not found",
        ),
        (
            check_request(
                "proj_0000000000000000000000000000000c",
                "agent_x",
                "task_x",
                "run-1",
                "op-1",
            ),
            "the project has no readable settings",
        ),
        (
            check_request(A, "agent_missing", &task_of(A), "run-1", "op-1"),
            "the space of the check was not found",
        ),
    ] {
        let Err(error) = run_direct(&rig, A, InnerAnswer::SilentOk, &request) else {
            panic!("unreadable settings refuse the check");
        };
        assert_eq!(reason(&error), "check_limits_unavailable", "{error:?}");
        assert!(error.message.contains(message), "{error:?}");
    }
    assert!(rig.rows(A, &agent_of(A)).is_empty());
    assert!(rig.rows(A, "agent_missing").is_empty());
}

#[test]
fn check_on_a_scopeless_host_closes_its_row_unknown() {
    let rig = rig("1g", "1g", None);
    let space = agent_of(A);
    let request = check_request(A, &space, &task_of(A), "run-2", "op-2");
    let Err(error) = run_direct(&rig, A, InnerAnswer::ScopeGone, &request) else {
        panic!("a scopeless host refuses the check");
    };
    assert_eq!(
        reason(&error),
        "sandbox_user_scope_unavailable",
        "{error:?}"
    );
    let row = rig.row(A, &space);
    assert_eq!(number(&row, "memoryBytes"), Some(GIB), "{row:?}");
    assert_eq!(known(&row), Some(false), "{row:?}");
    assert!(row.fields.contains_key("closedAtMs"), "{row:?}");
}

#[test]
fn check_with_an_empty_run_id_is_booked_under_its_task() {
    let rig = rig("1g", "1g", None);
    let space_a = agent_of(A);
    run_direct(
        &rig,
        A,
        InnerAnswer::SilentOk,
        &check_request(A, &space_a, &task_of(A), "", "op-3"),
    )
    .expect("empty run id still books");
    run_direct(
        &rig,
        A,
        InnerAnswer::SilentOk,
        &check_request(A, &space_a, "", "", "op-fallback-9"),
    )
    .expect("empty run and task still book");
    let space_b = agent_of(B);
    run_direct(
        &rig,
        B,
        InnerAnswer::SilentOk,
        &check_request(B, &space_b, &task_of(B), "run-9", "op-4"),
    )
    .expect("a run id still books");
    let mut trees: Vec<String> = rig
        .rows(A, &space_a)
        .iter()
        .map(|row| tree_id(row).to_owned())
        .collect();
    trees.sort();
    assert_eq!(
        trees,
        vec![
            "check-op-fallback-9".to_string(),
            format!("check-{}", task_of(A)),
        ],
        "each check keeps its own row"
    );
    assert_eq!(tree_id(&rig.row(B, &space_b)), "check-run-9");
}

#[test]
fn checkfit_effective_clamps_the_ask_to_the_budget() {
    use crate::app_entry::n01_check_books::effective;
    use wefton_isolation_rules::space_budget::{HostCaps, resolve};
    let stored = JsonValue::Object(
        [(
            "memory".to_string(),
            JsonValue::Object(
                [("worker".to_string(), JsonValue::String("1g".into()))]
                    .into_iter()
                    .collect(),
            ),
        )]
        .into_iter()
        .collect(),
    );
    let budget = resolve(
        &stored,
        None,
        "worker",
        &HostCaps {
            logical_cpus: 8,
            windows: false,
        },
    )
    .unwrap();
    assert_eq!(budget.memory.amount, 1024 * 1024 * 1024);
    // The ask above the budget clamps down; below it stands.
    let enforced = effective(
        &budget,
        &CheckLimitsRequest {
            wall_s: 100_000,
            cpu_s: 100_000,
            memory: Some("2g".into()),
            processes: Some(32),
            write: Some("8g".into()),
        },
        100_000 * 1000,
        "worker",
        std::path::Path::new("/data-test"),
    );
    assert_eq!(enforced.wall_ms, budget.turn_deadline_ms);
    assert_eq!(enforced.cpu_seconds, budget.turn_deadline_ms / 1000);
    assert_eq!(enforced.memory, "1g");
    assert_eq!(enforced.processes, 32);
    assert_eq!(enforced.scratch_bytes, budget.cargo_home.amount);
    assert_eq!(enforced.role, "worker");
    // Only the setting that raises the enforced value is named: the
    // clamped asks point at the budget, the standing one at the check.
    assert!(!enforced.raise.wall.own);
    assert_eq!(enforced.raise.wall.key, "turn");
    assert!(!enforced.raise.cpu.own);
    assert_eq!(enforced.raise.cpu.key, "turn");
    assert!(!enforced.raise.memory.own);
    assert_eq!(enforced.raise.memory.key, "memory");
    assert!(enforced.raise.processes.own);
    assert_eq!(enforced.raise.processes.key, "processes");
    assert!(!enforced.raise.write.own);
    assert_eq!(enforced.raise.write.key, "cargo_home");
    // No ask takes the budget.
    let enforced = effective(
        &budget,
        &CheckLimitsRequest {
            wall_s: 60,
            cpu_s: 60,
            memory: None,
            processes: None,
            write: None,
        },
        60_000,
        "reviewer",
        std::path::Path::new("/data-test"),
    );
    assert_eq!(enforced.wall_ms, 60_000);
    assert_eq!(enforced.cpu_seconds, 60);
    assert_eq!(enforced.memory, "1g");
    assert_eq!(enforced.processes, 1024);
    assert_eq!(enforced.cpu_shared, budget.cpu_shared);
    assert_eq!(enforced.scratch_bytes, budget.cargo_home.amount);
    assert_eq!(enforced.role, "reviewer");
    assert!(enforced.raise.wall.own);
    // Processor time asked exactly at the wall binds on the wall: the
    // wall's own setting raises it.
    assert!(enforced.raise.cpu.own);
    assert_eq!(enforced.raise.cpu.key, "wall_s");
    assert!(!enforced.raise.memory.own);
    assert!(!enforced.raise.processes.own);
    assert!(!enforced.raise.write.own);
}

/// The raise of the cores names what bounds them: the pool, or a person's
/// own cap when it is the lower one.
#[test]
fn check_cores_name_the_setting_that_binds() {
    use crate::app_entry::n01_check_books::effective;
    use wefton_isolation_rules::space_budget::{HostCaps, ResolveOpts, resolve_with};
    let number = |n: u64| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n));
    let of = |cpu: Vec<(&str, JsonValue)>| {
        let budget = resolve_with(
            &object(vec![("cpu", object(cpu))]),
            None,
            "worker",
            &HostCaps {
                logical_cpus: 8,
                windows: false,
            },
            &ResolveOpts {
                review_builds: false,
                is_check: true,
            },
        )
        .unwrap();
        let asked = CheckLimitsRequest {
            wall_s: 60,
            cpu_s: 60,
            memory: None,
            processes: None,
            write: None,
        };
        let data = std::path::Path::new("/data-test");
        let enforced = effective(&budget, &asked, 60_000, "worker", data);
        assert_eq!(enforced.data_dir, "/data-test");
        assert!(!enforced.raise.cores.own);
        (
            enforced.cpu_scope_cap_bp,
            enforced.cpu_pool_bp,
            enforced.raise.cores.key,
        )
    };
    assert_eq!(of(vec![]), (None, 60_000, "cpu.total"));
    assert_eq!(
        of(vec![("check", number(2))]),
        (Some(20_000), 60_000, "cpu.check")
    );
    // The pool is the lower one: raising the check's cap would lift nothing.
    assert_eq!(
        of(vec![("check", number(4)), ("total", number(3))]),
        (Some(40_000), 30_000, "cpu.total")
    );
}

/// What `project limits show` and `project limits spaces` print for a check
/// is what its backend was given, with and without a person's own values.
#[test]
fn a_check_gets_the_limits_that_are_shown() {
    use crate::n01_commands::imp::{self, inputs_of, with_services};
    use crate::space_inventory::tests as spaces;
    let (_temp, context, project) = spaces::rig();
    let root = context.data_dir.clone();
    let space = "agent_shown";
    spaces::insert_agent(&context, &project, space, "worker", None);
    let run = |context: &wefton_feature_ports::commands::GlobalContext, words: &[&str]| {
        let argv: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        let mut out = Vec::new();
        imp::project(&argv, context, &mut out)
            .unwrap_or_else(|error| panic!("{words:?}: {error:?}"));
        serde_json::from_slice::<serde_json::Value>(&out).unwrap()
    };
    /// The settings, the memory and the processes the check asks for, and
    /// whether a person's own cores cap its scope.
    type Case<'a> = (&'a [&'a str], Option<&'a str>, Option<u64>, bool);
    let cases: [Case<'_>; 4] = [
        (&[], None, None, false),
        // The check's own ask below the budget.
        (&[], Some("1g"), Some(32), false),
        // The worker's cores hold for a check that has none of its own.
        (&["cpu.worker=1.5", "memory.worker=3g"], None, None, true),
        (&["cpu.check=1", "cpu.total=1"], Some("8g"), None, true),
    ];
    for (at, (set, memory, processes, capped)) in cases.into_iter().enumerate() {
        if !set.is_empty() {
            run(&context, &[&["project", "limits", "set"], set].concat());
        }
        let shown = run(&context, &["project", "limits", "show"]);
        let task = format!("task_{at}");
        let mut request = check_request(&project, space, &task, &task, "op");
        let asked = request.check_limits.as_mut().unwrap();
        asked.memory = memory.map(str::to_owned);
        asked.processes = processes;
        let kept = Arc::new(std::sync::Mutex::new(None));
        with_services(&context, Some(&project), |set, _| {
            let (state, _) = inputs_of(set)?;
            CheckBooksBackend::new(
                Arc::new(FakeInner(InnerAnswer::Keep(kept.clone()))),
                state.state.clone(),
                false,
                root.clone(),
            )
            .run_check(&request, &TestClock, &|| Ok(false), &mut |_, _| Ok(()))
        })
        .unwrap();
        let got: CheckScopeBudget = kept.lock().unwrap().take().expect("the backend ran");
        let bp = |key: &str| {
            let cores = shown["cpu"][key]
                .as_f64()
                .unwrap_or_else(|| panic!("{shown}"));
            (cores * 10_000.0).round() as u64
        };
        assert_eq!(
            (got.cpu_cores * 10_000.0).round() as u64,
            bp("check"),
            "case {at}"
        );
        assert_eq!(got.cpu_pool_bp, bp("total"), "case {at}");
        assert_eq!(
            got.cpu_scope_cap_bp,
            capped.then(|| bp("check")),
            "case {at}"
        );
        assert_eq!(got.data_dir, root.to_string_lossy(), "case {at}");
        // The budget of the project, or the check's own lower ask.
        let budget = shown["memory"]["worker"].as_str().unwrap();
        let expected = memory.filter(|asked| *asked == "1g").unwrap_or(budget);
        assert_eq!(got.memory, expected, "case {at}");
        let spaces = run(&context, &["project", "limits", "spaces", "--json"]);
        let view = &spaces["spaces"][0];
        let applied = &view["applied"];
        assert_eq!(applied["treeId"], format!("check-{task}"), "{spaces}");
        assert_eq!(applied["memory"]["value"], got.memory.as_str(), "{applied}");
        assert_eq!(applied["processes"]["amount"], got.processes, "{applied}");
        assert_eq!(applied["turnDeadlineMs"], got.wall_ms, "{applied}");
        assert_eq!(
            view["configured"]["entries"]["count"],
            shown["entries"]["worker"]
        );
    }
}
