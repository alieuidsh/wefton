//! `project limits spaces` through the installed binary.

#[cfg(target_os = "linux")]
#[path = "support/sandbox_test_support.rs"]
mod sandbox_test_support;

#[cfg(target_os = "linux")]
mod linux {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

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
        // Activate the data dir through the sandbox init helper.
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
        // Newer opens print {"id":..}; older ones print {"project":{"id":..}}.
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
        use std::collections::BTreeMap;
        use std::time::Duration;
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::StatePorts;
        use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
        let store = open_file_store(FileStoreOptions {
            dir: fixture.data.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: fixture.data.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        });
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&fixture.data).unwrap();
        let creds =
            wefton_host_state::signin_store::host_credential_store(&fixture.data, vec![]).unwrap();
        let state = storage_state_ports(store, audit, Box::new(fs), Box::new(creds));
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

    #[test]
    fn real_iso_spaces_text_lists_both_spaces_with_configured_values() {
        if skip_unmapped_root() {
            eprintln!("SKIP: unmapped root in the sandbox");
            return;
        }
        let fixture = fixture();
        insert_agent(&fixture, "agent_w1", "worker", None);
        insert_agent(&fixture, "agent_r1", "reviewer", None);
        let set = fixture.run(&[
            "project",
            "limits",
            "set",
            "memory.worker=4g",
            "disk.worker=16g",
            "--project",
            &fixture.project,
            "--actor",
            "human:test",
        ]);
        assert!(set.status.success(), "{}", stderr(&set));
        let out = fixture.run(&["project", "limits", "spaces", "--project", &fixture.project]);
        assert!(out.status.success(), "{}", stderr(&out));
        let text = stdout(&out);
        assert!(
            text.starts_with(&format!("project {} spaces 2\n", fixture.project)),
            "{text}"
        );
        assert!(
            text.contains("agent_w1 worker memory 4g project_limits"),
            "{text}"
        );
        assert!(
            text.contains("agent_w1 worker disk 16g project_limits"),
            "{text}"
        );
        assert!(
            text.contains("agent_r1 reviewer memory 2g role_default"),
            "{text}"
        );
        // Plain words in text; the machine tokens live in JSON only.
        assert!(
            text.contains("never started since the limits update"),
            "{text}"
        );
        assert!(
            !text.contains("not_applied") && !text.contains("launch_refused"),
            "{text}"
        );
    }

    #[test]
    fn real_iso_spaces_json_carries_the_same_values_as_text() {
        if skip_unmapped_root() {
            eprintln!("SKIP: unmapped root in the sandbox");
            return;
        }
        let fixture = fixture();
        insert_agent(&fixture, "agent_w1", "worker", None);
        let text =
            stdout(&fixture.run(&["project", "limits", "spaces", "--project", &fixture.project]));
        let json = fixture.run(&[
            "project",
            "limits",
            "spaces",
            "--project",
            &fixture.project,
            "--json",
        ]);
        assert!(json.status.success(), "{}", stderr(&json));
        let parsed: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
        assert_eq!(parsed["projectId"], fixture.project);
        let spaces = parsed["spaces"].as_array().unwrap();
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces[0]["spaceId"], "agent_w1");
        assert_eq!(spaces[0]["configured"]["memory"]["value"], "6g");
        assert_eq!(spaces[0]["configured"]["processes"]["unit"], "tasks");
        assert!(
            text.contains("agent_w1 worker memory 6g role_default"),
            "{text}"
        );
    }

    #[test]
    fn real_iso_spaces_single_space_filters_and_unknown_refuses_bilingual() {
        if skip_unmapped_root() {
            eprintln!("SKIP: unmapped root in the sandbox");
            return;
        }
        let fixture = fixture();
        insert_agent(&fixture, "agent_w1", "worker", None);
        let one = fixture.run(&[
            "project",
            "limits",
            "spaces",
            "--project",
            &fixture.project,
            "--space",
            "agent_w1",
        ]);
        assert!(one.status.success(), "{}", stderr(&one));
        assert!(stdout(&one).contains("spaces 1"), "{}", stdout(&one));
        for extra in [&["--json"][..], &[][..]] {
            let mut args = vec![
                "project".to_string(),
                "limits".to_string(),
                "spaces".to_string(),
                "--project".to_string(),
                fixture.project.clone(),
                "--space".to_string(),
                "agent_nope".to_string(),
            ];
            args.extend(extra.iter().map(|word| word.to_string()));
            let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
                .current_dir(&fixture.repo)
                .env("WEFTON_LANG", "en")
                .args(&args)
                .arg("--data-dir")
                .arg(&fixture.data)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
            // With `--json` the refusal is the JSON answer on stdout.
            let error = if extra.contains(&"--json") {
                stdout(&output)
            } else {
                assert!(stdout(&output).is_empty(), "{}", stdout(&output));
                stderr(&output)
            };
            assert!(error.contains("reason=space_unknown"), "{error}");
            assert!(error.contains("沒有這個空間"), "{error}");
        }
    }

    #[test]
    fn real_iso_spaces_rejects_actor_and_disk_round_trips() {
        if skip_unmapped_root() {
            eprintln!("SKIP: unmapped root in the sandbox");
            return;
        }
        let fixture = fixture();
        let refused = fixture.run(&[
            "project",
            "limits",
            "spaces",
            "--project",
            &fixture.project,
            "--actor",
            "human:test",
        ]);
        assert_eq!(refused.status.code(), Some(2), "{}", stderr(&refused));
        let set = fixture.run(&[
            "project",
            "limits",
            "set",
            "disk.worker=16g",
            "--project",
            &fixture.project,
            "--actor",
            "human:test",
        ]);
        assert!(set.status.success(), "{}", stderr(&set));
        let show = fixture.run(&["project", "limits", "show", "--project", &fixture.project]);
        assert!(show.status.success(), "{}", stderr(&show));
        let body = stdout(&show);
        assert!(body.contains("\"disk\""), "{body}");
        assert!(body.contains("16g"), "{body}");
        let bad = fixture.run(&[
            "project",
            "limits",
            "set",
            "disk.worker=huge",
            "--project",
            &fixture.project,
            "--actor",
            "human:test",
        ]);
        assert!(!bad.status.success());
        let error = stderr(&bad);
        assert!(error.contains("reason=disk_invalid"), "{error}");
        assert!(error.contains("必須"), "{error}");
    }

    #[test]
    fn scope_helper_detect_budgets_match_resolved_launch_timeout() {
        // The adapter layer may not depend on the rules layer, so the
        // detect budget is a literal in ScopeLimits; this app-layer test
        // pins every fixed helper budget to the resolved value it must
        // equal. There is no default: each budget is named.
        let resolved = std::time::Duration::from_millis(
            wefton_isolation_rules::space_budget::LAUNCH_TIMEOUT_MS,
        );
        assert_eq!(
            wefton_isolation_backends::bwrap_launch::ScopeLimits::probe().detect_budget(),
            resolved,
        );
        assert_eq!(
            wefton_isolation_backends::bwrap_launch::ScopeLimits::tool().detect_budget(),
            resolved,
        );
        assert_eq!(
            wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0)
                .unwrap()
                .detect_budget(),
            resolved,
        );
    }
}
