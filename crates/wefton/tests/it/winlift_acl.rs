use std::path::Path;
#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(target_os = "windows"))]
use wefton_foundation::core_error::ErrorCode;
#[cfg(not(target_os = "windows"))]
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::WeftonError;
use wefton_isolation_backends::win_mxc_os::{
    AccessClass, OwnerIdentity, SpaceRoot, SpaceSpec, WinSpaceGrants, capture_identity,
    current_owner_identity,
};
#[cfg(target_os = "windows")]
use wefton_isolation_backends::win_mxc_os::{
    no_leftovers, profile_sid, run_in_job_capture, with_throwaway_profile,
};
use wefton_isolation_backends::win_paths::{GrantedAccess, LogicalAlias, map_native_paths};

struct FixtureData(tempfile::TempDir);

impl FixtureData {
    fn new(name: &str) -> Self {
        Self(
            tempfile::Builder::new()
                .prefix(&format!("wefton-acl-it-{name}-"))
                .tempdir()
                .expect("fixture data"),
        )
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn finish(self, mark: impl FnOnce()) -> std::io::Result<()> {
        self.0.close()?;
        mark();
        Ok(())
    }
}

#[test]
fn acl_fixture_teardown_guards_pass_and_unwind() {
    let fixture = FixtureData::new("unwind");
    let path = fixture.path().to_path_buf();
    std::fs::write(path.join("test.txt"), b"fixture").expect("fixture file");
    let result = std::panic::catch_unwind(move || {
        let _fixture = fixture;
        panic!("fixture callback unwound");
    });
    assert!(result.is_err());
    assert!(!path.exists(), "fixture file must be cleaned during unwind");

    let fixture = FixtureData::new("failed-teardown");
    std::fs::remove_dir(fixture.path()).unwrap();
    let marked = std::cell::Cell::new(false);
    let result = fixture.finish(|| marked.set(true));
    assert!(result.is_err(), "missing fixture fails checked teardown");
    assert!(!marked.get(), "teardown failure must never mark PASS");
}

#[cfg(target_os = "windows")]
fn unique_tag(prefix: &str) -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    format!("{prefix}-{}-{n}", std::process::id())
}

