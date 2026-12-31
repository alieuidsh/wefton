use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) static NEXT: AtomicUsize = AtomicUsize::new(0);

pub(super) fn unique_tag(prefix: &str) -> String {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    track_profile(format!("{prefix}-{}-{n}", std::process::id()))
}

/// Profiles and folders a test named. They are removed when the test's thread ends, also when
/// the test fails part way, so a failing run leaves no profile or folder behind. A test that
/// already cleaned up loses nothing: removing what is gone is a no-op.
#[derive(Default)]
pub(super) struct Leftovers {
    profiles: Vec<String>,
    dirs: Vec<wefton_testkit::TempDir>,
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        for profile in &self.profiles {
            // Profile removal can fail for a moment while other tests create or delete
            // profiles; a few short retries keep a busy parallel run from leaving one behind.
            for _ in 0..5 {
                let _ = crate::win_mxc_os::delete_profile(profile);
                if crate::win_mxc_os::no_leftovers(profile) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
    }
}

std::thread_local! {
    static LEFTOVERS: std::cell::RefCell<Leftovers> = std::cell::RefCell::new(Leftovers::default());
}

/// Remember a profile name so it is deleted when the test ends.
pub(super) fn track_profile(tag: String) -> String {
    LEFTOVERS.with(|left| left.borrow_mut().profiles.push(tag.clone()));
    tag
}

pub(super) fn sid_byte(last: u8) -> Vec<u8> {
    vec![1, 1, 0, 0, 0, 0, 0, 5, last, 0, 0, 0]
}

pub(super) fn reason_of(err: &WeftonError) -> String {
    match err.details.get("reason") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => String::new(),
    }
}

pub(super) fn owner_live() -> OwnerIdentity {
    current_owner_identity().expect("owner identity must be available")
}

pub(super) fn dead_owner() -> OwnerIdentity {
    #[cfg(target_os = "windows")]
    let mut child = std::process::Command::new("cmd")
        .args(["/C", "ping -n 2 127.0.0.1 >nul"])
        .spawn()
        .expect("sleeper");
    #[cfg(not(target_os = "windows"))]
    let mut child = std::process::Command::new("sleep")
        .arg("0.3")
        .spawn()
        .expect("sleeper");
    let pid = child.id();
    let creation = process_creation(pid).expect("sleeper creation");
    let _ = child.wait();
    OwnerIdentity { pid, creation }
}

pub(super) fn data_dir(name: &str) -> PathBuf {
    let dir = wefton_testkit::TempDir::new(&format!("wefton-acl-{name}"));
    let path = dir.to_path_buf();
    LEFTOVERS.with(|left| left.borrow_mut().dirs.push(dir));
    path
}

pub(super) fn subdir(parent: &Path, name: &str) -> PathBuf {
    let d = parent.join(name);
    std::fs::create_dir_all(&d).expect("subdir");
    d
}

pub(super) fn root_at(path: &Path, access: AccessClass) -> SpaceRoot {
    SpaceRoot {
        path: path.to_path_buf(),
        identity: capture_identity(path).expect("identity"),
        access,
    }
}

pub(super) fn make_spec(
    profile: &str,
    sid: Vec<u8>,
    roots: Vec<SpaceRoot>,
    owner: OwnerIdentity,
    data_root: &Path,
) -> SpaceSpec {
    SpaceSpec {
        profile_name: profile.to_string(),
        sid,
        roots,
        owner,
        space_id: format!("{profile}-space"),
        run_id: format!("{profile}-run"),
        attempt_id: format!("{profile}-attempt"),
        data_root: data_root.to_path_buf(),
    }
}

pub(super) fn plant_ledger(
    data: &Path,
    profile: &str,
    sid: &[u8],
    owner: OwnerIdentity,
    roots: &[(PathBuf, AccessClass)],
) {
    #[cfg(target_os = "windows")]
    crate::win_mxc_os::create_profile(&track_profile(profile.to_string()))
        .expect("fixture profile");
    #[cfg(target_os = "windows")]
    let effective_sid = {
        let _ = sid;
        profile_sid(profile).expect("fixture sid")
    };
    #[cfg(not(target_os = "windows"))]
    let effective_sid = sid.to_vec();
    let applied: Vec<AppliedGrant> = roots
        .iter()
        .map(|(p, a)| {
            let id = capture_identity(p).expect("fixture identity");
            AppliedGrant {
                path: p.clone(),
                identity: id,
                access: *a,
                mask: a.mask(),
                inherit_flags: a.inherit_for(id.is_dir),
                kind: AceKind::Allow,
            }
        })
        .collect();
    let spec = SpaceSpec {
        profile_name: profile.to_string(),
        sid: effective_sid,
        roots: Vec::new(),
        owner,
        space_id: format!("{profile}-space"),
        run_id: format!("{profile}-run"),
        attempt_id: format!("{profile}-attempt"),
        data_root: data.to_path_buf(),
    };
    let dir = pinned_ledger_dir(data, true)
        .expect("fixture ledger")
        .expect("dir");
    write_ledger(&dir, &ledger_name(data, profile), &spec, &applied, None).expect("plant ledger");
    #[cfg(target_os = "windows")]
    {
        for grant in &applied {
            if std::fs::symlink_metadata(&grant.path).is_err() {
                continue;
            }
            let handle = super::platform_open_no_follow(&grant.path).expect("fixture open");
            super::platform_apply_ace(&handle, grant, &spec.sid).expect("fixture apply");
        }
    }
}

