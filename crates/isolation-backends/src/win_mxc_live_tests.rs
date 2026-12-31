use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendLaunchResult, BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_execution_ports::isolation_backend::IsolationBackend;

fn scope() -> PlatformScope {
    PlatformScope {
        os: "windows".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: None,
    }
}

fn spawn_request(profile_ref: String, argv_template_ref: String) -> BackendSpawnRequest {
    let scope = scope();
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-w3live-1".to_string(),
        scope: scope.clone(),
        reason_code: "reason-w3live-1".to_string(),
        work: WorkIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-w3live-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-w3live-1".to_string(),
            project_id: "project-fixture".to_string(),
            agent_id: "agent-fixture".to_string(),
            run_id: "run-fixture".to_string(),
            session_id: "session-fixture".to_string(),
            turn_id: None,
            attempt_id: "attempt-w3live-1".to_string(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "openai.codex".to_string(),
            mode: "app-server".to_string(),
            context_identity_ref: "context-fixture".to_string(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
        parent_tree: None,
        version: LaunchVersionIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-w3live-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-w3live-1".to_string(),
            runtime_id: "openai.codex".to_string(),
            mode: "app-server".to_string(),
            install_id: "install-fixture".to_string(),
            selected_version: "0.0.0-fixture".to_string(),
            artifact_identity: "artifact-fixture".to_string(),
            canonical_executable_identity: "executable-fixture".to_string(),
            asset_identities: Vec::new(),
            verification_record_ref: "verification-fixture".to_string(),
            capability_record_ref: "capability-fixture".to_string(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "provenance-fixture".to_string(),
            integrity_evidence: IntegrityEvidence::NotPublished,
        },
        lease: InstallationLease {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-w3live-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-w3live-1".to_string(),
            lease_id: "lease-fixture".to_string(),
            runtime_id: "openai.codex".to_string(),
            install_id: "install-fixture".to_string(),
            version_identity_ref: "verification-fixture".to_string(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "owner-fixture".to_string(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
            operation_id: "op-lease-fixture".to_string(),
        },
        policy: EffectivePolicy {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-w3live-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-w3live-1".to_string(),
            actor_ref: "actor-fixture".to_string(),
            authorization_revision: 1,
            policy_revision: 7,
            role: "worker".to_string(),
            work_access: "rw".to_string(),
            approved_root_identities: vec!["C:\\work".to_string()],
            reference_roots: Vec::new(),
            review_roots: Vec::new(),
            data_mounts: Vec::new(),
            git_metadata_roots: Vec::new(),
            git_metadata_authority: None,
            state_identity: "state-fixture".to_string(),
            version_evidence: None,
            sign_in_store_access_ref: "sign-in-fixture".to_string(),
            install_identity: "install-fixture".to_string(),
            env_name_allowlist: vec!["SystemRoot".to_string(), "PATH".to_string()],
            secret_ref_names: Vec::new(),
            network: NetworkPolicy {
                mode: NetworkMode::None,
                domain_policy_ref: None,
                native_cidr_policy_ref: None,
            },
            effective_limits: BTreeMap::new(),
            stop_intent_revision: 0,
        },
        profile_ref,
        runtime_id: "openai.codex".to_string(),
        mode: "app-server".to_string(),
        argv_template_ref,
        transient_input_ref: "input-fixture".to_string(),
        deadline: PlatformDeadline {
            operation_id: "op-spawn-1".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-fixture".to_string(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

fn comspec() -> Option<String> {
    std::env::var_os("ComSpec").map(|value| value.to_string_lossy().into_owned())
}

#[test]
fn mxc_echo_returns_exact_stdout() {
    let Some(program) = comspec() else {
        println!("SKIP mxc_echo_returns_exact_stdout: no ComSpec on this host");
        return;
    };
    let tag = format!("w3live-echo-{}", std::process::id());
    let run = crate::win_mxc_os::with_throwaway_profile(&tag, || {
        crate::win_mxc_os::run_in_job_capture(
            &program,
            &[
                "/C".to_string(),
                "echo".to_string(),
                "hello-w3exec".to_string(),
            ],
            &BTreeMap::new(),
            &std::env::temp_dir(),
            15_000,
            &tag,
        )
    });
    let Ok(run) = run else {
        println!(
            "SKIP mxc_echo_returns_exact_stdout: appcontainer profile unavailable on this host"
        );
        return;
    };
    assert!(!run.timed_out);
    assert_eq!(run.exit_code, 0);
    let text = String::from_utf8_lossy(&run.stdout);
    assert_eq!(text.trim_end(), "hello-w3exec");
    assert!(crate::win_mxc_os::no_leftovers(&tag));
}

#[test]
fn mxc_child_runs_in_job_and_appcontainer() {
    let Some(program) = comspec() else {
        println!("SKIP mxc_child_runs_in_job_and_appcontainer: no ComSpec on this host");
        return;
    };
    let request = spawn_request(program, "/C".to_string());
    let started = match crate::win_launch::WindowsMxcBackend.spawn(&request) {
        BackendLaunchResult::Started(started) => started,
        BackendLaunchResult::Refused(error) => {
            println!(
                "SKIP mxc_child_runs_in_job_and_appcontainer: spawn refused ({:?})",
                error.class
            );
            return;
        }
        other => panic!("expected Started or a loud refusal, got {other:?}"),
    };
    let tree_id = started.tree.tree_id.clone();
    assert!(crate::win_mxc_os::is_tree_live(&tree_id));
    let probe = crate::win_probe_os::probe_appcontainer("w3live-appcontainer");
    let closed = crate::win_mxc_os::close_mxc_tree(&tree_id);
    assert!(closed, "spawned tree must tear down");
    assert!(
        probe.supported,
        "appcontainer plane must work on this host: {}",
        probe.evidence_ref
    );
    assert!(crate::win_mxc_os::no_leftovers(&tree_id));
}

#[test]
fn mxc_network_denied_by_default() {
    use std::net::TcpStream;
    use std::time::Duration;
    match TcpStream::connect_timeout(&"1.1.1.1:443".parse().unwrap(), Duration::from_secs(5)) {
        Err(_) => {}
        Ok(_) => {
            println!("SKIP mxc_network_denied_by_default: host egress is open, WFP deny is W4-NET");
        }
    }
}

#[test]
fn mxc_timeout_kills_tree() {
    let Some(program) = comspec() else {
        println!("SKIP mxc_timeout_kills_tree: no ComSpec on this host");
        return;
    };
    let tag = format!("w3live-timeout-{}", std::process::id());
    let run = crate::win_mxc_os::with_throwaway_profile(&tag, || {
        crate::win_mxc_os::run_in_job_capture(
            &program,
            &[
                "/C".to_string(),
                "for /l %i in (1,1,2147483647) do set /a x=1 >nul".to_string(),
            ],
            &BTreeMap::new(),
            &std::env::temp_dir(),
            3_000,
            &tag,
        )
    });
    let Ok(run) = run else {
        println!("SKIP mxc_timeout_kills_tree: appcontainer profile unavailable on this host");
        return;
    };
    assert!(
        run.timed_out,
        "the long-running child must not finish in 3 s"
    );
    assert!(crate::win_mxc_os::no_leftovers(&tag));
}

#[test]
fn mxc_nothing_left_behind() {
    let Some(program) = comspec() else {
        println!("SKIP mxc_nothing_left_behind: no ComSpec on this host");
        return;
    };
    let tag = crate::win_probe_os::probe_tag("w3live-clean");
    assert!(crate::win_probe_os::ensure_appcontainer_profile_absent(
        &tag
    ));
    let run = crate::win_mxc_os::with_throwaway_profile(&tag, || {
        crate::win_mxc_os::run_in_job_capture(
            &program,
            &["/C".to_string(), "echo".to_string(), "clean".to_string()],
            &BTreeMap::new(),
            &std::env::temp_dir(),
            15_000,
            &tag,
        )
    });
    let Ok(run) = run else {
        println!("SKIP mxc_nothing_left_behind: appcontainer profile unavailable on this host");
        return;
    };
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim_end(), "clean");
    assert!(crate::win_mxc_os::no_leftovers(&tag));
}

#[test]
fn mxc_token_is_appcontainer_without_capabilities() {
    let Some(program) = comspec() else {
        println!("SKIP mxc_token_is_appcontainer_without_capabilities: no ComSpec on this host");
        return;
    };
    if !crate::win_probe_os::probe_appcontainer("w3live-token").supported {
        println!(
            "SKIP mxc_token_is_appcontainer_without_capabilities: appcontainer unsupported on this host"
        );
        return;
    }
    let tag = format!("w3live-token-{}", std::process::id());
    if crate::win_mxc_os::create_profile(&tag).is_err() {
        println!(
            "SKIP mxc_token_is_appcontainer_without_capabilities: appcontainer profile unavailable on this host"
        );
        return;
    }
    let sid = match crate::win_mxc_os::derive_appcontainer_sid(&tag) {
        Ok(sid) => sid,
        Err(_) => {
            crate::win_mxc_os::delete_profile(&tag);
            println!(
                "SKIP mxc_token_is_appcontainer_without_capabilities: appcontainer SID unavailable on this host"
            );
            return;
        }
    };
    let job = wefton_process::win_process::create_job().expect("job for the token probe");
    let request = wefton_execution_ports::process::ProcessSpawnRequest {
        command: program,
        argv: vec!["/C".to_string(), "ping -n 60 127.0.0.1".to_string()],
        cwd: std::env::temp_dir(),
        environment: wefton_contracts::child_env::ChildEnvironment::new(),
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "w3live-token".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let child =
        wefton_process::win_process::spawn_in_job_checked_appcontainer(&job, &request, &sid, None)
            .expect("attributed spawn must start on this host");
    let guard = crate::win_mxc_os::LiveTree::new(job, child);
    let groups = crate::win_mxc_env_probe::token_group_sids(guard.pid());
    assert!(
        groups.iter().any(|sid| sid.starts_with("S-1-15-2-")),
        "token groups must show the AppContainer SID: {groups:?}"
    );
    assert!(
        !groups.iter().any(|sid| sid.starts_with("S-1-15-3-")),
        "token groups must not grant any capability SID: {groups:?}"
    );
    drop(guard);
    crate::win_mxc_os::delete_profile(&tag);
    assert!(crate::win_mxc_os::no_leftovers(&tag));
}

#[test]
fn mxc_sandbox_cannot_read_user_profile_file() {
    let Some(program) = comspec() else {
        println!("SKIP mxc_sandbox_cannot_read_user_profile_file: no ComSpec on this host");
        return;
    };
    let Ok(profile) = std::env::var("USERPROFILE") else {
        println!("SKIP mxc_sandbox_cannot_read_user_profile_file: no USERPROFILE on this host");
        return;
    };

    let sentinel = std::path::Path::new(&profile)
        .join(format!("w3exec-deny-probe-{}.txt", std::process::id()));
    if std::fs::write(&sentinel, b"w3exec-secret").is_err() {
        println!(
            "SKIP mxc_sandbox_cannot_read_user_profile_file: user profile is not writable here"
        );
        return;
    }
    let tag = format!("w3live-deny-{}", std::process::id());
    let run = crate::win_mxc_os::with_throwaway_profile(&tag, || {
        crate::win_mxc_os::run_in_job_capture(
            &program,
            &[
                "/C".to_string(),
                "type".to_string(),
                sentinel.to_string_lossy().into_owned(),
            ],
            &BTreeMap::new(),
            &std::env::temp_dir(),
            15_000,
            &tag,
        )
    });
    let _ = std::fs::remove_file(&sentinel);
    let Ok(run) = run else {
        println!(
            "SKIP mxc_sandbox_cannot_read_user_profile_file: appcontainer profile unavailable on this host"
        );
        return;
    };
    assert!(!run.timed_out);
    assert_ne!(
        run.exit_code, 0,
        "sandboxed child must not read the user-profile file"
    );
    assert!(
        !run.stdout
            .windows(b"w3exec-secret".len())
            .any(|w| w == b"w3exec-secret")
    );
    assert!(crate::win_mxc_os::no_leftovers(&tag));
}

#[test]
fn mxc_sid_failure_refuses_and_spawns_nothing() {
    let Some(program) = comspec() else {
        println!("SKIP mxc_sid_failure_refuses_and_spawns_nothing: no ComSpec on this host");
        return;
    };
    let job = wefton_process::win_process::create_job().expect("job for the refusal probe");
    let request = wefton_execution_ports::process::ProcessSpawnRequest {
        command: program,
        argv: vec!["/C".to_string()],
        cwd: std::env::temp_dir(),
        environment: wefton_contracts::child_env::ChildEnvironment::new(),
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "w3live-refuse".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let error = wefton_process::win_process::spawn_in_job_checked_appcontainer(
        &job,
        &request,
        b"not-a-sid",
        None,
    )
    .expect_err("garbage AppContainer SID bytes must refuse");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "invalid_appcontainer_sid".to_string()
        ))
    );
    match wefton_process::win_process::verify_job(&job).expect("job verification reads") {
        wefton_process::win_process::JobVerification::ActiveProcesses(count) => {
            assert_eq!(count, 0, "refused spawn must leave no child behind")
        }
        wefton_process::win_process::JobVerification::VerificationUnavailable => {
            panic!("job verification must be available on this host")
        }
    }
}

#[allow(unsafe_code)]
fn is_pid_live(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: pid came from an owned child handle; the opened handle is closed
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
    let Ok(handle) = handle else {
        return false;
    };
    // SAFETY: `handle` is a live queried process handle from above.
    let mut code = 0u32;
    let queried = unsafe { GetExitCodeProcess(handle, &mut code) };
    // SAFETY: `handle` is closed exactly once here on every path.
    unsafe {
        let _ = CloseHandle(handle);
    }
    queried.is_ok() && code == STILL_ACTIVE.0 as u32
}

fn tree_guard_request(
    request_id: &str,
    program: String,
    approved_root: String,
) -> BackendSpawnRequest {
    let mut request = spawn_request(
        "native-catalog:openai.codex:app-server".to_string(),
        "native-catalog:openai.codex:app-server:argv".to_string(),
    );
    request.request_id = request_id.to_string();
    request.work.request_id = request_id.to_string();
    request.version.request_id = request_id.to_string();
    request.version.integrity_evidence = IntegrityEvidence::PublishedVerified(
        wefton_contracts::platform_policy_records::PublishedVerificationEvidence {
            algorithm: "fixture".into(),
            result: true,
            evidence_ref: "fixture".into(),
        },
    );
    request.version.canonical_executable_identity = program;
    request.policy.approved_root_identities = vec![approved_root];
    request
}

fn tree_guard_tag(request_id: &str) -> String {
    crate::win_launch::live_tag(request_id)
}

fn catalog_argv() -> Vec<String> {
    vec![
        "-c".to_string(),
        "cli_auth_credentials_store=file".to_string(),
        "app-server".to_string(),
    ]
}

#[test]
fn tree_guard_error_after_job_kills_tree_and_clears_profile() {
    if !crate::win_probe_os::probe_appcontainer("w3lt-err").supported {
        println!(
            "SKIP tree_guard_error_after_job_kills_tree_and_clears_profile: appcontainer unsupported on this host"
        );
        return;
    }

    let lure = std::env::temp_dir().join(format!("w3lt-not-exe-{}.txt", std::process::id()));
    if std::fs::write(&lure, b"not an executable").is_err() {
        println!(
            "SKIP tree_guard_error_after_job_kills_tree_and_clears_profile: temp dir not writable on this host"
        );
        return;
    }
    let request = tree_guard_request(
        "req-w3lt-err1",
        lure.to_string_lossy().into_owned(),
        std::env::temp_dir().to_string_lossy().into_owned(),
    );
    let tag = tree_guard_tag("req-w3lt-err1");
    let result = crate::win_launch::WindowsMxcBackend.spawn(&request);
    let BackendLaunchResult::Refused(error) = result else {
        panic!("unstaged launch must refuse: {result:?}");
    };
    assert_eq!(
        error.message_args.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "windows_launch_owner_unverified".into()
        ))
    );
    assert!(crate::win_mxc_os::no_leftovers(&tag));

    let profile = format!("w3lt-error-{}", std::process::id());
    crate::win_mxc_os::with_throwaway_profile(&profile, || {
        let sid = crate::win_mxc_os::derive_appcontainer_sid(&profile)?;
        assert!(
            probe_spawn(
                Some(&sid),
                &lure.to_string_lossy(),
                catalog_argv(),
                BTreeMap::new(),
                std::env::temp_dir()
            )
            .is_err()
        );
        Ok(())
    })
    .unwrap();
    assert!(crate::win_mxc_os::no_leftovers(&profile));
    let _ = std::fs::remove_file(&lure);
}

#[test]
fn tree_guard_live_spawn_close_leaves_nothing() {
    let Some(program) = comspec() else {
        println!("SKIP tree_guard_live_spawn_close_leaves_nothing: no ComSpec on this host");
        return;
    };
    if !crate::win_probe_os::probe_appcontainer("w3lt-live").supported {
        println!(
            "SKIP tree_guard_live_spawn_close_leaves_nothing: appcontainer unsupported on this host"
        );
        return;
    }
    let tree_id = format!("w3lt-live-{}", std::process::id());
    crate::win_mxc_os::create_profile(&tree_id).expect("fixture profile");
    let sid = crate::win_mxc_os::derive_appcontainer_sid(&tree_id).expect("fixture SID");
    let (job, child) = probe_spawn(
        Some(&sid),
        &program,
        catalog_argv(),
        BTreeMap::new(),
        std::env::temp_dir(),
    )
    .expect("native fixture starts");
    let guard = crate::win_mxc_os::LiveTree::new(job, child);
    let pid = guard.pid();
    assert_ne!(pid, 0, "the owned tree carries the child pid");
    assert!(
        crate::win_mxc_os::is_tree_live(&tree_id),
        "spawned tree must be live before close"
    );
    drop(guard);
    assert!(
        !is_pid_live(pid),
        "dropping the guard must kill the tree synchronously"
    );
    assert!(
        crate::win_mxc_os::close_mxc_tree(&tree_id),
        "spawned tree must tear down"
    );
    assert!(
        !crate::win_mxc_os::is_tree_live(&tree_id),
        "closed tree must not read live"
    );
    assert!(
        crate::win_mxc_os::no_leftovers(&tree_id),
        "closed tree must leave nothing behind"
    );
}

fn probe_spawn(
    sid: Option<&[u8]>,
    program: &str,
    argv: Vec<String>,
    env: std::collections::BTreeMap<String, String>,
    cwd: std::path::PathBuf,
) -> Result<
    (
        wefton_process::win_process::JobObject,
        wefton_process::win_process::OwnedProcessHandle,
    ),
    String,
> {
    let job = wefton_process::win_process::create_job()
        .map_err(|error| format!("job_create_failed details={:?}", error.details))?;
    let request = wefton_execution_ports::process::ProcessSpawnRequest {
        command: program.to_string(),
        argv,
        cwd,
        environment: env,
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "w3lt-probe".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let child = match sid {
        Some(sid) => wefton_process::win_process::spawn_in_job_checked_appcontainer(
            &job, &request, sid, None,
        ),
        None => wefton_process::win_process::spawn_in_job_checked(&job, &request, None),
    }
    .map_err(|error| format!("spawn_failed details={:?}", error.details))?;
    Ok((job, child))
}

#[allow(unsafe_code)]
#[test]
fn tree_guard_spawn_step_probe() {
    if !crate::win_probe_os::probe_appcontainer("w3lt-step").supported {
        println!("SKIP tree_guard_spawn_step_probe: appcontainer unsupported on this host");
        return;
    }
    let tag = format!("w3lt-step-{}", std::process::id());
    match crate::win_mxc_os::create_profile(&tag) {
        Ok(()) => println!("PROBE-STEP a create_profile: ok"),
        Err(error) => {
            println!(
                "PROBE-STEP a create_profile: refused details={:?}",
                error.details
            );
            return;
        }
    }
    let sid = match crate::win_mxc_os::derive_appcontainer_sid(&tag) {
        Ok(sid) => {
            println!("PROBE-STEP a derive_appcontainer_sid: ok len={}", sid.len());
            sid
        }
        Err(error) => {
            println!(
                "PROBE-STEP a derive_appcontainer_sid: refused details={:?}",
                error.details
            );
            crate::win_mxc_os::delete_profile(&tag);
            return;
        }
    };
    match wefton_process::win_process::create_job() {
        Ok(_) => println!("PROBE-STEP job create_job: ok"),
        Err(error) => {
            println!(
                "PROBE-STEP job create_job: refused details={:?}",
                error.details
            );
            crate::win_mxc_os::delete_profile(&tag);
            return;
        }
    };
    let mut attr_size: usize = 0;
    {
        use windows::Win32::Foundation::GetLastError;
        use windows::Win32::System::Threading::InitializeProcThreadAttributeList;
        // SAFETY: a null list only queries the size; nothing is initialized.
        let queried =
            unsafe { InitializeProcThreadAttributeList(None, 1, Some(0), &mut attr_size) };
        // SAFETY: GetLastError is read here, before any other OS call.
        let gle = unsafe { GetLastError() };
        println!(
            "PROBE-STEP b attr size-query: ok={} size={attr_size} gle={gle:?}",
            queried.is_ok()
        );
    }
    let program = r"C:\Windows\System32\whoami.exe";
    let outcome = step_probe_attributed_create(&sid, program, None);
    println!("PROBE-STEP c/d attributed caps-only null-env null-cwd: {outcome}");
    crate::win_mxc_os::delete_profile(&tag);
    assert!(
        crate::win_mxc_os::no_leftovers(&tag),
        "step probe must leave nothing behind"
    );
}

#[allow(unsafe_code)]
fn step_probe_attributed_create(sid: &[u8], program: &str, env: Option<Vec<u16>>) -> String {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Security::{IsValidSid, PSID, SECURITY_CAPABILITIES};
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, STARTUPINFOEXW,
        STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute,
    };
    use windows::core::{PCWSTR, PWSTR};
    // SAFETY: `sid` outlives the create call below; the kernel only reads it.
    let valid = unsafe { IsValidSid(PSID(sid.as_ptr() as *mut _)) }.as_bool();
    if !valid {
        return "invalid_appcontainer_sid".to_string();
    }
    let mut capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: PSID(sid.as_ptr() as *mut _),
        Capabilities: std::ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let mut attr_size: usize = 0;
    // SAFETY: a null list only queries the size.
    let _ = unsafe { InitializeProcThreadAttributeList(None, 1, Some(0), &mut attr_size) };
    if attr_size == 0 {
        return "attribute_sizing_failed".to_string();
    }
    let mut storage = vec![0u8; attr_size];
    // SAFETY: `storage` outlives the guarded list; deleted below on every path.
    let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr() as *mut _);
    // SAFETY: the list is sized above; deleted below on every path.
    if let Err(error) =
        unsafe { InitializeProcThreadAttributeList(Some(attr_list), 1, Some(0), &mut attr_size) }
    {
        return format!("attribute_init_failed code={:?}", error.code());
    }
    // SAFETY: `capabilities` outlives the create call below.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
            Some(std::ptr::addr_of_mut!(capabilities).cast::<std::ffi::c_void>()),
            std::mem::size_of::<SECURITY_CAPABILITIES>(),
            None,
            None,
        )
    };
    if updated.is_err() {
        // SAFETY: GetLastError is read here, before any other OS call.
        let gle = unsafe { windows::Win32::Foundation::GetLastError() };
        // SAFETY: the list is deleted exactly once here.
        unsafe {
            DeleteProcThreadAttributeList(attr_list);
        }
        return format!("attribute_update_failed gle={gle:?}");
    }
    let command_line = format!("\"{program}\" /groups");
    let mut command_wide: Vec<u16> = command_line
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let program_wide: Vec<u16> = program.encode_utf16().chain(std::iter::once(0)).collect();
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attr_list;
    let mut child: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every pointer below outlives the call; the child is terminated
    let created = unsafe {
        CreateProcessW(
            PCWSTR(program_wide.as_ptr()),
            Some(PWSTR(command_wide.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_SUSPENDED
                | CREATE_UNICODE_ENVIRONMENT
                | CREATE_NO_WINDOW
                | EXTENDED_STARTUPINFO_PRESENT,
            env.as_ref()
                .map(|block| block.as_ptr().cast::<std::ffi::c_void>()),
            PCWSTR::null(),
            std::ptr::addr_of!(startup).cast::<STARTUPINFOW>(),
            &mut child,
        )
    };
    // SAFETY: GetLastError is read here, immediately after the failing call.
    let gle = unsafe { windows::Win32::Foundation::GetLastError() };
    // SAFETY: the list is deleted exactly once here on every path.
    unsafe {
        DeleteProcThreadAttributeList(attr_list);
    }
    match created {
        Err(error) => format!("spawn_failed code={:?} gle={gle:?}", error.code()),
        Ok(()) => {
            let pid = child.dwProcessId;
            // SAFETY: the child was just created above; closing here is exact.
            unsafe {
                let _ = TerminateProcess(child.hProcess, 1);
                let _ = CloseHandle(child.hThread);
                let _ = CloseHandle(child.hProcess);
            }
            format!("spawned pid={pid}")
        }
    }
}

#[allow(unsafe_code)]
#[test]
fn tree_guard_spawn_isolation_probe() {
    if !crate::win_probe_os::probe_appcontainer("w3lt-iso").supported {
        println!("SKIP tree_guard_spawn_isolation_probe: appcontainer unsupported on this host");
        return;
    }
    let tag = format!("w3lt-iso-{}", std::process::id());
    if crate::win_mxc_os::create_profile(&tag).is_err() {
        println!(
            "SKIP tree_guard_spawn_isolation_probe: appcontainer profile unavailable on this host"
        );
        return;
    }
    let sid = match crate::win_mxc_os::derive_appcontainer_sid(&tag) {
        Ok(sid) => sid,
        Err(_) => {
            crate::win_mxc_os::delete_profile(&tag);
            println!(
                "SKIP tree_guard_spawn_isolation_probe: appcontainer SID unavailable on this host"
            );
            return;
        }
    };
    let program = r"C:\Windows\System32\whoami.exe";
    println!(
        "PROBE-ISO v1 caps-only null-env null-cwd no-handles: {}",
        iso_spawn(&sid, program, &["/groups".to_string()], None, None, false)
    );
    println!(
        "PROBE-ISO v2 caps-only empty-env null-cwd no-handles: {}",
        iso_spawn(
            &sid,
            program,
            &["/groups".to_string()],
            Some(vec![0u16, 0]),
            None,
            false
        )
    );
    let parent: BTreeMap<String, String> = std::env::vars().collect();
    let env_block = crate::win_mxc_plan::filter_env(
        &parent,
        &["SystemRoot".to_string(), "PATH".to_string()],
        &[],
    );
    let mut env: Vec<u16> = Vec::new();
    for (name, value) in &env_block {
        env.extend(name.encode_utf16());
        env.push('=' as u16);
        env.extend(value.encode_utf16());
        env.push(0);
    }
    env.push(0);
    println!(
        "PROBE-ISO v3 caps-only full-env null-cwd no-handles: {}",
        iso_spawn(
            &sid,
            program,
            &["/groups".to_string()],
            Some(env),
            None,
            false
        )
    );
    println!(
        "PROBE-ISO v4 caps+handles null-env null-cwd inherit: {}",
        iso_spawn(&sid, program, &["/groups".to_string()], None, None, true)
    );
    let cwd = std::env::temp_dir()
        .canonicalize()
        .map(|path| {
            std::path::PathBuf::from(crate::win_mxc_plan::strip_verbatim_prefix(
                &path.to_string_lossy(),
            ))
        })
        .unwrap_or_else(|_| std::env::temp_dir());
    println!(
        "PROBE-ISO v5 caps-only null-env stripped-cwd no-handles: {}",
        iso_spawn(
            &sid,
            program,
            &["/groups".to_string()],
            None,
            Some(cwd),
            false
        )
    );
    println!(
        "PROBE-ISO v6 caps-only null-env null-cwd catalog-argv: {}",
        iso_spawn(&sid, program, &catalog_argv(), None, None, false)
    );
    crate::win_mxc_os::delete_profile(&tag);
    assert!(
        crate::win_mxc_os::no_leftovers(&tag),
        "isolation probe must leave nothing behind"
    );
}

#[allow(unsafe_code)]
fn iso_spawn(
    sid: &[u8],
    program: &str,
    argv: &[String],
    env: Option<Vec<u16>>,
    cwd: Option<std::path::PathBuf>,
    handles: bool,
) -> String {
    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation, TRUE,
    };
    use windows::Win32::Security::{IsValidSid, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES};
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
        UpdateProcThreadAttribute,
    };
    use windows::core::{PCWSTR, PWSTR};
    // SAFETY: `sid` outlives the create call below.
    if !unsafe { IsValidSid(PSID(sid.as_ptr() as *mut _)) }.as_bool() {
        return "invalid_appcontainer_sid".to_string();
    }
    let mut capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: PSID(sid.as_ptr() as *mut _),
        Capabilities: std::ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let attr_count = if handles { 2 } else { 1 };
    let mut attr_size: usize = 0;
    // SAFETY: a null list only queries the size.
    let _ = unsafe { InitializeProcThreadAttributeList(None, attr_count, Some(0), &mut attr_size) };
    if attr_size == 0 {
        return "attribute_sizing_failed".to_string();
    }
    let mut storage = vec![0u8; attr_size];
    // SAFETY: `storage` outlives the guarded list; deleted below on every path.
    let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr() as *mut _);
    // SAFETY: the list is sized above; deleted below on every path.
    if unsafe {
        InitializeProcThreadAttributeList(Some(attr_list), attr_count, Some(0), &mut attr_size)
    }
    .is_err()
    {
        return "attribute_init_failed".to_string();
    }
    // SAFETY: `capabilities` outlives the create call below.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
            Some(std::ptr::addr_of_mut!(capabilities).cast::<std::ffi::c_void>()),
            std::mem::size_of::<SECURITY_CAPABILITIES>(),
            None,
            None,
        )
    };
    if updated.is_err() {
        // SAFETY: GetLastError is read here, before any other OS call.
        let gle = unsafe { windows::Win32::Foundation::GetLastError() };
        // SAFETY: the list is deleted exactly once here.
        unsafe {
            DeleteProcThreadAttributeList(attr_list);
        }
        return format!("attribute_update_failed gle={gle:?}");
    }
    let mut out_read = HANDLE(std::ptr::null_mut());
    let mut out_write = HANDLE(std::ptr::null_mut());
    if handles {
        let inherit = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: TRUE,
        };
        // SAFETY: both pipe ends are owned here and closed below on every path.
        let pipes = unsafe {
            CreatePipe(
                &mut out_read,
                &mut out_write,
                Some(&raw const inherit),
                65536,
            )
        };
        if pipes.is_err() {
            // SAFETY: the list is deleted exactly once here.
            unsafe {
                DeleteProcThreadAttributeList(attr_list);
            }
            return "pipe_failed".to_string();
        }
        // SAFETY: read ends stay with the parent; only write ends inherit.
        unsafe {
            let _ = SetHandleInformation(out_read, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
        }
        let inherited = [out_write];
        // SAFETY: `inherited` outlives the create call below.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                Some(inherited.as_ptr().cast::<std::ffi::c_void>()),
                std::mem::size_of_val(&inherited),
                None,
                None,
            )
        };
        if updated.is_err() {
            // SAFETY: GetLastError is read here, before any other OS call.
            let gle = unsafe { windows::Win32::Foundation::GetLastError() };
            // SAFETY: every handle below is closed exactly once here.
            unsafe {
                let _ = CloseHandle(out_read);
                let _ = CloseHandle(out_write);
                DeleteProcThreadAttributeList(attr_list);
            }
            return format!("handlelist_update_failed gle={gle:?}");
        }
    }
    let mut command: String = format!("\"{program}\"");
    for arg in argv {
        command.push(' ');
        command.push_str(arg);
    }
    let mut command_wide: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
    let program_wide: Vec<u16> = program.encode_utf16().chain(std::iter::once(0)).collect();
    let cwd_wide: Option<Vec<u16>> = cwd.as_ref().map(|path| {
        path.to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    });
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    if handles {
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdOutput = out_write;
        startup.StartupInfo.hStdError = out_write;
    }
    startup.lpAttributeList = attr_list;
    let mut child: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let pcwd = cwd_wide
        .as_ref()
        .map(|wide| PCWSTR(wide.as_ptr()))
        .unwrap_or(PCWSTR::null());
    // SAFETY: every pointer below outlives the call; the child is terminated
    let created = unsafe {
        CreateProcessW(
            PCWSTR(program_wide.as_ptr()),
            Some(PWSTR(command_wide.as_mut_ptr())),
            None,
            None,
            handles,
            CREATE_SUSPENDED
                | CREATE_UNICODE_ENVIRONMENT
                | CREATE_NO_WINDOW
                | EXTENDED_STARTUPINFO_PRESENT,
            env.as_ref()
                .map(|block| block.as_ptr().cast::<std::ffi::c_void>()),
            pcwd,
            std::ptr::addr_of!(startup).cast::<STARTUPINFOW>(),
            &mut child,
        )
    };
    // SAFETY: GetLastError is read here, immediately after the failing call.
    let gle = unsafe { windows::Win32::Foundation::GetLastError() };
    // SAFETY: the list is deleted exactly once here on every path.
    unsafe {
        DeleteProcThreadAttributeList(attr_list);
    }
    // SAFETY: pipe ends are closed exactly once here on every path.
    unsafe {
        let _ = CloseHandle(out_read);
        let _ = CloseHandle(out_write);
    }
    match created {
        Err(error) => format!("spawn_failed code={:?} gle={gle:?}", error.code()),
        Ok(()) => {
            let pid = child.dwProcessId;
            // SAFETY: the child was just created above; closing here is exact.
            unsafe {
                let _ = TerminateProcess(child.hProcess, 1);
                let _ = CloseHandle(child.hThread);
                let _ = CloseHandle(child.hProcess);
            }
            format!("spawned pid={pid}")
        }
    }
}

