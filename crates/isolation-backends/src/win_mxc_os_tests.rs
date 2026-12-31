use super::*;

#[test]
fn off_windows_capture_refuses_loudly() {
    if cfg!(target_os = "windows") {
        return;
    }
    let error = run_in_job_capture(
        "cmd",
        &[],
        &BTreeMap::new(),
        std::path::Path::new("/tmp"),
        1_000,
        "tag-fixture",
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("windows_only".to_string()))
    );
}

#[test]
fn off_windows_sid_derivation_refuses_loudly() {
    if cfg!(target_os = "windows") {
        return;
    }
    let error = derive_appcontainer_sid("tag-fixture").unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("windows_only".to_string()))
    );
}

#[test]
fn off_windows_profile_guard_runs_the_body() {
    if cfg!(target_os = "windows") {
        return;
    }
    let value = with_throwaway_profile("tag-fixture", || Ok::<_, WeftonError>(41)).unwrap();
    assert_eq!(value, 41);
    assert!(no_leftovers("tag-fixture"));
}

#[test]
fn throwaway_cleanup_failure_keeps_its_coded_refusal() {
    assert!(check_throwaway_cleanup(true).is_ok());
    let error = check_throwaway_cleanup(false).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("profile_cleanup_failed".to_string()))
    );
}

#[test]
fn off_windows_deadline_capture_refuses_loudly() {
    if cfg!(target_os = "windows") {
        return;
    }
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let error = run_in_job_capture_at(
        "cmd",
        &[],
        &BTreeMap::new(),
        std::path::Path::new("/tmp"),
        end,
        "tag-fixture",
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("windows_only".to_string()))
    );
    let value = with_throwaway_profile_at("tag-fixture", end, || Ok::<_, WeftonError>(7)).unwrap();
    assert_eq!(value, 7);
}

#[cfg(target_os = "windows")]
#[test]
fn throwaway_profile_at_refuses_an_expired_deadline_before_setup() {
    let tag = format!("wefton-mxc-expired-{}", std::process::id());
    let end = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let error = with_throwaway_profile_at(&tag, end, || Ok::<_, WeftonError>(())).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("deadline_exceeded".to_string()))
    );
    assert!(no_leftovers(&tag), "expired setup creates no profile");
}

#[cfg(target_os = "windows")]
#[test]
fn capture_at_refuses_an_expired_deadline_during_setup() {
    let program = std::env::var("ComSpec").expect("ComSpec must identify the Windows test shell");
    let tag = format!("wefton-mxc-expired-capture-{}", std::process::id());
    let end = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let error = with_throwaway_profile(&tag, || {
        run_in_job_capture_at(
            &program,
            &["/C".into(), "exit 0".into()],
            &BTreeMap::new(),
            &std::env::temp_dir(),
            end,
            &tag,
        )
    })
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("deadline_exceeded".to_string()))
    );
    assert!(no_leftovers(&tag));
}

#[test]
fn off_windows_root_accounting_refuses_loudly() {
    if cfg!(target_os = "windows") {
        return;
    }
    let error =
        check_writable_roots_free_space(&[std::path::PathBuf::from("/tmp")], 1).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("windows_only".to_string()))
    );
}

#[test]
fn root_accounting_rejects_empty_and_unbounded_sets() {
    let error = check_writable_roots_free_space(&[], 1).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("writable_roots_empty".to_string()))
    );
    let many = vec![std::path::PathBuf::from("/tmp"); MAX_WRITABLE_ROOTS + 1];
    let error = check_writable_roots_free_space(&many, 1).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("writable_roots_unbounded".to_string()))
    );
    let bound = vec![std::path::PathBuf::from("/tmp"); MAX_WRITABLE_ROOTS];
    if cfg!(target_os = "windows") {
        return;
    }
    let error = check_writable_roots_free_space(&bound, 1).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("windows_only".to_string()))
    );
}

#[cfg(target_os = "windows")]
#[test]
fn root_accounting_reports_validated_identities() {
    let root = std::env::temp_dir();
    let report = check_writable_roots_free_space(&[root], 1).expect("temp dir is measurable");
    assert_eq!(report.roots.len(), 1);
    assert_eq!(report.reserve_bytes, 1);
    let space = &report.roots[0];
    assert!(
        space.root.starts_with(r"\\?\"),
        "root is the validated final-path identity: {}",
        space.root
    );
    assert!(!space.volume.is_empty());
    assert!(space.free_bytes > 0);
    assert!(space.meets_reserve);
}

#[cfg(target_os = "windows")]
#[test]
fn capture_timeout_is_surfaced() {
    let program = std::env::var("ComSpec").expect("ComSpec must identify the Windows test shell");
    let tag = format!("wefton-mxc-thin-timeout-{}", std::process::id());
    let started = std::time::Instant::now();
    let run = with_throwaway_profile(&tag, || {
        run_in_job_capture(
            &program,
            &[
                "/C".into(),
                "for /l %i in (1,1,2147483647) do set /a x=1 >nul".into(),
            ],
            &BTreeMap::new(),
            &std::env::temp_dir(),
            200,
            &tag,
        )
    })
    .expect("the AppContainer profile and child must run and clean up");
    let elapsed = started.elapsed();
    assert!(run.timed_out);
    assert_eq!(run.exit_code, 1);
    assert!(no_leftovers(&tag));
    assert!(
        elapsed >= std::time::Duration::from_millis(80),
        "capture with 200ms budget must execute before timing out: {elapsed:?}"
    );
}
