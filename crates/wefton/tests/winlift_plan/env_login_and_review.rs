//! Canonical env, staged logins, and reviewer workspace checks.
use super::*;

fn staged_login(
    expires_at_utc_secs: u64,
    home: &std::path::Path,
) -> (WindowsLogin, WindowsApproval) {
    let approval = WindowsApproval {
        runtime_id: "openai.codex".to_string(),
        approved_root: home.to_path_buf(),
        volume_serial: 1,
        file_id: 2,
        expires_at_utc_secs,
        allow_rw_rotate: true,
        descendant_access_accepted: true,
    };
    let login = WindowsLogin::InPlace {
        codex_home: home.to_path_buf(),
        volume_serial: 1,
        file_id: 2,
        allow_rw_rotate: true,
        expires_at_utc_secs,
        timings: wefton_transports::windows_login::WindowsLoginTimings::default(),
    };
    (login, approval)
}

#[test]
fn env_login_secrets() {
    let full = plan::canonical_runtime_env(&plan::CanonicalEnvSpec {
        proxy_url: Some("http://127.0.0.1:8471".to_string()),
        credential: plan::RuntimeCredential::CodexHome("C:\\dedicated".to_string()),
        ..canonical_spec_none()
    })
    .expect("full Codex env composes");
    assert_eq!(
        full.names(),
        vec![
            "SystemRoot",
            "windir",
            "ComSpec",
            "PATHEXT",
            "PATH",
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "NO_PROXY",
            "CODEX_HOME",
        ]
    );
    let materialized = full.materialize_for_final_spawn();
    assert_eq!(
        materialized.get("HTTP_PROXY").map(String::as_str),
        Some("http://127.0.0.1:8471")
    );
    assert_eq!(materialized.get("NO_PROXY").map(String::as_str), Some(""));
    assert_eq!(
        materialized.get("CODEX_HOME").map(String::as_str),
        Some("C:\\dedicated")
    );

    let keyed = muse_env_none();
    assert!(keyed.has("META_API_KEY"));
    let keyed_debug = format!("{keyed:?}");
    assert!(!keyed_debug.contains("sk\x2dwinlift-plan-fake-key"));
    assert!(keyed_debug.contains("META_API_KEY"));

    for url in [
        "http://127.0.0.1:1",
        "https://localhost:443",
        "http://[::1]:8080",
        "https://::1:9443",
    ] {
        plan::check_proxy_url(url).unwrap_or_else(|_| panic!("loopback proxy accepts {url}"));
    }
    for url in [
        "http://10.0.0.9:8080",
        "http://127.0.0.1",
        "ftp://127.0.0.1:21",
        "http://example.com:80",
        "http://127.0.0.1:0",
    ] {
        assert_eq!(
            reason_of(
                &plan::canonical_runtime_env(&plan::CanonicalEnvSpec {
                    proxy_url: Some(url.to_string()),
                    ..canonical_spec_none()
                })
                .unwrap_err()
            ),
            "proxy_url_denied",
            "url {url}"
        );
    }

    let home = std::path::PathBuf::from("C:\\dedicated");
    let key = unique("envlogin");
    let dir = format!("{key}-dir");
    let expiry = plan::host_now_utc_secs() + 600;
    let (login, approval) = staged_login(expiry, &home);
    plan::stage_windows_login(&key, &dir, login, approval.clone(), plan::host_now_ms())
        .expect("stage the login");
    let staged = plan::take_staged_windows_login(&key, plan::host_now_ms()).expect("take once");
    let launch = plan::authorize_staged_windows_launch(&staged, expiry - 1).expect("before expiry");
    assert!(matches!(launch, WindowsLaunch::CodexDir { .. }));
    let error = plan::authorize_staged_windows_launch(&staged, expiry).unwrap_err();
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "approval_expired");
    assert!(plan::take_staged_windows_login(&key, plan::host_now_ms()).is_none());

    let root = tempfile::tempdir().expect("approval fixture root");
    let approval_file = root.path().join(plan::WINDOWS_LOGIN_APPROVAL_FILE);
    std::fs::write(&approval_file, vec![b' '; 64 * 1024 + 1]).unwrap();
    assert_eq!(
        reason_of(&plan::load_windows_approval(root.path()).unwrap_err()),
        "approval_unreadable"
    );
    #[cfg(unix)]
    {
        let original = root.path().join("original.json");
        std::fs::rename(&approval_file, &original).unwrap();
        std::fs::write(
            &original,
            r#"{"runtimeId":"openai.codex","approvedRoot":"/tmp"}"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(&original, &approval_file).unwrap();
        assert_eq!(
            reason_of(&plan::load_windows_approval(root.path()).unwrap_err()),
            "approval_unreadable"
        );
    }

    #[cfg(target_os = "windows")]
    windows_env_login_secrets();
    println!("WINLIFT_PLAN env_login_secrets PASS");
}

