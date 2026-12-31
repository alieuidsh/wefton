//! A check starts the project's own tools. Whatever a
//! worker's seat of this project can run, the check can run: the Rust
//! toolchain for a Rust project, the host tools for the rest. Through the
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

    const PROJECT: &str = "project_0000000000000000000000000000d701";
    const WORKER: &str = "agent_0000000000000000000000000000d702";
    const TASK: &str = "task_0000000000000000000000000000d703";

    struct ToolProject {
        prod: harness::Prod,
        work: std::path::PathBuf,
        home: std::path::PathBuf,
    }

    /// A stub Rust toolchain in the fixture home, so the check sees the
    /// project's toolchain without depending on the lane's: `cargo` and
    /// `rustc` exit 0, which is all a check needs from them here.
    fn stub_toolchain(home: &std::path::Path) {
        let rustup = home.join(".rustup");
        let toolchain = rustup.join("toolchains/stable-fixture");
        fs::create_dir_all(toolchain.join("lib/rustlib")).unwrap();
        fs::create_dir(toolchain.join("bin")).unwrap();
        fs::write(
            rustup.join("settings.toml"),
            "default_toolchain = \"stable-fixture\"",
        )
        .unwrap();
        for tool in ["cargo", "rustc"] {
            wefton_testkit::exec_fixture::write_executable(
                &toolchain.join("bin").join(tool),
                b"#!/bin/sh\nexit 0\n",
                0o755,
            )
            .unwrap();
        }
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

    impl ToolProject {
        /// A project whose one required check is `check`, running `script`,
        /// with `files` added to the worker repo next to the script.
        fn new(check: Value, script: &str, files: &[(&str, &str)]) -> Self {
            let prod = harness::Prod::new();
            let data = prod.data_dir();
            let home = data.join("home");
            fs::create_dir(&home).unwrap();
            stub_toolchain(&home);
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
            for (name, content) in files {
                let path = work.join(name);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).unwrap();
                }
                fs::write(path, content).unwrap();
            }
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
            let policy = json!({
                "review": {"mode":"t3-only", "max_rework_rounds": 1},
                "required_checks": ["configured-check"],
                "sandbox_checks": {"configured-check": check},
            });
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
            let project = Self { prod, work, home };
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
            let out = ext::run_wefton_with_home(self.prod.data_dir(), args, &self.home);
            eprintln!(
                "wefton {args:?} -> {} {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
            out
        }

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

        fn check_row(&self) -> Value {
            self.row()["checks"][0].clone()
        }
    }

    const RUST_FILES: [(&str, &str); 2] = [
        (
            "Cargo.toml",
            "[package]\nname = \"fixture\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
        ),
        (
            "src/lib.rs",
            "#[cfg(test)] mod tests { #[test] fn it_works() { assert_eq!(1, 1); } }\n",
        ),
    ];

    #[test]
    fn real_iso_checkfit_sh_check_runs_cargo() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        // The stub toolchain in the fixture home stands in for the lane's.
        // A shell check of a Rust project sees the project's toolchain.
        let project = ToolProject::new(
            json!({"argv": ["sh", "./check.sh"]}),
            "cargo --version\n",
            &RUST_FILES,
        );
        let (_, output) = project.report();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(project.row()["runnerEvidence"]["outcome"], "passed");
        assert_eq!(project.check_row()["exitCode"], 0);
    }

    #[test]
    fn real_iso_checkfit_cargo_test_runs_for_rust_project() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        // The stub toolchain in the fixture home stands in for the lane's.
        // The rehearsal's case: a required check that builds and tests.
        let project = ToolProject::new(
            json!({"argv": ["sh", "./check.sh"], "wall_s": 600}),
            "cargo test --offline 2>&1\n",
            &RUST_FILES,
        );
        let (_, output) = project.report();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(project.row()["runnerEvidence"]["outcome"], "passed");
        assert_eq!(project.check_row()["exitCode"], 0);
    }

    #[test]
    fn real_iso_checkfit_sh_check_runs_host_python() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        // Host tools a seat has, a check has: python3 via the system binds.
        let project = ToolProject::new(
            json!({"argv": ["sh", "./check.sh"]}),
            "python3 --version\n",
            &[(
                "pyproject.toml",
                "[project]\nname = \"fixture\"\nversion = \"0.0.0\"\n",
            )],
        );
        let (_, output) = project.report();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(project.row()["runnerEvidence"]["outcome"], "passed");
        assert_eq!(project.check_row()["exitCode"], 0);
    }
}