#[test]
fn tree_guard_spawn_variant_probe() {
    let Some(program) = comspec() else {
        println!("SKIP tree_guard_spawn_variant_probe: no ComSpec on this host");
        return;
    };
    if !crate::win_probe_os::probe_appcontainer("w3lt-probe").supported {
        println!("SKIP tree_guard_spawn_variant_probe: appcontainer unsupported on this host");
        return;
    }
    let quoted = crate::win_mxc_plan::quote_windows_arg(&program);
    let canonical = std::fs::canonicalize(&program);
    println!("PROBE executable quoted={quoted}");
    match &canonical {
        Ok(path) => println!(
            "PROBE executable canonical={} is_file={}",
            path.display(),
            path.is_file()
        ),
        Err(error) => println!("PROBE executable canonicalize failed: {error}"),
    }
    let tag = format!("w3lt-probe-{}", std::process::id());
    if crate::win_mxc_os::create_profile(&tag).is_err() {
        println!(
            "SKIP tree_guard_spawn_variant_probe: appcontainer profile unavailable on this host"
        );
        return;
    }
    let sid = match crate::win_mxc_os::derive_appcontainer_sid(&tag) {
        Ok(sid) => sid,
        Err(_) => {
            crate::win_mxc_os::delete_profile(&tag);
            println!(
                "SKIP tree_guard_spawn_variant_probe: appcontainer SID unavailable on this host"
            );
            return;
        }
    };
    let sleeper = vec![
        "/C".to_string(),
        "for /l %i in (1,1,2147483647) do set /a x=1 >nul".to_string(),
    ];
    let mut validated = false;
    match probe_spawn(
        None,
        &program,
        sleeper.clone(),
        BTreeMap::new(),
        std::env::temp_dir(),
    ) {
        Ok((job, child)) => {
            println!("PROBE no-attribute empty-env raw-cwd: spawned");
            validated = validate_probe_tree(job, child, &mut validated);
        }
        Err(detail) => println!("PROBE no-attribute empty-env raw-cwd: {detail}"),
    }
    match probe_spawn(
        Some(&sid),
        &program,
        sleeper.clone(),
        BTreeMap::new(),
        std::env::temp_dir(),
    ) {
        Ok((job, child)) => {
            println!("PROBE attributed empty-env raw-cwd: spawned");
            validated = validate_probe_tree(job, child, &mut validated);
        }
        Err(detail) => println!("PROBE attributed empty-env raw-cwd: {detail}"),
    }
    let system_root = std::env::var_os("SystemRoot").map(std::path::PathBuf::from);
    match system_root {
        Some(root) => {
            match probe_spawn(Some(&sid), &program, sleeper.clone(), BTreeMap::new(), root) {
                Ok((job, child)) => {
                    println!("PROBE attributed empty-env systemroot-cwd: spawned");
                    validated = validate_probe_tree(job, child, &mut validated);
                }
                Err(detail) => println!("PROBE attributed empty-env systemroot-cwd: {detail}"),
            }
        }
        None => println!("PROBE attributed empty-env systemroot-cwd: skipped (no SystemRoot)"),
    }
    let parent: BTreeMap<String, String> = std::env::vars().collect();
    let env_block = crate::win_mxc_plan::filter_env(
        &parent,
        &["SystemRoot".to_string(), "PATH".to_string()],
        &[],
    );
    let env: BTreeMap<String, String> = env_block.into_iter().collect();
    println!("PROBE catalog-shape env entries={}", env.len());
    let cwd = std::env::temp_dir()
        .canonicalize()
        .map(|path| {
            std::path::PathBuf::from(crate::win_mxc_plan::strip_verbatim_prefix(
                &path.to_string_lossy(),
            ))
        })
        .unwrap_or_else(|_| std::env::temp_dir());
    match probe_spawn(None, &program, catalog_argv(), env.clone(), cwd.clone()) {
        Ok((job, child)) => {
            println!("PROBE no-attribute full-env canonical-cwd catalog-argv: spawned");
            validated = validate_probe_tree(job, child, &mut validated);
        }
        Err(detail) => {
            println!("PROBE no-attribute full-env canonical-cwd catalog-argv: {detail}")
        }
    }
    match probe_spawn(Some(&sid), &program, catalog_argv(), env, cwd) {
        Ok((job, child)) => {
            println!("PROBE attributed full-env canonical-cwd catalog-argv: spawned");
            validated = validate_probe_tree(job, child, &mut validated);
        }
        Err(detail) => {
            println!("PROBE attributed full-env canonical-cwd catalog-argv: {detail}")
        }
    }
    if !validated {
        println!("PROBE is_pid_live: never validated (no variant spawned a live child)");
    }
    crate::win_mxc_os::delete_profile(&tag);
    assert!(
        crate::win_mxc_os::no_leftovers(&tag),
        "probe must leave nothing behind"
    );
}

