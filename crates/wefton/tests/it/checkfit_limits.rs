//! Each check has its own limits, inside the project
//! budget, and a check that hits one could not finish. Through the
//! installed command; the sandbox cases run for real.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use crate::harness;
use crate::harness::ext;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};
use wefton_storage::st_audit_log::canonical_json;
use wefton_storage::st_state_files::parse_json_text;

/// Linux-gated harness items (`Prod`, `sandbox_skip`) live in this module;
/// the file gate above further restricts it to the x86_64 sandbox.
#[cfg(target_os = "linux")]
mod required {
    use super::*;

    const PROJECT: &str = "project_0000000000000000000000000000cf01";
    const WORKER: &str = "agent_0000000000000000000000000000cf02";
    const TASK: &str = "task_0000000000000000000000000000cf03";

    struct LimitProject {
        prod: harness::Prod,
        work: std::path::PathBuf,
    }

    fn json_value(value: &Value) -> JsonValue {
        parse_json_text(&value.to_string()).unwrap()
    }

    fn fields(value: Value) -> BTreeMap<String, JsonValue> {
        let JsonValue::Object(fields) = json_value(&value) else {
            panic!("expected a JSON object");
        };
        fields
    }

    fn insert(store: &dyn StorePort, collection: &str, id: &str, value: Value) {
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields: fields(value),
                },
            )
            .unwrap();
    }

    fn refused(output: ext::CliOutput, reason: &str) {
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success() && err.contains(reason), "{err}");
    }

    impl LimitProject {
        /// A project whose one required check is `check`, running `script`,
        /// with `limits` merged into the check definition and `policy_limits`
        /// merged into the project policy limits.
        fn new(check: Value, script: &str, policy_limits: Value) -> Self {
            let prod = harness::Prod::new();
            let data = prod.data_dir();
            let work = data.join("worker");
            fs::create_dir(&work).unwrap();
            harness::git_repo::init_git_repo_with_commit(&work);
            harness::git_repo::git(
                &work,
                &[
                    "checkout",
                    "-qb",
                    &harness::git_repo::worker_branch(PROJECT, "worker"),
                ],
            );
            fs::write(work.join("check.sh"), script).unwrap();
            harness::git_repo::init_git_repo_with_commit(&work);
            fs::create_dir_all(data.join("sandbox")).unwrap();
            let bwrap = "/usr/bin/bwrap";
            fs::write(
                data.join("sandbox.json"),
                json!({
                    "kind":"container", "runtime":"bubblewrap", "executable":bwrap,
                    "image":"wefton/agent:1", "network":"none"
                })
                .to_string(),
            )
            .unwrap();
            fs::write(
                data.join("sandbox/authority.json"),
                json!({"backend":"bwrap","binary":bwrap}).to_string(),
            )
            .unwrap();
            let root = prod.state_inputs().state.store();
            let mut policy = json!({
                "review": {"mode":"t3-only", "max_rework_rounds": 1},
                "required_checks": ["configured-check"],
                "sandbox_checks": {"configured-check": check},
            });
            if !policy_limits.as_object().is_some_and(|map| map.is_empty()) {
                policy["limits"] = policy_limits;
            }
            insert(
                root,
                "projects",
                PROJECT,
                json!({
                    "repo": work,
                    "openedBy": "human:operator",
                    "policy": policy,
                }),
            );
            insert(
                root,
                "model-policy",
                "policy",
                json!({
                    "catalog":[{"model":"gpt-5.6-terra", "cli":"openai.codex", "cliId":"gpt-5.6-terra", "efforts":["high"]}]
                }),
            );
            let project = Self { prod, work };
            insert(
                project.store(),
                "agents",
                WORKER,
                json!({
                    "projectId":PROJECT, "role":"worker", "name":"worker", "status":"IDLE",
                    "runtimePluginId":"openai.codex", "modelId":"gpt-5.6-terra", "effort":"high",
                    "modelSelection":{"model":"explicit","effort":"explicit"},
                    "createdAt":"2025-01-01T00:00:00.000Z", "worktree":project.work
                }),
            );
            insert(
                project.store(),
                "tasks",
                TASK,
                json!({
                    "projectId":PROJECT, "assignee":WORKER, "state":"ASSIGNED",
                    "description":"Fix the file", "tier":"T0",
                    "creator":"agent:leader-checkfit", "dispatchedBy":"leader-checkfit",
                    "reviewPlan":{"review":"none"}
                }),
            );
            project
        }

        fn store(&self) -> &dyn StorePort {
            self.prod
                .state_inputs()
                .state
                .project_store(PROJECT)
                .unwrap()
        }

        fn row(&self) -> Value {
            let row: StoredRecord = self.store().get("tasks", TASK).unwrap().unwrap();
            serde_json::from_str(&canonical_json(&JsonValue::Object(row.fields.clone()))).unwrap()
        }

        fn cli(&self, args: &[&str]) -> ext::CliOutput {
            let out = ext::run_wefton(self.prod.data_dir(), args);
            eprintln!(
                "wefton {args:?} -> {} {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
            out
        }

        /// Report through the installed command. The report is recorded
        /// before the checks run, so stdout carries the reported row even
        /// when the checks refuse the exit code.
        fn report(&self) -> (Value, ext::CliOutput) {
            let summary = harness::git_repo::worker_report(&self.work, TASK, "finished");
            let output = self.cli(&[
                "task",
                "report",
                TASK,
                "--actor",
                &format!("agent:{WORKER}"),
                "--summary",
                &summary,
            ]);
            let row = serde_json::from_slice(&output.stdout).unwrap();
            (row, output)
        }

        fn report_unfinished(&self, kind: &str, words: &str, value: u64) {
            let (_, output) = self.report();
            assert!(!output.status.success(), "report must not exit clean");
            let err = String::from_utf8_lossy(&output.stderr);
            assert!(
                err.contains("could not finish")
                    && err.contains(words)
                    && err.contains(&value.to_string()),
                "{err}"
            );
            let stored = self.row();
            assert_eq!(stored["state"], "REPORTED");
            assert_eq!(stored["runnerEvidence"]["outcome"], "unfinished");
            let row = self.check_row();
            assert_eq!(row["limit"]["kind"], kind);
            assert_eq!(row["limit"]["value"], value);
            // Not a failure: no rework, and the task stays reported.
            assert!(stored["reworkRound"].is_null());
        }

        fn check_row(&self) -> Value {
            self.row()["checks"][0].clone()
        }
    }

    #[test]
    fn checkfit_unknown_limit_is_refused_before_check_runs() {
        let project = LimitProject::new(
            json!({"argv": ["sh", "./check.sh"], "wall_seconds": 10}),
            "exit 0\n",
            json!({}),
        );
        let summary = harness::git_repo::worker_report(&project.work, TASK, "finished");
        let output = project.cli(&[
            "task",
            "report",
            TASK,
            "--actor",
            &format!("agent:{WORKER}"),
            "--summary",
            &summary,
        ]);
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && err.contains("wall_seconds"),
            "{err}"
        );
    }

    #[test]
    fn real_iso_checkfit_wall_timeout_is_unfinished() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = LimitProject::new(
            json!({"argv": ["sh", "./check.sh"], "wall_s": 10}),
            "while :; do :; done\n",
            json!({}),
        );
        project.report_unfinished("wall", "wall clock", 10000);
        let row = project.check_row();
        assert_eq!(row["limit"]["unit"], "ms");
        assert_eq!(row["limits"]["wallMs"], 10000);
        refused(
            project.cli(&["task", "close", TASK, "--actor", "human:operator"]),
            "could not finish",
        );
    }

    #[test]
    fn real_iso_checkfit_memory_limit_is_unfinished() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = LimitProject::new(
            json!({"argv": ["sh", "./check.sh"], "memory": "100m"}),
            "x=a\ni=0\nwhile [ \"$i\" -lt 28 ]; do x=\"$x$x\"; i=$((i+1)); done\nwhile :; do :; done\n",
            json!({}),
        );
        project.report_unfinished("memory", "memory", 100 * 1024 * 1024);
        let row = project.check_row();
        assert_eq!(row["limit"]["unit"], "bytes");
        assert_eq!(row["limits"]["memoryBytes"], 100 * 1024 * 1024);
    }

    #[test]
    fn real_iso_checkfit_processes_limit_is_unfinished() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = LimitProject::new(
            json!({"argv": ["sh", "./check.sh"], "processes": 16}),
            "i=0\nwhile [ \"$i\" -lt 60 ]; do sh -c 'j=0; while [ \"$j\" -lt 600000 ]; do j=$((j+1)); done' & i=$((i+1)); done\nwait\n",
            json!({}),
        );
        project.report_unfinished("processes", "processes", 16);
        assert_eq!(project.check_row()["limit"]["unit"], "tasks");
    }

    #[test]
    fn real_iso_checkfit_cpu_limit_is_unfinished() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = LimitProject::new(
            json!({"argv": ["sh", "./check.sh"], "cpu_s": 2}),
            "while :; do :; done\n",
            json!({}),
        );
        // The check never exits by itself; the processor limit must end it.
        let started = std::time::Instant::now();
        project.report_unfinished("cpu", "processor time", 2);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "cpu-limit run took {:?}",
            started.elapsed()
        );
        assert_eq!(project.check_row()["limit"]["unit"], "s");
    }

    #[test]
    fn real_iso_checkfit_write_limit_is_unfinished() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = LimitProject::new(
            json!({"argv": ["sh", "./check.sh"], "write": "10m"}),
            "x=\"0123456789abcdef\"\ni=0\nwhile [ \"$i\" -lt 16 ]; do x=\"$x$x\"; i=$((i+1)); done\nprintf '%s' \"$x$x$x$x$x$x$x$x$x$x$x$x$x$x$x$x$x$x$x$x\" > \"$TMPDIR/big\"\n",
            json!({}),
        );
        project.report_unfinished("write", "room to write", 10 * 1024 * 1024);
        assert_eq!(project.check_row()["limit"]["unit"], "bytes");
    }

    #[test]
    fn real_iso_checkfit_fast_failure_stays_failed() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        // Tight but unhit limits: a quick failure is judged, not excused.
        let project = LimitProject::new(
            json!({"argv": ["sh", "./check.sh"], "wall_s": 1800, "memory": "1g", "processes": 64, "write": "100m"}),
            "exit 7\n",
            json!({}),
        );
        let (_, output) = project.report();
        assert!(output.status.success());
        let stored = project.row();
        assert_eq!(stored["state"], "IN_PROGRESS");
        assert_eq!(stored["runnerEvidence"]["outcome"], "failed");
        let row = project.check_row();
        assert_eq!(row["exitCode"], 7);
        assert!(row["limit"].is_null());
        assert_eq!(stored["reworkRound"], 1);
    }

    #[test]
    fn real_iso_checkfit_check_limits_clamp_to_budget() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        // The check asks for more memory than the project allows: the run
        // holds to the budget, and the enforced numbers are recorded.
        let project = LimitProject::new(
            json!({"argv": ["sh", "./check.sh"], "memory": "2g"}),
            "exit 0\n",
            json!({"memory": {"worker": "512m"}}),
        );
        let (_, output) = project.report();
        assert!(output.status.success());
        assert_eq!(project.row()["runnerEvidence"]["outcome"], "passed");
        let row = project.check_row();
        assert!(row["limit"].is_null());
        assert_eq!(row["limits"]["memoryBytes"], 512 * 1024 * 1024);
        assert_eq!(row["limits"]["wallMs"], 1_800_000);
        assert_eq!(row["limits"]["cpuS"], 1800);
        let host = wefton_isolation_rules::space_budget::HostCaps::linux();
        let tasks =
            wefton_isolation_rules::iso_policy::default_task_limit("worker", host.logical_cpus);
        assert_eq!(row["limits"]["processes"], tasks);
        assert_eq!(row["limits"]["writeBytes"], 256 * 1024 * 1024);
    }

    #[test]
    fn real_iso_checkfit_shared_memory_is_private_and_sized() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        // A 1 GiB check room: its own /dev/shm is a quarter, 256 MiB,
        // mode 1777, and Python semaphores with a pool of four run.
        let project = LimitProject::new(
            json!({"argv": ["sh", "./check.sh"], "memory": "1g"}),
            "set -e\ntest \"$(stat -c %a /dev/shm)\" = 1777\ntest \"$(df -B1 --output=size /dev/shm | tail -1)\" = 268435456\npython3 ./shm_probe.py\n",
            json!({}),
        );
        fs::write(
            project.work.join("shm_probe.py"),
            "from multiprocessing import Semaphore, Lock, Pool\ndef sq(x):\n    return x * x\ndef main():\n    s = Semaphore(1)\n    s.acquire()\n    s.release()\n    Lock()\n    print(\"SEM-OK\")\n    print(sorted(Pool(4).map(sq, range(8))))\nif __name__ == \"__main__\":\n    main()\n",
        )
        .unwrap();
        let (_, output) = project.report();
        assert!(
            output.status.success(),
            "report: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(project.row()["runnerEvidence"]["outcome"], "passed");
        let row = project.check_row();
        assert!(row["limit"].is_null());
        assert_eq!(row["limits"]["memoryBytes"], 1024 * 1024 * 1024);
    }
}
