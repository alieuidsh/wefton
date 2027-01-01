//! A detected check is tried once on the project as
//! it stands, before it becomes required. Passes: required, with its
//! measured time. Fails or unfinished: the person is told, it stays
//! unrequired until one command requires it, and `status` says so. No
//! prompts anywhere: the same outcome lands in the answer and in status.
//! Through the installed command; the trial runs for real.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use crate::harness::sandbox_skip::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[path = "support/sandbox_test_support.rs"]
mod sandbox_test_support;

mod trial {
    use super::*;

    struct Fixture {
        _guard: tempfile::TempDir,
        root: PathBuf,
        repo: PathBuf,
        data: PathBuf,
        evidence: PathBuf,
        worktree: PathBuf,
    }

    fn git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn have_bwrap() -> bool {
        Command::new("/usr/bin/bwrap")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    }

    fn fixture_with_test_sh(script: &str) -> Fixture {
        fixture_with_script(Some(script))
    }

    fn fixture_without_checks() -> Fixture {
        fixture_with_script(None)
    }

    fn fixture_with_script(script: Option<&str>) -> Fixture {
        let guard = tempfile::tempdir().unwrap();
        let root = guard.path().canonicalize().unwrap();
        let repo = root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("one.txt"), "one").unwrap();
        if let Some(script) = script {
            std::fs::write(repo.join("test.sh"), script).unwrap();
        }
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "one"]);
        let data = root.join("data");
        std::fs::create_dir_all(data.join("sandbox")).unwrap();
        let evidence = root.join("evidence");
        std::fs::create_dir(&evidence).unwrap();
        let worktree = root.join("worker");
        Fixture {
            _guard: guard,
            root,
            repo,
            data,
            evidence,
            worktree,
        }
    }

    /// The activation dance, but the trial runs real checks, so the
    /// sandbox records the real bwrap, not the stub.
    fn activate(fixture: &Fixture) {
        use std::os::unix::fs::PermissionsExt;
        let bin = fixture.root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        wefton_testkit::exec_fixture::write_executable(
            &bin.join("podman"),
            b"#!/bin/sh\nexit 0\n",
            0o755,
        )
        .unwrap();
        std::os::unix::fs::symlink("/usr/bin/bwrap", bin.join("bwrap")).unwrap();
        let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .current_dir(&fixture.repo)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .args([
                "--exact",
                "checkfit_trial::sandbox_test_support::run",
                "--nocapture",
            ])
            .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
            .env("WEFTON_TEST_SANDBOX_DATA", &fixture.data)
            .output()
            .unwrap();
        assert!(
            init.status.success(),
            "{}",
            String::from_utf8_lossy(&init.stderr)
        );
        let roots = fixture.data.join("sandbox/approved-roots.json");
        std::fs::write(
            &roots,
            serde_json::json!({"write": [fixture.root]}).to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&roots, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    impl Fixture {
        fn open(&self) -> Output {
            crate::harness::ext::wefton_command()
                .current_dir(&self.repo)
                .args([
                    "project",
                    "open",
                    "--actor",
                    "human:test",
                    "--name",
                    "demo",
                    "--repo",
                    self.repo.to_str().unwrap(),
                    "--worktree",
                    self.worktree.to_str().unwrap(),
                    "--evidence-dir",
                    self.evidence.to_str().unwrap(),
                    "--owner-agent",
                    "worker-1",
                    "--data-dir",
                    self.data.to_str().unwrap(),
                ])
                .output()
                .unwrap()
        }

        fn run(&self, args: &[&str]) -> Output {
            crate::harness::ext::wefton_command()
                .current_dir(&self.repo)
                .args(args)
                .arg("--data-dir")
                .arg(&self.data)
                .output()
                .unwrap()
        }

        fn printed(&self, line: &str) -> serde_json::Value {
            let words = shlex::split(line).unwrap();
            assert_eq!(words[0], "wefton");
            answer(
                &crate::harness::ext::wefton_command()
                    .current_dir(&self.repo)
                    .env_remove("WEFTON_ACTOR")
                    .env_remove("WEFTON_DATA_DIR")
                    .args(&words[1..])
                    .output()
                    .unwrap(),
            )
        }

        fn wait_for_trial(&self, id: &str, outcome: &str) -> serde_json::Value {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                let shown = answer(&self.run(&[
                    "project",
                    "checks",
                    "show",
                    "--project",
                    id,
                    "--actor",
                    "human:test",
                ]));
                if shown["checksTrial"][0]["outcome"] == outcome {
                    return shown;
                }
                assert!(
                    std::time::Instant::now() < end,
                    "expected {outcome} trial: {shown}"
                );
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }

        fn policy(&self, id: &str) -> serde_json::Value {
            let store = wefton_storage::st_store::open_file_store(
                wefton_storage::st_store::FileStoreOptions {
                    dir: self.data.clone(),
                    lock_timeout: std::time::Duration::from_secs(10),
                    max_cache_bytes: 1024 * 1024,
                },
            );
            use wefton_state_ports::store::StorePort;
            let row = store.get("projects", id).unwrap().unwrap();
            serde_json::from_str(&wefton_storage::st_audit_log::canonical_json(
                &wefton_foundation::core_error::JsonValue::Object(row.fields.clone()),
            ))
            .unwrap()
        }
    }

    impl Fixture {
        fn reopen(&self, extra: &[&str]) -> Output {
            let mut args = vec![
                "project".to_owned(),
                "open".to_owned(),
                "--actor".to_owned(),
                "human:test".to_owned(),
                "--repo".to_owned(),
                self.repo.to_str().unwrap().to_owned(),
            ];
            args.extend(extra.iter().map(|flag| (*flag).to_owned()));
            crate::harness::ext::wefton_command()
                .current_dir(&self.repo)
                .args(&args)
                .arg("--data-dir")
                .arg(&self.data)
                .output()
                .unwrap()
        }
    }

    fn answer(output: &Output) -> serde_json::Value {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    #[test]
    fn real_iso_checkfit_trial_passing_check_becomes_required() {
        if skip_unmapped_root() || !have_bwrap() {
            eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
            return;
        }
        let fixture = fixture_with_test_sh("#!/bin/sh\nexit 0\n");
        activate(&fixture);
        let opened = answer(&fixture.open());
        assert_eq!(opened["checksSource"], "detected");
        assert_eq!(opened["requiredChecks"], serde_json::json!(["test"]));
        let id = opened["id"].as_str().unwrap();
        let trial = fixture.wait_for_trial(id, "passed");
        assert_eq!(trial["checksTrial"][0]["name"], "test");
        assert_eq!(trial["requiredChecks"], serde_json::json!(["test"]));
        let record = fixture.policy(id);
        // Required, with its measured time.
        assert_eq!(
            record["policy"]["required_checks"],
            serde_json::json!(["test"])
        );
        assert!(
            record["policy"]["sandbox_checks"]["test"]["measured_ms"]
                .as_u64()
                .is_some_and(|ms| ms > 0),
            "no measured time: {record}"
        );
        // Nothing pending in status.
        let status = answer(&fixture.run(&["status"]));
        assert!(
            status
                .get("checksTrialPending")
                .is_none_or(|pending| pending.get(id).is_none()),
            "trial pending after a pass: {status}"
        );
    }

    #[test]
    fn real_iso_checkfit_trial_failing_check_needs_person() {
        if skip_unmapped_root() || !have_bwrap() {
            eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
            return;
        }
        let fixture = fixture_with_test_sh("#!/bin/sh\necho broken >&2\nexit 1\n");
        activate(&fixture);
        let opened = answer(&fixture.open());
        assert_eq!(opened["checksSource"], "detected");
        assert_eq!(opened["requiredChecks"], serde_json::json!(["test"]));
        let id = opened["id"].as_str().unwrap().to_owned();
        let trial = fixture.wait_for_trial(&id, "failed");
        assert_eq!(trial["checksTrial"][0]["name"], "test");
        // The person is told what happened and which command requires it.
        let detail = trial["checksTrial"][0]["detail"].as_str().unwrap_or("");
        assert!(!detail.is_empty(), "no failure detail: {trial}");
        let require = trial["checksTrial"][0]["require"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            require.contains("project checks require")
                && require.contains(&id)
                && require.contains("--actor human:test"),
            "no require command: {opened}"
        );
        // And status says so too.
        let status = answer(&fixture.run(&["status"]));
        let entry = &status["checksTrialPending"][&id][0];
        assert_eq!(entry["check"], serde_json::json!("test"), "{status}");
        assert!(
            entry["message"]
                .as_str()
                .is_some_and(|message| message.contains("did not pass on main")),
            "status hides the pending trial: {status}"
        );
        assert!(
            entry["command"]
                .as_str()
                .is_some_and(|command| command.contains("project checks require")
                    && command.contains(id.as_str())),
            "status hides the require command: {status}"
        );
        // A worker cannot require it: the definition is not theirs to change.
        let refused = fixture.run(&[
            "project",
            "checks",
            "require",
            "--project",
            &id,
            "--check",
            "test",
            "--actor",
            "agent:worker-1",
        ]);
        assert!(
            !refused.status.success(),
            "a worker required a check: {}",
            String::from_utf8_lossy(&refused.stdout)
        );
        let required = fixture.printed(&require);
        assert_eq!(required["requiredChecks"], serde_json::json!(["test"]));
        let status = answer(&fixture.run(&["status"]));
        assert!(
            status
                .get("checksTrialPending")
                .is_none_or(|pending| pending.get(&id).is_none()),
            "still pending after require: {status}"
        );
    }

    #[test]
    fn real_iso_checkfit_trials_selected_main_even_when_checkout_has_other_checks() {
        if skip_unmapped_root() || !have_bwrap() {
            eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
            return;
        }
        for missing in [false, true] {
            let fixture = fixture_with_test_sh("exit 0\n");
            git(&fixture.repo, &["switch", "-qc", "topic"]);
            if missing {
                git(&fixture.repo, &["rm", "-q", "test.sh"]);
            } else {
                std::fs::write(fixture.repo.join("test.sh"), "exit 42\n").unwrap();
            }
            git(&fixture.repo, &["commit", "-qam", "side"]);
            activate(&fixture);
            let opened = answer(&fixture.reopen(&["--main-branch", "main"]));
            assert_eq!(opened["checksSource"], "detected", "{opened}");
            let id = opened["id"].as_str().unwrap();
            let trial = fixture.wait_for_trial(id, "passed");
            assert_eq!(trial["requiredChecks"], serde_json::json!(["test"]));
            assert_eq!(
                fixture.policy(id)["checkTrials"]["test"]["main"],
                opened["head"]
            );
        }
    }

    #[test]
    fn real_iso_checkfit_reopen_retries_failed_trial() {
        if skip_unmapped_root() || !have_bwrap() {
            eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
            return;
        }
        let fixture = fixture_with_test_sh("#!/bin/sh\nexit 1\n");
        activate(&fixture);
        let opened = answer(&fixture.open());
        assert_eq!(opened["requiredChecks"], serde_json::json!(["test"]));
        let id = opened["id"].as_str().unwrap().to_owned();
        fixture.wait_for_trial(&id, "failed");
        // Keep the checkout at the old, failed tip when reopening.
        git(&fixture.repo, &["branch", "topic"]);
        std::fs::write(fixture.repo.join("test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        git(&fixture.repo, &["branch", "-M", "main"]);
        git(&fixture.repo, &["add", "."]);
        git(&fixture.repo, &["commit", "-qm", "fix"]);
        git(&fixture.repo, &["switch", "-q", "topic"]);
        let reopened = answer(&fixture.reopen(&[]));
        assert_eq!(reopened["reused"], true);
        assert_eq!(reopened["checksSource"], "detected");
        let trial = fixture.wait_for_trial(&id, "passed");
        assert_eq!(trial["requiredChecks"], serde_json::json!(["test"]));
        let record = fixture.policy(&id);
        assert_eq!(
            record["policy"]["required_checks"],
            serde_json::json!(["test"])
        );
    }

    #[test]
    fn real_iso_checkfit_reopen_keeps_person_required_check() {
        if skip_unmapped_root() || !have_bwrap() {
            eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
            return;
        }
        let fixture = fixture_with_test_sh("#!/bin/sh\nexit 1\n");
        activate(&fixture);
        let opened = answer(&fixture.open());
        let id = opened["id"].as_str().unwrap().to_owned();
        fixture.wait_for_trial(&id, "failed");
        // The person's word requires the failing check.
        let required = answer(&fixture.run(&[
            "project",
            "checks",
            "require",
            "--project",
            &id,
            "--check",
            "test",
            "--actor",
            "human:test",
        ]));
        assert_eq!(required["requiredChecks"], serde_json::json!(["test"]));
        // A reopen at the same Git commit reuses the trial and preserves
        // the person's decision to require the check.
        let first = answer(&fixture.reopen(&[]));
        assert_eq!(first["checksTrial"][0]["outcome"], "failed");
        assert_eq!(first["requiredChecks"], serde_json::json!(["test"]));
        git(&fixture.repo, &["branch", "-M", "work"]);
        let blocked = fixture.reopen(&[]);
        assert!(
            !blocked.status.success(),
            "missing main branch must refuse reopen"
        );
        let blocked_err = String::from_utf8_lossy(&blocked.stderr).into_owned();
        assert!(
            blocked_err.contains("main_branch_missing")
                && blocked_err.contains("main")
                && blocked_err.contains("wefton project set-main-branch"),
            "unexpected reopen refusal: {blocked_err}"
        );
        assert_eq!(
            fixture.policy(&id)["policy"]["requiredChecks"],
            serde_json::json!(["test"])
        );
        git(&fixture.repo, &["branch", "-M", "main"]);
        let reopened = answer(&fixture.reopen(&[]));
        assert_eq!(reopened["checksTrial"], serde_json::json!([]));
        assert_eq!(reopened["requiredChecks"], serde_json::json!(["test"]));
    }

    #[test]
    fn real_iso_checkfit_reopen_applies_rename() {
        if skip_unmapped_root() || !have_bwrap() {
            eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
            return;
        }
        let fixture = fixture_without_checks();
        activate(&fixture);
        let opened = answer(&fixture.open());
        assert_eq!(opened["reused"], false);
        let id = opened["id"].as_str().unwrap().to_owned();
        // The same name is affirmed, not refused.
        let same = answer(&fixture.reopen(&["--name", "demo"]));
        assert_eq!(same["reused"], true);
        assert_eq!(same["id"], id);
        // Another name applies.
        let renamed = answer(&fixture.reopen(&["--name", "renamed"]));
        assert_eq!(renamed["reused"], true);
        assert_eq!(renamed["name"], "renamed");
        assert_eq!(renamed["applied"], serde_json::json!(["name"]));
        let record = fixture.policy(&id);
        assert_eq!(record["name"], "renamed");
    }

    #[test]
    fn real_iso_checkfit_reopen_refuses_creation_flags_with_commands() {
        if skip_unmapped_root() || !have_bwrap() {
            eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
            return;
        }
        let fixture = fixture_without_checks();
        activate(&fixture);
        let opened = answer(&fixture.open());
        let id = opened["id"].as_str().unwrap().to_owned();
        let checks_file = fixture.repo.join("checks.json");
        std::fs::write(&checks_file, r#"{"lint":{"argv":["sh","lint.sh"]}}"#).unwrap();
        let hint = opened["checksHint"].as_str().unwrap();
        let set = fixture.printed(&hint[hint.find("wefton project checks set").unwrap()..]);
        assert_eq!(set["requiredChecks"], serde_json::json!(["lint"]));

        let replacement = fixture.root.join("new checks.json");
        std::fs::write(&replacement, r#"{"suite":{"argv":["sh","suite.sh"]}}"#).unwrap();
        let refused = fixture.reopen(&["--sandbox-checks", replacement.to_str().unwrap()]);
        assert!(!refused.status.success(), "checks file silently ignored");
        let error = String::from_utf8_lossy(&refused.stderr);
        let start = error.find("wefton project checks set").unwrap();
        let (command, _) = error[start..].split_once(" / 專案").unwrap();
        let set = fixture.printed(command);
        assert_eq!(set["checksSource"], "file");
        assert_eq!(set["requiredChecks"], serde_json::json!(["suite"]));
        // Another owner: the stored copy stays, so the reopen reuses;
        // taking the lead is the leader-acquire command's work.
        let reused = answer(&fixture.reopen(&["--owner-agent", "someone-else"]));
        assert_eq!(reused["reused"], true);
        assert_eq!(reused["id"], id);
        // Another worktree cannot replace the published copy on reopen.
        let elsewhere = fixture.reopen(&[
            "--worktree",
            fixture.root.join("elsewhere").to_str().unwrap(),
        ]);
        assert!(!elsewhere.status.success());
        assert!(String::from_utf8_lossy(&elsewhere.stderr).contains("paths are fixed at open"));
        let plain = answer(&fixture.reopen(&[]));
        assert_eq!(plain["reused"], true);
        assert_eq!(plain["id"], id);
    }

    #[test]
    fn real_iso_checkfit_checks_set_prunes_stale_trials() {
        if skip_unmapped_root() || !have_bwrap() {
            eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
            return;
        }
        let fixture = fixture_with_test_sh("#!/bin/sh\nexit 1\n");
        activate(&fixture);
        let opened = answer(&fixture.open());
        let id = opened["id"].as_str().unwrap().to_owned();
        assert_eq!(opened["requiredChecks"], serde_json::json!(["test"]));
        fixture.wait_for_trial(&id, "failed");
        // A worker cannot replace the checks either.
        let checks_file = fixture.root.join("checks.json");
        std::fs::write(&checks_file, r#"{"lint":{"argv":["sh","lint.sh"]}}"#).unwrap();
        let refused = fixture.run(&[
            "project",
            "checks",
            "set",
            "--project",
            &id,
            "--file",
            checks_file.to_str().unwrap(),
            "--actor",
            "agent:worker-1",
        ]);
        assert!(!refused.status.success(), "a worker replaced the checks");
        // The person's set replaces everything, with no trial: explicit
        // is required at once, and the stale trial leaves status.
        let set = answer(&fixture.run(&[
            "project",
            "checks",
            "set",
            "--project",
            &id,
            "--file",
            checks_file.to_str().unwrap(),
            "--actor",
            "human:test",
        ]));
        assert_eq!(set["requiredChecks"], serde_json::json!(["lint"]));
        let status = answer(&fixture.run(&["status"]));
        assert!(
            status
                .get("checksTrialPending")
                .is_none_or(|pending| pending.get(&id).is_none()),
            "stale trial still pending: {status}"
        );
    }

    #[test]
    fn real_iso_checkfit_checks_show_lists_required_with_definitions() {
        if skip_unmapped_root() || !have_bwrap() {
            eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
            return;
        }
        let fixture = fixture_with_test_sh("#!/bin/sh\nexit 0\n");
        activate(&fixture);
        let opened = answer(&fixture.open());
        let id = opened["id"].as_str().unwrap().to_owned();
        let shown = fixture.wait_for_trial(&id, "passed");
        assert_eq!(shown["project"], serde_json::json!(id));
        assert_eq!(shown["requiredChecks"], serde_json::json!(["test"]));
        let check = &shown["checks"]["test"];
        assert_eq!(check["argv"], serde_json::json!(["sh", "./test.sh"]));
        assert!(check["wallS"].as_u64().is_some_and(|s| s > 0));
        assert!(check["cpuS"].as_u64().is_some_and(|s| s > 0));
        assert!(
            check["measuredMs"].as_u64().is_some_and(|ms| ms > 0),
            "no measured time: {shown}"
        );
        assert_eq!(check["trial"], "passed");
    }

    #[test]
    fn real_iso_checkfit_checks_show_after_set_and_missing_project() {
        if skip_unmapped_root() || !have_bwrap() {
            eprintln!("SKIP: sandbox needs mapped root and bubblewrap");
            return;
        }
        let fixture = fixture_without_checks();
        activate(&fixture);
        let opened = answer(&fixture.open());
        let id = opened["id"].as_str().unwrap().to_owned();
        let checks_file = fixture.root.join("checks.json");
        std::fs::write(
            &checks_file,
            r#"{"lint":{"argv":["sh","lint.sh"],"wall_s":120,"memory":"1g"}}"#,
        )
        .unwrap();
        let set = answer(&fixture.run(&[
            "project",
            "checks",
            "set",
            "--project",
            &id,
            "--file",
            checks_file.to_str().unwrap(),
            "--actor",
            "human:test",
        ]));
        assert_eq!(set["requiredChecks"], serde_json::json!(["lint"]));
        // Anyone may look: no actor flag needed.
        let shown = answer(&fixture.run(&["project", "checks", "show", "--project", &id]));
        assert_eq!(shown["requiredChecks"], serde_json::json!(["lint"]));
        let check = &shown["checks"]["lint"];
        assert_eq!(check["argv"], serde_json::json!(["sh", "lint.sh"]));
        assert_eq!(check["wallS"], 120);
        assert_eq!(check["memory"], "1g");
        assert_eq!(check["trial"], serde_json::Value::Null);
        // A missing project refuses in both languages.
        let missing = fixture.run(&[
            "project",
            "checks",
            "show",
            "--project",
            "project_00000000000000000000000000000000",
        ]);
        assert!(!missing.status.success(), "show of a ghost passed");
        let error = String::from_utf8_lossy(&missing.stderr).into_owned();
        assert!(
            error.contains("does not exist") && error.contains("不存在"),
            "not bilingual: {error}"
        );
    }

    #[test]
    fn checkfit_reopen_with_unrecorded_check_source_keeps_the_project() {
        // A source can be missing in an interrupted first open even after
        // the project's policy was written. It is still a usable project.
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let fixture = fixture_with_script(None);
        let roots = fixture.data.join("sandbox/approved-roots.json");
        std::fs::write(
            &roots,
            serde_json::json!({"write": [fixture.root]}).to_string(),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&roots, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: fixture.data.clone(),
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 1024 * 1024,
            });
        let policy = wefton_storage::st_state_files::parse_json_text(
            &serde_json::json!({
                "sandbox_checks": {"test": {"argv": ["sh", "./test.sh"]}},
            })
            .to_string(),
        )
        .unwrap();
        let repo = wefton_foundation::core_error::JsonValue::String(
            fixture.repo.to_str().unwrap().to_owned(),
        );
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "name".to_owned(),
            wefton_foundation::core_error::JsonValue::String("demo".to_owned()),
        );
        fields.insert("repo".to_owned(), repo);
        fields.insert(
            "openedBy".to_owned(),
            wefton_foundation::core_error::JsonValue::String("human:operator".to_owned()),
        );
        fields.insert(
            "createdAt".to_owned(),
            wefton_foundation::core_error::JsonValue::String("2025-01-01T00:00:00.000Z".to_owned()),
        );
        fields.insert("policy".to_owned(), policy);
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: "project_0000000000000000000000000000cf06".into(),
                    fields,
                },
            )
            .unwrap();
        drop(store);
        let output = answer(&fixture.reopen(&[]));
        assert_eq!(output["id"], "project_0000000000000000000000000000cf06");
        assert_eq!(output["reused"], true);
        assert_eq!(output["checksHintReason"], "checks_source_unrecorded");
        assert!(
            output["checksHint"]
                .as_str()
                .unwrap()
                .contains("wefton project checks show")
        );
    }
}
