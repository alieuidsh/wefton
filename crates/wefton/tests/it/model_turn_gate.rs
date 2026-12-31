//! A model turn outside an agent session passes the same gate as a session
//! turn: pause, budget, account. The second reading of scanned pages is the
//! only such sender.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use wefton::app_entry::tier2_runtime::{AppTier2Runtime, gate::SendPolicy};
use wefton::library_command::run_with_embedder;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::{service_graph, service_handles};
use wefton_library::tier2::{Tier2Runtime as _, VENDOR_CODEX, stop_notice};
use wefton_state_ports::store::{StatePorts, StorePort as _};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store, storage_state_ports};

struct Rig {
    _dir: tempfile::TempDir,
    data: PathBuf,
    script: PathBuf,
}

impl Rig {
    fn new(script_body: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fs::create_dir_all(data.join("locks")).unwrap();
        let script = dir.path().join("runtime.sh");
        fs::write(&script, format!("#!/bin/sh\n{script_body}\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            _dir: dir,
            data,
            script,
        }
    }

    fn runtime(&self, policy: SendPolicy) -> AppTier2Runtime {
        AppTier2Runtime::new(self.data.clone())
            .with_injected_script(VENDOR_CODEX, &self.script)
            .with_policy(policy)
    }

    fn policy(&self) -> SendPolicy {
        SendPolicy::unattended(&self.data, "lib")
    }

    fn state(&self) -> impl StatePorts + use<> {
        storage_state_ports(
            self.store(),
            open_audit_log(AuditLogOptions {
                file: self.data.join(wefton_foundation::AUDIT_LOG_FILE),
                lock_timeout: Duration::from_secs(10),
                max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
            }),
            Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&self.data).unwrap()),
            Box::new(
                wefton_host_state::signin_store::host_credential_store(&self.data, vec![]).unwrap(),
            ),
        )
    }

    fn store(&self) -> FileStore {
        open_file_store(FileStoreOptions {
            dir: self.data.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        })
    }
}

fn read(runtime: &AppTier2Runtime) -> Result<String, wefton_foundation::core_error::WeftonError> {
    runtime
        .read(VENDOR_CODEX, b"png", "read it", Duration::from_secs(20))
        .map(|reply| reply.text)
}

const ANSWER: &str = r#"cat >/dev/null; printf '{"text":"ok","tokens_in":1,"tokens_out":1}\n'"#;

fn audited(data: &Path) -> usize {
    fs::read_to_string(data.join(wefton_foundation::AUDIT_LOG_FILE))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("library.model_turn"))
        .count()
}

#[test]
fn a_paused_runtime_gets_no_turn() {
    let rig = Rig::new(ANSWER);
    let now = u64::try_from(
        SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    wefton_usage::runtime_holds::set(
        rig.state().store(),
        wefton_usage::runtime_holds::RuntimeHold {
            key: wefton_usage::runtime_holds::HoldKey::for_model(VENDOR_CODEX, None).unwrap(),
            set_at: now,
            reason: "quota".into(),
            kind: wefton_usage::runtime_holds::HoldKind::Quota {
                reset_at: Some(now + 3_600_000),
            },
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .unwrap();
    let error = read(&rig.runtime(rig.policy())).unwrap_err();
    assert_eq!(
        stop_notice(&error).as_deref(),
        Some("runtime_quota_held"),
        "{error:?}"
    );
    assert_eq!(audited(&rig.data), 0, "nothing was sent");
}

#[test]
fn a_generic_stderr_quota_phrase_does_not_pause_the_runtime() {
    let rig = Rig::new("cat >/dev/null; echo 'usage limit reached' >&2; exit 1");
    for _ in 0..2 {
        let error = read(&rig.runtime(rig.policy())).unwrap_err();
        assert_eq!(stop_notice(&error), None, "{error:?}");
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "tier2_runtime_failed".into()
            ))
        );
    }
    assert_eq!(audited(&rig.data), 2);
}

#[test]
fn outside_reported_rate_hold_refuses_the_next_library_send() {
    use wefton_library::tier2::VENDOR_MUSE;
    use wefton_usage::runtime_holds::{deadline, peek_all};
    let now = 1_800_000_000_000;
    let _clock =
        wefton_process::clock::pin_wall_now(std::time::UNIX_EPOCH + Duration::from_millis(now));
    let rig = Rig::new(
        r#"
cat >/dev/null
printf '{"payload":{"kind":"run_terminal","model_id":"served-muse","terminal":"rate_limit_exceeded"}}\n'
exit 1
"#,
    );
    let send = || {
        AppTier2Runtime::new(rig.data.clone())
            .with_injected_script(VENDOR_MUSE, &rig.script)
            .with_policy(rig.policy())
            .read(VENDOR_MUSE, b"png", "read it", Duration::from_secs(20))
    };
    let first = send().unwrap_err();
    assert_eq!(
        stop_notice(&first).as_deref(),
        Some("tier2_quota_reached"),
        "{first:?}"
    );
    let state = rig.state();
    let holds = peek_all(state.store(), now).unwrap();
    let [hold] = holds.as_slice() else {
        panic!("expected one rate hold, got {holds:?}");
    };
    assert_eq!(hold.quota_group(), "served-muse");
    let end = deadline(hold).unwrap();
    assert!((1..=2_000).contains(&(end - now)), "{hold:?}");
    let next = send().unwrap_err();
    assert_eq!(
        stop_notice(&next).as_deref(),
        Some("runtime_rate_held"),
        "{next:?}"
    );
    assert_eq!(audited(&rig.data), 1);
    assert!(peek_all(state.store(), end).unwrap().is_empty());
}