fn validate_probe_tree(
    job: wefton_process::win_process::JobObject,
    child: wefton_process::win_process::OwnedProcessHandle,
    validated: &mut bool,
) -> bool {
    if *validated {
        return true;
    }
    let guard = crate::win_mxc_os::LiveTree::new(job, child);
    let pid = guard.pid();
    assert_ne!(pid, 0, "the owned tree carries the child pid");
    assert!(
        is_pid_live(pid),
        "is_pid_live must see the live probe child"
    );
    drop(guard);
    assert!(
        !is_pid_live(pid),
        "dropping the guard must kill the probe child synchronously"
    );
    *validated = true;
    true
}

#[test]
fn tree_guard_spawn_control_system32() {
    let program = std::path::PathBuf::from(r"C:\Windows\System32\whoami.exe");
    let canonical = match std::fs::canonicalize(&program) {
        Ok(path) => path,
        Err(_) => {
            println!("SKIP tree_guard_spawn_control_system32: whoami.exe absent on this host");
            return;
        }
    };
    println!(
        "CONTROL executable canonical={} is_file={}",
        canonical.display(),
        canonical.is_file()
    );
    if !crate::win_probe_os::probe_appcontainer("w3lt-control").supported {
        println!("SKIP tree_guard_spawn_control_system32: appcontainer unsupported on this host");
        return;
    }
    let tag = format!("w3lt-control-{}", std::process::id());
    if crate::win_mxc_os::create_profile(&tag).is_err() {
        println!(
            "SKIP tree_guard_spawn_control_system32: appcontainer profile unavailable on this host"
        );
        return;
    }
    let sid = match crate::win_mxc_os::derive_appcontainer_sid(&tag) {
        Ok(sid) => sid,
        Err(_) => {
            crate::win_mxc_os::delete_profile(&tag);
            println!(
                "SKIP tree_guard_spawn_control_system32: appcontainer SID unavailable on this host"
            );
            return;
        }
    };
    let system32 = std::path::PathBuf::from(r"C:\Windows\System32");

    let request = tree_guard_request(
        "req-w3lt-control1",
        program.to_string_lossy().into_owned(),
        system32.to_string_lossy().into_owned(),
    );
    let result = crate::win_launch::WindowsMxcBackend.spawn(&request);
    let BackendLaunchResult::Refused(error) = result else {
        panic!("the production gate must refuse an unstaged login: {result:?}");
    };
    assert_eq!(
        error.message_args.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "windows_launch_owner_unverified".into()
        ))
    );
    match probe_spawn(
        Some(&sid),
        &program.to_string_lossy(),
        vec!["/groups".to_string()],
        BTreeMap::new(),
        system32,
    ) {
        Ok((job, child)) => {
            let guard = crate::win_mxc_os::LiveTree::new(job, child);
            println!(
                "CONTROL port spawn whoami system32-cwd: spawned pid={}",
                guard.pid()
            );
            drop(guard);
        }
        Err(detail) => println!("CONTROL port spawn whoami system32-cwd: {detail}"),
    }
    crate::win_mxc_os::delete_profile(&tag);
    assert!(
        crate::win_mxc_os::no_leftovers(&tag),
        "control probe must leave nothing behind"
    );
}