/// Complete a planted ledger with a bound Job and the identity of its exited child.
/// An exited owner alone cannot authorize even the first ACL change.
#[cfg(windows)]
pub(super) fn record_exited_job(data: &Path, profile: &str) {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
    use wefton_process::win_process::{
        create_job, spawn_in_job_suspended_checked, wait_process_bounded,
    };

    let mut job = create_job().expect("fixture Job");
    let id = job.bind_for_teardown().expect("bind fixture Job");
    let request = ProcessSpawnRequest {
        command: std::env::var("ComSpec").unwrap(),
        argv: vec!["/D".into(), "/C".into(), "exit 0".into()],
        cwd: data.to_owned(),
        environment: wefton_contracts::child_env::ChildEnvironment::new(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "acl-recovery".into(),
            phase: "spawn".into(),
            remaining_ms: 30_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let child = spawn_in_job_suspended_checked(&job, &request, None).unwrap();
    let (pid, creation) = child.recovery_identity(&job).unwrap();
    let dir = pinned_ledger_dir(data, false).unwrap().unwrap();
    let name = ledger_name(data, profile);
    let mut record: serde_json::Value = serde_json::from_slice(&dir.read(&name).unwrap()).unwrap();
    record["owned_job_v1"] = serde_json::json!(format!("{id:032x}"));
    dir.store
        .replace(&name, &serde_json::to_vec(&record).unwrap())
        .unwrap();
    store::write_recovery(&dir, &name, pid, creation).unwrap();
    let child = child.resume().unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    assert_eq!(wait_process_bounded(&child, end).unwrap(), 0);
}

pub(super) fn ledger_name(data: &Path, profile: &str) -> String {
    ledger_path_for(data, profile)
        .expect("ledger path")
        .file_name()
        .expect("file name")
        .to_string_lossy()
        .into_owned()
}

pub(super) fn unplant(data: &Path, profile: &str) {
    #[cfg(target_os = "windows")]
    crate::win_mxc_os::delete_profile(profile);
    #[cfg(not(target_os = "windows"))]
    let _ = profile;
    let _ = std::fs::remove_dir_all(data);
}

#[cfg(target_os = "windows")]
pub(super) fn wait_no_leftovers(tag: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if crate::win_mxc_os::no_leftovers(tag) {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!("profile leftovers remain 30s after delete: {tag}");
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[cfg(target_os = "windows")]
pub(super) fn run_child(tag: &str, cwd: &Path, script: &str) -> String {
    use std::collections::BTreeMap;
    let comspec = std::env::var("ComSpec").expect("ComSpec names the shell");
    let out = crate::win_mxc_os::run_in_job_capture(
        &comspec,
        &["/C".to_string(), script.to_string()],
        &BTreeMap::new(),
        cwd,
        20_000,
        tag,
    )
    .expect("restricted child must run");
    assert!(!out.timed_out, "restricted child timed out");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub(super) fn plant_raw_ledger(
    data: &Path,
    profile: &str,
    sid: &[u8],
    owner: OwnerIdentity,
    roots: &[(PathBuf, ObjectIdentity, AccessClass)],
) {
    #[cfg(target_os = "windows")]
    crate::win_mxc_os::create_profile(&track_profile(profile.to_string()))
        .expect("fixture profile");
    #[cfg(target_os = "windows")]
    let effective_sid = {
        let _ = sid;
        profile_sid(profile).expect("fixture sid")
    };
    #[cfg(not(target_os = "windows"))]
    let effective_sid = sid.to_vec();
    let applied: Vec<AppliedGrant> = roots
        .iter()
        .map(|(p, id, a)| AppliedGrant {
            path: p.clone(),
            identity: *id,
            access: *a,
            mask: a.mask(),
            inherit_flags: a.inherit_for(id.is_dir),
            kind: AceKind::Allow,
        })
        .collect();
    let spec = SpaceSpec {
        profile_name: profile.to_string(),
        sid: effective_sid,
        roots: Vec::new(),
        owner,
        space_id: format!("{profile}-space"),
        run_id: format!("{profile}-run"),
        attempt_id: format!("{profile}-attempt"),
        data_root: data.to_path_buf(),
    };
    let dir = pinned_ledger_dir(data, true)
        .expect("fixture ledger")
        .expect("dir");
    write_ledger(&dir, &ledger_name(data, profile), &spec, &applied, None)
        .expect("plant raw ledger");
}

pub(super) fn reviewer_policy(
    copy: &str,
    scratch: Option<&str>,
    mutate: impl FnOnce(&mut wefton_contracts::platform_policy_records::EffectivePolicy),
) -> wefton_contracts::platform_policy_records::EffectivePolicy {
    use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
    use wefton_contracts::platform_records::PlatformScope;
    let mut p = EffectivePolicy {
        interface_revision: "acl".to_string(),
        schema_version: 1,
        request_id: "acl-request".to_string(),
        scope: PlatformScope {
            os: "windows".to_string(),
            user_identity: "acl-user".to_string(),
            data_dir_identity: "acl-data".to_string(),
            project_id: None,
        },
        reason_code: "acl".to_string(),
        actor_ref: "acl-actor".to_string(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "reviewer".to_string(),
        work_access: "rw".to_string(),
        approved_root_identities: vec![copy.to_string()],
        reference_roots: Vec::new(),
        review_roots: scratch
            .map(|s| vec![copy.to_string(), s.to_string()])
            .unwrap_or_default(),
        data_mounts: Vec::new(),
        git_metadata_roots: Vec::new(),
        git_metadata_authority: None,
        state_identity: "acl-state".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "acl-signin".to_string(),
        install_identity: "acl-install".to_string(),
        env_name_allowlist: Vec::new(),
        secret_ref_names: Vec::new(),
        network: NetworkPolicy {
            mode: NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: std::collections::BTreeMap::new(),
        stop_intent_revision: 0,
    };
    mutate(&mut p);
    p
}