#[test]
fn without_a_person_the_limit_cannot_be_raised() {
    let rig = Rig::new(ANSWER);
    let mut policy = rig.policy();
    policy.requested = Some(1);
    let runtime = rig.runtime(policy);
    assert_eq!(read(&runtime).unwrap(), "ok");
    let error = read(&runtime).unwrap_err();
    assert_eq!(
        stop_notice(&error).as_deref(),
        Some("tier2_cap_reached"),
        "{error:?}"
    );
    assert_eq!(audited(&rig.data), 1);

    let mut policy = rig.policy();
    policy.requested = Some(500);
    let runtime = rig.runtime(policy);
    let sent = (0..25).filter(|_| read(&runtime).is_ok()).count();
    assert_eq!(sent, 20, "the default limit holds when nobody is there");
}

#[test]
fn a_project_library_counts_in_the_project_budget() {
    let rig = Rig::new(ANSWER);
    let project = "proj_00000000000000000000000000000abc";
    let fields = match wefton_storage::st_state_files::parse_json_text(
        r#"{"name":"gate","createdAt":"2025-01-01T00:00:00.000Z",
            "policy":{"limits":{"budget":{"default":{"max_turns":1}}}}}"#,
    )
    .unwrap()
    {
        wefton_foundation::core_error::JsonValue::Object(fields) => fields,
        _ => unreachable!(),
    };
    rig.store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: project.into(),
                fields,
            },
        )
        .unwrap();
    fs::create_dir_all(rig.data.join("projects").join(project).join("locks")).unwrap();
    let mut policy = rig.policy();
    policy.project = Some(project.into());
    let runtime = rig.runtime(policy.clone());
    assert_eq!(read(&runtime).unwrap(), "ok");
    let error = read(&rig.runtime(policy)).unwrap_err();
    assert_eq!(
        stop_notice(&error).as_deref(),
        Some("budget_limit_reached"),
        "{error:?}"
    );
}

#[test]
fn the_project_sets_the_limit_and_the_numbers_are_reported() {
    let rig = Rig::new(ANSWER);
    let project = "proj_00000000000000000000000000000def";
    let fields = match wefton_storage::st_state_files::parse_json_text(
        r#"{"name":"cap","createdAt":"2025-01-01T00:00:00.000Z",
            "policy":{"limits":{"library":{"model_turns_per_run":1}}}}"#,
    )
    .unwrap()
    {
        wefton_foundation::core_error::JsonValue::Object(fields) => fields,
        _ => unreachable!(),
    };
    rig.store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: project.into(),
                fields,
            },
        )
        .unwrap();
    fs::create_dir_all(rig.data.join("projects").join(project).join("locks")).unwrap();
    let mut policy = rig.policy();
    policy.project = Some(project.into());
    let runtime = rig.runtime(policy);
    runtime.plan(3);
    assert_eq!(read(&runtime).unwrap(), "ok");
    assert_eq!(
        stop_notice(&read(&runtime).unwrap_err()).as_deref(),
        Some("tier2_cap_reached")
    );
    let numbers = runtime.report(2).unwrap();
    assert_eq!(numbers["pages_needing_model"], 3, "{numbers}");
    assert_eq!(numbers["turn_limit"], 1, "{numbers}");
    assert_eq!(numbers["turns_sent"], 1, "{numbers}");
    assert_eq!(numbers["pages_waiting"], 2, "{numbers}");
    assert!(
        numbers["allow_more_command"]
            .as_str()
            .is_some_and(|c| c.starts_with(&format!(
                "wefton project limits set library.model_turns_per_run=5 --project {project} "
            ))),
        "{numbers}"
    );
}

fn write_find_json(data: &Path, tier2: &str) {
    fs::create_dir_all(data.join("config")).unwrap();
    fs::write(
        data.join("config").join("find.json"),
        format!("{{\"tier2\":{tier2}}}"),
    )
    .unwrap();
}