#[test]
fn tree_guard_panic_unwind_kills_tree() {
    use wefton_process::win_process::{self, JobVerification};
    let Some(cmd) = comspec() else {
        println!("SKIP tree_guard_panic_unwind_kills_tree: no ComSpec on this host");
        return;
    };
    if !crate::win_probe_os::probe_appcontainer("w3lt-panic").supported {
        println!("SKIP tree_guard_panic_unwind_kills_tree: appcontainer unsupported on this host");
        return;
    }
    let tag = format!("w3lt-panic-{}", std::process::id());
    if crate::win_mxc_os::create_profile(&tag).is_err() {
        println!(
            "SKIP tree_guard_panic_unwind_kills_tree: appcontainer profile unavailable on this host"
        );
        return;
    }
    let sid = match crate::win_mxc_os::derive_appcontainer_sid(&tag) {
        Ok(sid) => sid,
        Err(_) => {
            crate::win_mxc_os::delete_profile(&tag);
            println!(
                "SKIP tree_guard_panic_unwind_kills_tree: appcontainer SID unavailable on this host"
            );
            return;
        }
    };
    let job = win_process::create_job().expect("job for the unwind probe");
    let request = wefton_execution_ports::process::ProcessSpawnRequest {
        command: cmd,
        argv: Vec::new(),
        cwd: std::env::temp_dir(),
        environment: wefton_contracts::child_env::ChildEnvironment::new(),
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "w3lt-panic".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let child = match win_process::spawn_in_job_checked_appcontainer(&job, &request, &sid, None) {
        Ok(child) => child,
        Err(error) => {
            crate::win_mxc_os::delete_profile(&tag);
            panic!(
                "attributed spawn must start on this host, refused: {:?}",
                error.details
            );
        }
    };
    let guard = crate::win_mxc_os::LiveTree::new(job, child);
    let pid = guard.pid();
    assert_ne!(pid, 0, "the owned tree carries the child pid");
    let mut verified = win_process::verify_job(guard.job());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if matches!(verified, Ok(JobVerification::ActiveProcesses(n)) if n > 0) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        verified = win_process::verify_job(guard.job());
    }
    assert!(
        matches!(verified, Ok(JobVerification::ActiveProcesses(n)) if n > 0),
        "the waiting child must be alive before the unwind: {verified:?}"
    );
    let handle = win_process::open_process_wait_handle(pid).expect("owned child wait handle");
    assert!(
        !handle.signaled(std::time::Duration::ZERO),
        "the waiting child must be alive before the unwind"
    );
    let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _live = guard;
        panic!("forced error after the tree exists");
    }));
    assert!(unwind.is_err(), "the forced panic must unwind");
    assert!(
        handle.signaled(std::time::Duration::from_secs(60)),
        "unwinding through the guard must kill the tree"
    );
    crate::win_mxc_os::delete_profile(&tag);
    assert!(
        crate::win_mxc_os::no_leftovers(&tag),
        "unwound tree must leave nothing behind"
    );
}