#[cfg(target_os = "windows")]
fn windows_env_login_secrets() {
    let root = tempfile::tempdir().expect("fixture root");
    let data_dir = root.path().join("data");
    std::fs::create_dir(&data_dir).expect("data dir");
    let dedicated = root.path().join("switch-codex");
    std::fs::create_dir(&dedicated).expect("dedicated dir");
    std::fs::write(dedicated.join("auth.json"), "{\"fixture\":1}").expect("auth file");
    harden_owner_only(&dedicated.join("auth.json"));
    harden_owner_only(&dedicated);
    let now = plan::host_now_utc_secs();
    write_approval(&data_dir, &dedicated, now + 3600);
    let selection =
        plan::select_and_stage_codex_login(&data_dir, "lease-env-login", now).expect("select");
    assert_eq!(
        selection.access_ref,
        format!("{}lease-env-login", plan::STAGED_LOGIN_PREFIX)
    );
    assert_eq!(selection.expires_at_utc_secs, now + 3600);
    let staged = plan::take_staged_windows_login("lease-env-login", plan::host_now_ms())
        .expect("take the staged login");
    assert!(plan::authorize_staged_windows_launch(&staged, now + 3599).is_ok());
    drop(staged);

    let stale = root.path().join("stale-data");
    std::fs::create_dir(&stale).expect("stale dir");
    write_approval(&stale, &dedicated, now.saturating_sub(10));
    let error = plan::select_and_stage_codex_login(&stale, "lease-stale", now).unwrap_err();
    assert_eq!(reason_of(&error), "approval_expired");

    let missing = root.path().join("missing-data");
    std::fs::create_dir(&missing).expect("missing dir");
    let error = plan::select_and_stage_codex_login(&missing, "lease-missing", now).unwrap_err();
    assert_eq!(reason_of(&error), "login_missing");

    let program = std::env::var_os("ComSpec")
        .map(|value| value.to_string_lossy().into_owned())
        .expect("Windows hosts carry ComSpec");
    let env = plan::canonical_runtime_env(&plan::CanonicalEnvSpec {
        proxy_url: None,
        credential: plan::RuntimeCredential::CodexHome(dedicated.to_str().unwrap().to_string()),
        ..canonical_spec_none()
    })
    .expect("child env composes");
    let block = env.materialize_for_final_spawn();
    let tag = unique("envchild");
    let started = std::time::Instant::now();
    let run = wefton_isolation_backends::win_mxc_os::with_throwaway_profile(&tag, || {
        wefton_isolation_backends::win_mxc_os::run_in_job_capture(
            &program,
            &["/C".to_string(), "set".to_string()],
            &block,
            &std::env::temp_dir(),
            30_000,
            &tag,
        )
    })
    .expect("capture the child env");
    let elapsed_ms = started.elapsed().as_millis();
    assert!(!run.timed_out);
    assert_eq!(run.exit_code, 0);
    let text = String::from_utf8_lossy(&run.stdout).into_owned();
    assert!(!text.contains("sk\x2dwinlift-plan-fake-key"));
    let mut names: Vec<String> = Vec::new();
    let mut values = BTreeMap::new();
    for line in text.split(['\r', '\n']) {
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        names.push(name.to_ascii_uppercase());
        values.insert(name.to_ascii_uppercase(), value.to_string());
    }
    names.sort();
    names.dedup();
    for required in [
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "PATH",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "TEMP",
        "TMP",
        "CODEX_HOME",
    ] {
        assert!(
            names.contains(&required.to_string()),
            "child env names {names:?}"
        );
    }
    assert!(!values.contains_key("META_API_KEY"));
    assert!(!names.iter().any(|name| name.starts_with("WEFTON_")));
    assert_eq!(
        values.get("CODEX_HOME").map(String::as_str),
        Some(dedicated.to_str().unwrap())
    );
    let host_profile = std::env::var("USERPROFILE").unwrap_or_default();
    let child_profile = values.get("USERPROFILE").cloned().unwrap_or_default();
    assert!(!child_profile.is_empty());
    assert_ne!(child_profile, host_profile);
    assert!(wefton_isolation_backends::win_mxc_os::no_leftovers(&tag));
    println!("WINLIFT_PLAN env_child_capture_ms={elapsed_ms}");
}