#[test]
fn a_machine_wide_cap_covers_a_project_without_one() {
    let rig = Rig::new(ANSWER);
    write_find_json(&rig.data, r#"{"model_turns_per_run":1}"#);
    // A real project that sets no library cap: the machine-wide cap covers it.
    let project = "proj_00000000000000000000000000000aac";
    let fields = match wefton_storage::st_state_files::parse_json_text(
        r#"{"name":"bare","createdAt":"2025-01-01T00:00:00.000Z"}"#,
    )
    .unwrap()
    {
        wefton_foundation::core_error::JsonValue::Object(fields) => fields,
        _ => unreachable!(),
    };
    rig.store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: project.into(),
                fields,
            },
        )
        .unwrap();
    fs::create_dir_all(rig.data.join("projects").join(project).join("locks")).unwrap();
    let mut policy = rig.policy();
    policy.project = Some(project.into());
    let runtime = rig.runtime(policy);
    runtime.plan(3);
    assert_eq!(read(&runtime).unwrap(), "ok");
    assert_eq!(
        stop_notice(&read(&runtime).unwrap_err()).as_deref(),
        Some("tier2_cap_reached")
    );
    let numbers = runtime.report(2).unwrap();
    assert_eq!(numbers["turn_limit"], 1, "{numbers}");
    assert_eq!(numbers["turns_sent"], 1, "{numbers}");
}

#[test]
fn the_project_setting_wins_over_the_machine_wide_cap() {
    let rig = Rig::new(ANSWER);
    write_find_json(&rig.data, r#"{"model_turns_per_run":1}"#);
    let project = "proj_00000000000000000000000000000aaa";
    let fields = match wefton_storage::st_state_files::parse_json_text(
        r#"{"name":"win","createdAt":"2025-01-01T00:00:00.000Z",
            "policy":{"limits":{"library":{"model_turns_per_run":2}}}}"#,
    )
    .unwrap()
    {
        wefton_foundation::core_error::JsonValue::Object(fields) => fields,
        _ => unreachable!(),
    };
    rig.store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: project.into(),
                fields,
            },
        )
        .unwrap();
    fs::create_dir_all(rig.data.join("projects").join(project).join("locks")).unwrap();
    let mut policy = rig.policy();
    policy.project = Some(project.into());
    let runtime = rig.runtime(policy);
    runtime.plan(3);
    assert_eq!(read(&runtime).unwrap(), "ok");
    assert_eq!(read(&runtime).unwrap(), "ok");
    assert_eq!(
        stop_notice(&read(&runtime).unwrap_err()).as_deref(),
        Some("tier2_cap_reached")
    );
    let numbers = runtime.report(0).unwrap();
    assert_eq!(numbers["turn_limit"], 2, "{numbers}");
}

#[test]
fn a_bad_machine_wide_cap_leaves_the_default() {
    for tier2 in [
        r#"{"model_turns_per_run":"many"}"#,
        r#"{"model_turns_per_run":-1}"#,
        r#"{"model_turns_per_run":5000}"#,
    ] {
        let rig = Rig::new(ANSWER);
        write_find_json(&rig.data, tier2);
        let runtime = rig.runtime(rig.policy());
        runtime.plan(30);
        let sent = (0..25).filter(|_| read(&runtime).is_ok()).count();
        assert_eq!(sent, 20, "the default limit holds for {tier2}");
    }
}

#[test]
fn the_pool_choice_decides_the_sign_in_folder() {
    let rig = Rig::new(ANSWER);
    let home = rig.data.join("acct-home");
    fs::create_dir_all(&home).unwrap();
    let state = rig.state();
    wefton_usage::vendor_accounts::register(
        state.store(),
        &wefton_usage::vendor_accounts::VendorAccount {
            vendor: VENDOR_CODEX.into(),
            label: "primary".into(),
            login_ref: home.to_string_lossy().into_owned(),
            order: 0,
        },
        &mut || Ok(()),
    )
    .unwrap();
    let graph = service_graph(1).unwrap();
    let gate = wefton_sessions::outside_turn::OutsideGate {
        services: Arc::new(service_handles(&graph)),
        state: Arc::new(state),
        clock: Arc::new(wefton_process::clock::NativeClock),
        data_dir: rig.data.clone(),
        scope: wefton_host_state::platform_scope::platform_scope(&rig.data).unwrap(),
        project: None,
        actor: "human:test".into(),
    };
    let permit = gate.admit(VENDOR_CODEX).unwrap();
    assert_eq!(permit.login_dir.as_deref(), Some(home.as_path()));
}

#[test]
fn a_bad_max_model_turns_value_is_rejected_in_both_languages() {
    let dir = tempfile::tempdir().unwrap();
    let context = GlobalContext {
        data_dir: dir.path().to_path_buf(),
        data_source: "flag".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: std::env::consts::OS.into(),
    };
    let argv = ["wefton", "index", "lib", "--max-model-turns", "xyz"]
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
    let mut out: Vec<u8> = Vec::new();
    run_with_embedder(&argv, &context, None, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("max_model_turns_invalid"), "{text}");
    assert!(
        text.contains("max-model-turns must be a non-negative integer"),
        "{text}"
    );
    assert!(text.contains("max-model-turns 必須是非負整數"), "{text}");
}