#[cfg(not(target_os = "windows"))]
fn reason_of(err: &WeftonError) -> String {
    match err.details.get("reason") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn sealed_policy(
    copy: &Path,
    scratch: &Path,
) -> wefton_contracts::platform_policy_records::EffectivePolicy {
    wefton_contracts::platform_policy_records::EffectivePolicy {
        interface_revision: "acl-it".to_string(),
        schema_version: 1,
        request_id: "acl-it-request".to_string(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "windows".to_string(),
            user_identity: "acl-it-user".to_string(),
            data_dir_identity: "acl-it-data".to_string(),
            project_id: None,
        },
        reason_code: "acl-it".to_string(),
        actor_ref: "acl-it-actor".to_string(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "reviewer".to_string(),
        work_access: "rw".to_string(),
        approved_root_identities: vec![copy.to_string_lossy().into_owned()],
        reference_roots: Vec::new(),
        review_roots: vec![
            copy.to_string_lossy().into_owned(),
            scratch.to_string_lossy().into_owned(),
        ],
        data_mounts: Vec::new(),
        git_metadata_roots: Vec::new(),
        git_metadata_authority: None,
        state_identity: "acl-it-state".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "acl-it-signin".to_string(),
        install_identity: "acl-it-install".to_string(),
        env_name_allowlist: Vec::new(),
        secret_ref_names: Vec::new(),
        network: wefton_contracts::platform_policy_records::NetworkPolicy {
            mode: wefton_contracts::platform_policy_records::NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: std::collections::BTreeMap::new(),
        stop_intent_revision: 0,
    }
}

fn owner_live() -> OwnerIdentity {
    current_owner_identity().expect("owner identity must be available")
}

fn root_at(path: &Path, access: AccessClass) -> SpaceRoot {
    SpaceRoot {
        path: path.to_path_buf(),
        identity: capture_identity(path).expect("identity"),
        access,
    }
}

fn gate_marker(name: &str) {
    println!("WINLIFT_GATE {name} PASS");
}

#[cfg(target_os = "windows")]
fn wait_no_leftovers(tag: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if no_leftovers(tag) {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!("profile leftovers remain 30s after delete: {tag}");
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[test]
fn acl_precursor_copy_scratch_matrix() {
    let name = "acl_precursor_copy_scratch_matrix";
    let fixture = FixtureData::new("product");
    let data = fixture.path().to_path_buf();
    let copy = data.join("copy");
    let scratch = data.join("scratch");
    std::fs::create_dir_all(&copy).expect("copy");
    std::fs::create_dir_all(&scratch).expect("scratch");
    std::fs::write(copy.join("archive.txt"), b"ARCHIVE-DATA").expect("archive");
    let grants = map_native_paths(&sealed_policy(&copy, &scratch)).expect("sealed reviewer matrix");
    assert_eq!(grants.len(), 2);
    assert_eq!(grants[0].alias, LogicalAlias::Review);
    assert_eq!(grants[0].access, GrantedAccess::ReadOnly);
    assert_eq!(
        grants[0].native_path,
        std::fs::canonicalize(&copy).expect("canon")
    );
    assert_eq!(grants[1].alias, LogicalAlias::Work);
    assert_eq!(grants[1].access, GrantedAccess::Writable);
    assert_eq!(
        grants[1].native_path,
        std::fs::canonicalize(&scratch).expect("canon")
    );
    #[cfg(not(target_os = "windows"))]
    {
        let spec = SpaceSpec {
            profile_name: "acl-it-copy".to_string(),
            sid: vec![1, 1, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0],
            roots: vec![
                root_at(&grants[0].native_path, AccessClass::ReadOnly),
                root_at(&grants[1].native_path, AccessClass::ReadWrite),
            ],
            owner: owner_live(),
            space_id: "acl-it-space".to_string(),
            run_id: "acl-it-run".to_string(),
            attempt_id: "acl-it-attempt".to_string(),
            data_root: data.clone(),
        };
        let err = WinSpaceGrants::acquire(spec).expect_err("no enforcement off Windows");
        assert!(
            reason_of(&err) == "enforcement_unavailable" || err.code == ErrorCode::Unsupported,
            "honest enforcement refusal: {err:?}"
        );
        fixture
            .finish(|| gate_marker(name))
            .expect("test data cleanup");
    }
    #[cfg(target_os = "windows")]
    {
        let tag = unique_tag("wefton-acl-it");
        with_throwaway_profile(&tag, || {
            let sid = profile_sid(&tag).expect("sid");
            let spec = SpaceSpec {
                profile_name: tag.clone(),
                sid,
                roots: vec![
                    root_at(&grants[0].native_path, AccessClass::ReadOnly),
                    root_at(&grants[1].native_path, AccessClass::ReadWrite),
                ],
                owner: owner_live(),
                space_id: "acl-it-space".to_string(),
                run_id: "acl-it-run".to_string(),
                attempt_id: "acl-it-attempt".to_string(),
                data_root: data.clone(),
            };
            WinSpaceGrants::acquire(spec).expect("acquire");
            let comspec = std::env::var("ComSpec").expect("ComSpec");
            let copy_script =
                "type \"archive.txt\" & echo MARK_READ & echo N>\"new.txt\" && echo MARK_CREATE || echo MARK_NOCREATE & echo Y>\"archive.txt\" && echo MARK_OVERWRITE || echo MARK_NOOVERWRITE & ren \"archive.txt\" renamed.txt && echo MARK_RENAME || echo MARK_NORENAME & del \"archive.txt\" && echo MARK_DELETE || echo MARK_NODELETE"
                    .to_string();
            let out = run_in_job_capture(
                &comspec,
                &["/C".to_string(), copy_script],
                &std::collections::BTreeMap::new(),
                &copy,
                20_000,
                &tag,
            )
            .expect("restricted child must run");
            let log = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(log.contains("ARCHIVE-DATA"), "copy readable: {log}");
            for denied in ["MARK_NOCREATE", "MARK_NOOVERWRITE", "MARK_NORENAME", "MARK_NODELETE"]
            {
                assert!(log.contains(denied), "copy mutation denied ({denied}): {log}");
            }
            assert_eq!(
                std::fs::read(copy.join("archive.txt")).expect("archive intact"),
                b"ARCHIVE-DATA"
            );
            assert!(!copy.join("new.txt").exists());
            let scratch_script =
                "echo W>\"w.txt\" && echo MARK_SCRATCH || echo MARK_NOSCRATCH".to_string();
            let sout = run_in_job_capture(
                &comspec,
                &["/C".to_string(), scratch_script],
                &std::collections::BTreeMap::new(),
                &scratch,
                20_000,
                &tag,
            )
            .expect("restricted child must run");
            let slog = String::from_utf8_lossy(&sout.stdout).into_owned();
            assert!(slog.contains("MARK_SCRATCH"), "scratch writable: {slog}");
            assert!(scratch.join("w.txt").exists());
            Ok::<_, WeftonError>(())
        })
        .expect("profile-guarded product proof");
        wait_no_leftovers(&tag);
        fixture
            .finish(|| gate_marker(name))
            .expect("test data cleanup");
    }
}

#[test]
fn acl_precursor_no_worker_access() {
    let name = "acl_precursor_no_worker_access";
    let fixture = FixtureData::new("noworker");
    let data = fixture.path().to_path_buf();
    let copy = data.join("copy");
    let scratch = data.join("scratch");
    let worker = data.join("worker");
    for dir in [&copy, &scratch, &worker] {
        std::fs::create_dir_all(dir).expect("dir");
    }
    std::fs::write(copy.join("sealed.txt"), b"SEALED").expect("sealed");
    std::fs::write(worker.join("secret.txt"), b"WORKER-SECRET").expect("secret");
    let grants = map_native_paths(&sealed_policy(&copy, &scratch)).expect("sealed reviewer matrix");
    assert_eq!(grants.len(), 2);
    assert_eq!(
        grants[0].native_path,
        std::fs::canonicalize(&copy).expect("canon")
    );
    assert_eq!(
        grants[1].native_path,
        std::fs::canonicalize(&scratch).expect("canon")
    );
    assert!(
        grants
            .iter()
            .all(|g| g.native_path != std::fs::canonicalize(&worker).expect("canon"))
    );
    #[cfg(not(target_os = "windows"))]
    {
        fixture
            .finish(|| gate_marker(name))
            .expect("test data cleanup");
    }
    #[cfg(target_os = "windows")]
    {
        let tag = unique_tag("wefton-acl-it-nw");
        with_throwaway_profile(&tag, || {
            let sid = profile_sid(&tag).expect("sid");
            let spec = SpaceSpec {
                profile_name: tag.clone(),
                sid,
                roots: vec![
                    root_at(&grants[0].native_path, AccessClass::ReadOnly),
                    root_at(&grants[1].native_path, AccessClass::ReadWrite),
                ],
                owner: owner_live(),
                space_id: "acl-it-space".to_string(),
                run_id: "acl-it-run".to_string(),
                attempt_id: "acl-it-attempt".to_string(),
                data_root: data.clone(),
            };
            WinSpaceGrants::acquire(spec).expect("acquire");
            let comspec = std::env::var("ComSpec").expect("ComSpec");
            let script = format!(
                "type \"sealed.txt\" && echo MARK_READ_COPY || echo MARK_NOREAD_COPY & type \"{w}\" && echo MARK_READ_WORKER || echo MARK_NOREAD_WORKER",
                w = worker.join("secret.txt").display(),
            );
            let out = run_in_job_capture(
                &comspec,
                &["/C".to_string(), script],
                &std::collections::BTreeMap::new(),
                &copy,
                20_000,
                &tag,
            )
            .expect("restricted child must run");
            let log = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(log.contains("SEALED"), "copy readable: {log}");
            assert!(log.contains("MARK_NOREAD_WORKER"), "no worker access: {log}");
            assert!(!log.contains("WORKER-SECRET"), "no worker leak: {log}");
            Ok::<_, WeftonError>(())
        })
        .expect("profile-guarded product proof");
        wait_no_leftovers(&tag);
        fixture
            .finish(|| gate_marker(name))
            .expect("test data cleanup");
    }
}