#[test]
fn review_scope() {
    let copy = "C:\\review\\copy".to_string();
    let scratch = "C:\\review\\scratch".to_string();
    let approved = [copy.clone()];
    let roots = [copy.clone(), scratch.clone()];
    plan::check_reviewer_workspace(
        "reviewer",
        "rw",
        &approved,
        &roots,
        Some(std::path::Path::new(&copy)),
    )
    .expect("the sealed reviewer shape checks");
    let approved_pair = vec![copy.clone(), scratch.clone()];
    let roots_pair = vec![copy.clone(), scratch.clone()];
    let error = plan::check_reviewer_workspace("reviewer", "rw", &approved_pair, &roots_pair, None)
        .unwrap_err();
    assert_eq!(reason_of(&error), "reviewer_shape_mismatch");
    let approved_one = vec![copy.clone()];
    let roots_single = vec![copy.clone()];
    let error =
        plan::check_reviewer_workspace("reviewer", "rw", &approved_one, &roots_single, None)
            .unwrap_err();
    assert_eq!(reason_of(&error), "reviewer_shape_mismatch");
    let roots_same = vec![copy.clone(), copy.clone()];
    let error = plan::check_reviewer_workspace("reviewer", "rw", &approved_one, &roots_same, None)
        .unwrap_err();
    assert_eq!(reason_of(&error), "reviewer_shape_mismatch");
    let roots_swapped = vec![scratch.clone(), copy.clone()];
    let error =
        plan::check_reviewer_workspace("reviewer", "rw", &approved_one, &roots_swapped, None)
            .unwrap_err();
    assert_eq!(reason_of(&error), "reviewer_shape_mismatch");
    let error = plan::check_reviewer_workspace("reviewer", "ro", &approved_one, &roots_pair, None)
        .unwrap_err();
    assert_eq!(reason_of(&error), "reviewer_shape_mismatch");
    let drift = std::path::PathBuf::from("C:\\work");
    let error =
        plan::check_reviewer_workspace("reviewer", "rw", &approved_one, &roots_pair, Some(&drift))
            .unwrap_err();
    assert_eq!(reason_of(&error), "reviewer_shape_mismatch");

    let mut reviewer = spawn_request();
    reviewer.policy.role = "reviewer".to_string();
    reviewer.policy.approved_root_identities = vec![copy.clone()];
    reviewer.policy.review_roots = vec![copy.clone(), scratch.clone()];
    reviewer.policy.work_access = "rw".to_string();
    plan::build_mxc_plan(&reviewer).expect("reviewer plan seals without git");
    reviewer.policy.git_metadata_roots = vec!["C:\\work\\.git".to_string()];
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&reviewer).unwrap_err()),
        "reviewer_git_denied"
    );

    let mut role = spawn_request();
    role.runtime_id = "meta.muse".to_string();
    role.mode = "one-shot".to_string();
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&role).unwrap_err()),
        "muse_uses_prepared_oneshot"
    );
    let mut fence = spawn_request();
    fence.lease.fencing_revision = 0;
    assert_eq!(
        reason_of(&plan::build_mxc_plan(&fence).unwrap_err()),
        "lease_fence_mismatch"
    );

    #[cfg(target_os = "windows")]
    {
        use wefton_isolation_backends::win_paths::{GrantedAccess, map_native_paths};
        let root = tempfile::tempdir().expect("review roots");
        let copy_dir = root.path().join("copy");
        let scratch_dir = root.path().join("scratch");
        std::fs::create_dir(&copy_dir).expect("copy dir");
        std::fs::create_dir(&scratch_dir).expect("scratch dir");
        let mut policy = spawn_request().policy;
        policy.role = "reviewer".to_string();
        policy.work_access = "rw".to_string();
        policy.approved_root_identities = vec![copy_dir.to_str().unwrap().to_string()];
        policy.review_roots = vec![
            copy_dir.to_str().unwrap().to_string(),
            scratch_dir.to_str().unwrap().to_string(),
        ];
        match map_native_paths(&policy) {
            Ok(grants) => {
                assert_eq!(grants.len(), 2);
                assert!(matches!(grants[0].access, GrantedAccess::ReadOnly));
                assert!(matches!(grants[1].access, GrantedAccess::Writable));
                assert_ne!(grants[0].native_path, grants[1].native_path);
            }
            Err(error) => assert_eq!(reason_of(&error), "invalid_input"),
        }
        let mut worker = spawn_request().policy;
        worker.approved_root_identities = vec![copy_dir.to_str().unwrap().to_string()];
        let grants = map_native_paths(&worker).expect("worker root still maps");
        assert_eq!(grants.len(), 1);
        assert!(matches!(grants[0].access, GrantedAccess::Writable));
    }
    println!("WINLIFT_PLAN review_scope PASS");
}
