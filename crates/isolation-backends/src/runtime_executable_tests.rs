#![cfg(target_os = "linux")]

use crate::runtime_executable::{
    CompanionRel, RuntimeCompanion, RuntimeExecutableIdentity, RuntimeExecutableOwner,
    RuntimeExecutableRow, codex_executable_identity, codex_executable_row,
    row_from_catalog_profile,
};
use crate::runtime_owner_common::RuntimeCatalog;
use crate::runtime_profile::RuntimeProfileOwner;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionEvidence,
    LaunchVersionIdentity, LeasePurpose, NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformError, PlatformErrorClass,
    PlatformScope,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_execution_ports::linux_launch_inputs::{
    AdmittedLinuxProfile, LinuxBind, LinuxExecutablePort, LinuxExecutableValues, LinuxLaunchLease,
    LinuxMountAccess, LinuxProfilePort, LinuxProfileValues, LinuxSignInSpec,
    VerifiedLinuxExecutable,
};
use wefton_foundation::core_error::{JsonValue, WeftonError};

#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }
#[rustfmt::skip]
fn deadline() -> PlatformDeadline { PlatformDeadline { operation_id: "op-spawn-1".to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }
#[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }
#[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }
#[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "openai.codex".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }
#[rustfmt::skip]
fn policy() -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities: Vec::new(), reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }
#[rustfmt::skip]
fn spawn_request() -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(), profile_ref: "profile-fixture".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline(), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }

struct Catalog;
impl RuntimeCatalog for Catalog {
    fn profiles(&self) -> Result<Vec<JsonValue>, WeftonError> {
        fn convert(value: serde_json::Value) -> JsonValue {
            match value {
                serde_json::Value::Null => JsonValue::Null,
                serde_json::Value::String(s) => JsonValue::String(s),
                serde_json::Value::Array(v) => {
                    JsonValue::Array(v.into_iter().map(convert).collect())
                }
                serde_json::Value::Object(v) => {
                    JsonValue::Object(v.into_iter().map(|(k, v)| (k, convert(v))).collect())
                }
                serde_json::Value::Bool(flag) => JsonValue::Bool(flag),
                serde_json::Value::Number(number) => JsonValue::Number(
                    number
                        .as_i64()
                        .map(wefton_foundation::core_error::JsonNumber::Signed)
                        .or_else(|| {
                            number
                                .as_u64()
                                .map(wefton_foundation::core_error::JsonNumber::Unsigned)
                        })
                        .unwrap_or(wefton_foundation::core_error::JsonNumber::Float(
                            number.as_f64().unwrap_or(f64::NAN),
                        )),
                ),
            }
        }
        let data: serde_json::Value = serde_json::from_str(include_str!(
            "../../../assets/runtimes/runtime_records.json"
        ))
        .unwrap();
        Ok(data["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .cloned()
            .map(convert)
            .collect())
    }
}

fn codex_profile_json() -> JsonValue {
    Catalog
        .profiles()
        .unwrap()
        .into_iter()
        .find(|value| {
            matches!(
                value,
                JsonValue::Object(row)
                    if matches!(row.get("runtime_id"), Some(JsonValue::String(v)) if v == "openai.codex")
                        && matches!(row.get("mode"), Some(JsonValue::String(v)) if v == "app-server")
            )
        })
        .expect("codex profile row")
}

fn apply_row(request: &mut BackendSpawnRequest, row: &RuntimeExecutableRow, executable: &Path) {
    request.runtime_id = row.runtime_id.clone();
    request.mode = row.mode.clone();
    request.work.runtime_id = row.runtime_id.clone();
    request.work.mode = row.mode.clone();
    request.lease.runtime_id = row.runtime_id.clone();
    request.version.runtime_id = row.runtime_id.clone();
    request.version.mode = row.mode.clone();
    request.version.selected_version = row.runtime_version.clone();
    request.version.canonical_executable_identity = executable.to_str().unwrap().to_string();
    request.version.capability_record_ref = request.version.verification_record_ref.clone();
    request.policy.version_evidence = Some(LaunchVersionEvidence {
        runtime_id: row.runtime_id.clone(),
        runtime_version: row.runtime_version.clone(),
        schema_hash: row.schema_hash.clone(),
        binary_hash: row.binary_hash.clone(),
        evidence_ref: request.version.verification_record_ref.clone(),
        expires_at: std::time::SystemTime::now() + std::time::Duration::from_secs(60),
    });
}

fn stage(name: &str) -> crate::test_scratch::Scratch {
    crate::test_scratch::Scratch::new(&format!("wefton-rt2b-{name}")).unwrap()
}

fn write_executable(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn filesystem(root: &Path) -> Arc<dyn wefton_state_ports::filesystem::FilesystemPort> {
    Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap())
}

struct StubProfile {
    request: BackendSpawnRequest,
    values: LinuxProfileValues,
}
fn stub_profile(request: &BackendSpawnRequest, executable_ref: &str) -> StubProfile {
    StubProfile {
        request: request.clone(),
        values: LinuxProfileValues {
            profile_revision_ref: "revision".into(),
            executable_ref: executable_ref.into(),
            argv_template: vec!["app-server".into()],
            cwd_alias: "/work".into(),
            state_ref: "policy:stateIdentity".into(),
            state_destination: "/var/lib/wefton-state".into(),
            state_home_env: "STATE_HOME".into(),
            sign_in: LinuxSignInSpec {
                destination: "/auth".into(),
                state_link: "/var/lib/wefton-state/auth.json".into(),
                link_target: "/auth/auth.json".into(),
                refresh_access: LinuxMountAccess::ReadOnly,
            },
            extra_read_refs: vec![],
            extra_write_refs: vec![],
            extra_enumeration_refs: vec![],
            env_fixes: Default::default(),
            additional_env_fixes: Default::default(),
            transport_settings_ref: "settings".into(),
            guest_path: crate::linux_exec::CODEX_GUEST_PATH.into(),
        },
    }
}
impl LinuxLaunchLease for StubProfile {
    fn revalidate(&self, current: &BackendSpawnRequest) -> Result<(), PlatformError> {
        if crate::runtime_owner_common::matches(&self.request, current) {
            Ok(())
        } else {
            Err(crate::runtime_owner_common::error(
                current,
                PlatformErrorClass::Conflict,
                "linux_profile_binding_changed",
            ))
        }
    }
}
impl AdmittedLinuxProfile for StubProfile {
    fn values(&self) -> &LinuxProfileValues {
        &self.values
    }
}

fn bind_sources_match(left: &LinuxBind, right: &LinuxBind) -> bool {
    use std::os::unix::fs::MetadataExt;
    if left.source == right.source {
        return true;
    }
    let is_fd = |p: &std::path::Path| {
        p.to_str().is_some_and(|s| {
            s.strip_prefix("/proc/self/fd/")
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        })
    };
    let (fd_source, plain_source, identity) = match (is_fd(&left.source), is_fd(&right.source)) {
        (true, false) => (&left.source, &right.source, &right.source_identity),
        (false, true) => (&right.source, &left.source, &left.source_identity),
        (true, true) => {
            if left.source_identity != right.source_identity {
                return false;
            }
            let (left_meta, right_meta) = match (
                std::fs::metadata(&left.source),
                std::fs::metadata(&right.source),
            ) {
                (Ok(left_meta), Ok(right_meta)) => (left_meta, right_meta),
                _ => return false,
            };
            return left_meta.dev() == right_meta.dev()
                && left_meta.ino() == right_meta.ino()
                && left_meta.len() == right_meta.len();
        }
        _ => return false,
    };
    if plain_source.as_path() != std::path::Path::new(identity) {
        return false;
    }
    let (fd_meta, plain_meta) = match (
        std::fs::metadata(fd_source),
        std::fs::metadata(plain_source),
    ) {
        (Ok(fd_meta), Ok(plain_meta)) => (fd_meta, plain_meta),
        _ => return false,
    };
    fd_meta.dev() == plain_meta.dev()
        && fd_meta.ino() == plain_meta.ino()
        && fd_meta.len() == plain_meta.len()
}

fn assert_values_equal(a: &LinuxExecutableValues, b: &LinuxExecutableValues) {
    assert_eq!(
        a.bubblewrap_host_executable, b.bubblewrap_host_executable,
        "bubblewrap host executable"
    );
    assert_eq!(
        a.runtime_guest_executable, b.runtime_guest_executable,
        "guest executable"
    );
    assert_eq!(
        a.runtime_executable_identity, b.runtime_executable_identity,
        "executable identity"
    );
    assert_eq!(
        a.installation_mounts.len(),
        b.installation_mounts.len(),
        "mount count"
    );
    for (left, right) in a
        .installation_mounts
        .iter()
        .zip(b.installation_mounts.iter())
    {
        assert_eq!(left.source_identity, right.source_identity);

        assert!(
            bind_sources_match(left, right),
            "bind sources do not name the same verified file: {} vs {} (identity {})",
            left.source.display(),
            right.source.display(),
            left.source_identity
        );
        assert_eq!(left.destination, right.destination);
        assert!(
            matches!(
                (&left.access, &right.access),
                (LinuxMountAccess::ReadOnly, LinuxMountAccess::ReadOnly)
                    | (LinuxMountAccess::ReadWrite, LinuxMountAccess::ReadWrite)
            ),
            "mount access"
        );
    }
}

#[test]
fn bind_source_fd_to_another_file_is_rejected() {
    use std::os::unix::io::AsRawFd;
    let root = stage("bind-fd-mismatch");
    let verified = root.join("codex");
    let other = root.join("other");
    write_executable(&verified, b"verified-bytes");
    write_executable(&other, b"different-bytes-with-another-size");
    let bind = |identity: &str, source: PathBuf| LinuxBind {
        source_identity: identity.into(),
        source,
        destination: PathBuf::from("/opt/wefton/codex"),
        access: LinuxMountAccess::ReadOnly,
    };
    let identity = verified.to_str().unwrap().to_string();
    let plain = bind(&identity, verified.clone());
    let held_verified = std::fs::File::open(&verified).unwrap();
    let verified_fd = bind(
        &identity,
        PathBuf::from(format!("/proc/self/fd/{}", held_verified.as_raw_fd())),
    );
    assert!(bind_sources_match(&verified_fd, &plain));

    let held_other = std::fs::File::open(&other).unwrap();
    let other_fd = bind(
        &identity,
        PathBuf::from(format!("/proc/self/fd/{}", held_other.as_raw_fd())),
    );
    assert!(!bind_sources_match(&other_fd, &plain));
    let dangling = bind(&identity, PathBuf::from("/proc/self/fd/999999"));
    assert!(!bind_sources_match(&dangling, &plain));
    drop(held_verified);
    drop(held_other);
}

#[test]
#[should_panic(expected = "do not name the same verified file")]
fn assert_values_equal_rejects_fd_to_another_file() {
    use std::os::unix::io::AsRawFd;
    let root = stage("bind-fd-values-mismatch");
    let verified = root.join("codex");
    let other = root.join("other");
    write_executable(&verified, b"verified-bytes");
    write_executable(&other, b"different-bytes-with-another-size");
    let identity = verified.to_str().unwrap().to_string();
    let values = |source: PathBuf| LinuxExecutableValues {
        bubblewrap_host_executable: PathBuf::from("/usr/bin/bwrap"),
        runtime_guest_executable: PathBuf::from("/opt/wefton/codex"),
        runtime_executable_identity: identity.clone(),
        installation_mounts: vec![LinuxBind {
            source_identity: identity.clone(),
            source,
            destination: PathBuf::from("/opt/wefton/codex"),
            access: LinuxMountAccess::ReadOnly,
        }],
    };
    let held_other = std::fs::File::open(&other).unwrap();
    let wrong_fd = values(PathBuf::from(format!(
        "/proc/self/fd/{}",
        held_other.as_raw_fd()
    )));
    let plain = values(verified.clone());
    assert_values_equal(&wrong_fd, &plain);
    drop(held_other);
}

fn fake_row(
    runtime_id: &str,
    mode: &str,
    template: &str,
    guest: &str,
    binary_hash: &str,
    companions: Vec<RuntimeCompanion>,
) -> RuntimeExecutableRow {
    RuntimeExecutableRow {
        runtime_id: runtime_id.into(),
        mode: mode.into(),
        executable_template: template.into(),
        runtime_version: "9.9.9-fake".into(),
        binary_hash: binary_hash.into(),
        schema_hash: "fake-schema".into(),
        nested_gate_helpers: Vec::new(),
        guest_executable_path: PathBuf::from(guest),
        companions,
    }
}

fn fake_identity(row: &RuntimeExecutableRow) -> RuntimeExecutableIdentity {
    RuntimeExecutableIdentity {
        runtime_version: row.runtime_version.clone(),
        binary_hash: row.binary_hash.clone(),
        schema_hash: row.schema_hash.clone(),
        nested_gate_helpers: row.nested_gate_helpers.clone(),
    }
}

#[track_caller]
fn refused(
    result: Result<Box<dyn VerifiedLinuxExecutable>, PlatformError>,
    what: &str,
) -> PlatformError {
    match result {
        Ok(_) => panic!("{what} was admitted"),
        Err(error) => error,
    }
}

fn codex_executable_golden() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../tests/it/goldens/rt2d2_executable_values.json"
    ))
    .expect("Codex executable golden parses")
}

fn mount_source_for_golden(
    mount: &wefton_execution_ports::linux_launch_inputs::LinuxBind,
) -> String {
    let source = mount.source.to_str().unwrap();
    let rest = source.strip_prefix("/proc/self/fd/").unwrap_or("");
    if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
        return mount.source_identity.clone();
    }
    source.to_string()
}

fn mount_json(
    mount: &wefton_execution_ports::linux_launch_inputs::LinuxBind,
    stage_root: &str,
) -> serde_json::Value {
    serde_json::json!({
        "source": mount_source_for_golden(mount).replace(stage_root, "<STAGE>"),
        "source_identity": mount.source_identity.replace(stage_root, "<STAGE>"),
        "destination": mount.destination.to_string_lossy(),
        "access": if matches!(mount.access, LinuxMountAccess::ReadOnly) { "read-only" } else { "read-write" },
    })
}

fn assert_bind_sources(
    values: &wefton_execution_ports::linux_launch_inputs::LinuxExecutableValues,
    retained: bool,
) {
    use std::os::unix::fs::MetadataExt;
    for mount in &values.installation_mounts {
        let source = mount.source.to_str().unwrap();
        let is_fd = source.starts_with("/proc/self/fd/")
            && source["/proc/self/fd/".len()..]
                .bytes()
                .all(|b| b.is_ascii_digit())
            && !source["/proc/self/fd/".len()..].is_empty();
        assert_eq!(
            is_fd, retained,
            "bind source fd-ness follows the wrapper: {source} (identity {})",
            mount.source_identity
        );
        if retained {
            let (fd_meta, plain_meta) = match (
                std::fs::metadata(&mount.source),
                std::fs::metadata(&mount.source_identity),
            ) {
                (Ok(fd_meta), Ok(plain_meta)) => (fd_meta, plain_meta),
                _ => panic!(
                    "fd bind source must stat while live: {} (identity {})",
                    source, mount.source_identity
                ),
            };
            assert_eq!(fd_meta.dev(), plain_meta.dev());
            assert_eq!(fd_meta.ino(), plain_meta.ino());
            assert_eq!(fd_meta.len(), plain_meta.len());
        } else {
            assert_eq!(source, mount.source_identity);
        }
    }
}

fn admitted_json(values: &LinuxExecutableValues, stage_root: &str) -> serde_json::Value {
    serde_json::json!({
        "bubblewrap_host_executable": values.bubblewrap_host_executable.to_str().unwrap().replace(stage_root, "<STAGE>"),
        "runtime_guest_executable": values.runtime_guest_executable.to_string_lossy(),
        "runtime_executable_identity": values.runtime_executable_identity.replace(stage_root, "<STAGE>"),
        "installation_mounts": values.installation_mounts.iter().map(|mount| mount_json(mount, stage_root)).collect::<Vec<_>>(),
    })
}

fn golden_refusal(golden: &serde_json::Value, case: &str) -> (String, String) {
    let entry = golden["refusals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["case"] == case)
        .unwrap_or_else(|| panic!("golden holds refusal case {case}"));
    (
        entry["reason"].as_str().unwrap().to_string(),
        entry["class"].as_str().unwrap().to_string(),
    )
}

fn check_refusal(golden: &serde_json::Value, case: &str, error: &PlatformError) {
    let (reason, class) = golden_refusal(golden, case);
    assert_eq!(error.reason_code, reason, "bite: {case} reason");
    assert_eq!(format!("{:?}", error.class), class, "bite: {case} class");
}

#[test]
fn codex_executable_row_byte_equal() {
    // The fingerprint overrides are process-wide and cleared only on the
    // happy path, so a panic would leak them into concurrent digest checks.
    if !crate::self_executable::tests::alone(module_path!(), "codex_executable_row_byte_equal") {
        return;
    }
    let golden = codex_executable_golden();
    let row = codex_executable_row();
    let parsed = row_from_catalog_profile(&codex_profile_json(), &codex_executable_identity())
        .expect("codex row parses");
    assert_eq!(parsed, row, "catalog row equals the pinned codex literals");
    assert_eq!(row.executable_template, "install:codex");
    assert_eq!(row.guest_executable_path, Path::new("/opt/wefton/codex"));
    assert_eq!(row.companions.len(), 3);

    let root = stage("byte-equal");
    let fs = filesystem(&root);
    let executable = root.join("bin").join("codex");
    write_executable(&executable, b"unreviewed-bytes");
    let profiles = RuntimeProfileOwner::new(
        "profile-fixture".into(),
        "argv-fixture".into(),
        "settings".into(),
        "openai.codex".into(),
        "app-server".into(),
        Arc::new(Catalog),
    )
    .unwrap();
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let generic_owner = RuntimeExecutableOwner::new(
        fs,
        wrapper,
        row_from_catalog_profile(&codex_profile_json(), &codex_executable_identity()).unwrap(),
    )
    .unwrap();

    let mut request = spawn_request();
    apply_row(&mut request, &row, &executable);
    let profile = profiles.acquire_profile(&request).unwrap();
    check_refusal(
        &golden,
        "unreviewed-binary",
        &refused(
            generic_owner.acquire_executable(&request, profile.as_ref()),
            "unreviewed binary",
        ),
    );

    let mut missing = request.clone();
    missing.version.canonical_executable_identity =
        root.join("missing").to_str().unwrap().to_string();
    let profile = profiles.acquire_profile(&missing).unwrap();
    check_refusal(
        &golden,
        "missing-binary",
        &refused(
            generic_owner.acquire_executable(&missing, profile.as_ref()),
            "missing binary",
        ),
    );

    let mut expired = request.clone();
    expired.policy.version_evidence.as_mut().unwrap().expires_at =
        std::time::SystemTime::UNIX_EPOCH;
    let profile = profiles.acquire_profile(&expired).unwrap();
    check_refusal(
        &golden,
        "expired-evidence",
        &refused(
            generic_owner.acquire_executable(&expired, profile.as_ref()),
            "expired evidence",
        ),
    );

    let mut wrong_mode = request.clone();
    wrong_mode.mode = "one-shot".into();
    let profile = stub_profile(&wrong_mode, "install:codex");
    check_refusal(
        &golden,
        "wrong-mode",
        &refused(
            generic_owner.acquire_executable(&wrong_mode, &profile),
            "wrong mode",
        ),
    );

    let stub = stub_profile(&request, "install:other");
    check_refusal(
        &golden,
        "wrong-executable-template",
        &refused(
            generic_owner.acquire_executable(&request, &stub),
            "wrong executable template",
        ),
    );

    let mut no_time = request.clone();
    no_time.deadline.remaining_ms = 0;
    let stub = stub_profile(&no_time, "install:codex");
    let error = refused(
        generic_owner.acquire_executable(&no_time, &stub),
        "expired deadline",
    );
    check_refusal(&golden, "expired-deadline", &error);
    assert_eq!(error.class, PlatformErrorClass::Deadline);
    drop(root);

    let root = stage("byte-equal-success");
    let fs = filesystem(&root);
    let reviewed = wefton_transports::session_rpc::reviewed_codex_identity();
    let package = root.join("pkg");
    let executable = package.join("bin").join("codex");
    write_executable(&executable, b"stand-in-codex-bytes");
    let helper = package.join("bin").join("codex-code-mode-host");
    write_executable(&helper, b"stand-in-helper-bytes");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("codex-package.json"), "{}").unwrap();
    let bundled_bwrap = package.join("codex-resources").join("bwrap");
    write_executable(&bundled_bwrap, b"stand-in-bwrap-bytes");
    let bundled_rg = package.join("codex-path").join("rg");
    write_executable(&bundled_rg, b"stand-in-rg-bytes");
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    for (path, digest) in [
        (&executable, reviewed.binary_hash),
        (&helper, reviewed.linux_code_mode_host_hash),
        (&bundled_bwrap, reviewed.linux_bwrap_hash),
        (&bundled_rg, reviewed.linux_rg_hash),
    ] {
        crate::runtime_executable::test_override_fingerprint(path, digest);
    }
    let row = codex_executable_row();
    let mut request = spawn_request();
    apply_row(&mut request, &row, &executable);
    let stage_root = root.to_str().unwrap().to_string();
    let profile = profiles.acquire_profile(&request).unwrap();
    let generic_retained = RuntimeExecutableOwner::new(fs.clone(), wrapper, row.clone()).unwrap();
    let generic_full = generic_retained
        .acquire_executable(&request, profile.as_ref())
        .expect("generic admits staged install");
    assert_eq!(
        admitted_json(generic_full.values(), &stage_root),
        golden["retained"],
        "bite: generic retained output differs from the BASE golden"
    );
    assert_eq!(
        generic_full.values().runtime_guest_executable,
        Path::new("/opt/wefton/codex")
    );
    assert_eq!(generic_full.values().installation_mounts.len(), 4);
    assert_eq!(
        generic_full.values().installation_mounts[1].destination,
        Path::new("/opt/wefton/codex-code-mode-host")
    );
    assert_eq!(
        generic_full.values().installation_mounts[2].destination,
        Path::new("/opt/wefton/codex-resources/bwrap")
    );
    assert_eq!(
        generic_full.values().installation_mounts[3].destination,
        Path::new("/opt/wefton/codex-path/rg")
    );

    assert_bind_sources(generic_full.values(), true);
    assert_eq!(
        generic_full.inherited_fds().len(),
        generic_full.values().installation_mounts.len()
    );
    assert!(generic_full.nested_sandbox_off_allowed());
    assert!(generic_full.revalidate(&request).is_ok());
    crate::runtime_executable::test_clear_fingerprint_overrides();
}

#[test]
fn runtime_executable_codex_digest_still_pinned() {
    let root = stage("digest-pinned");
    let fs = filesystem(&root);
    let row = codex_executable_row();
    let executable = root.join("bin").join("codex");
    write_executable(&executable, b"reviewed-bytes-v1");
    let mut request = spawn_request();
    apply_row(&mut request, &row, &executable);
    write_executable(&executable, b"reviewed-bytes-v1-tampered");
    let stub = stub_profile(&request, "install:codex");
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let generic_owner = RuntimeExecutableOwner::new(fs, wrapper, row).unwrap();
    let generic = refused(
        generic_owner.acquire_executable(&request, &stub),
        "tampered binary",
    );
    assert_eq!(generic.reason_code, "linux_executable_digest_unconfirmed");
}

#[test]
fn generic_nested_gates_require_verified_companions() {
    let root = stage("nested-gates");
    let fs = filesystem(&root);
    let executable = root.join("bin").join("testlab");
    let exe_bytes = b"gate-executable-bytes";
    let helper_bytes = b"gate-helper-bytes";
    write_executable(&executable, exe_bytes);
    write_executable(&executable.with_file_name("sidecar"), helper_bytes);
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let mut row = fake_row(
        "testlab.gates",
        "app-server",
        "install:testlab",
        "/opt/wefton/testlab",
        &sha256_hex(exe_bytes),
        vec![RuntimeCompanion {
            name: "sidecar".into(),
            rel: CompanionRel::Sibling,
            hash: sha256_hex(helper_bytes),
        }],
    );
    row.nested_gate_helpers = vec!["sidecar".into()];
    let mut request = spawn_request();
    apply_row(&mut request, &row, &executable);
    let stub = stub_profile(&request, "install:testlab");
    let owner = RuntimeExecutableOwner::new(fs.clone(), wrapper.clone(), row.clone()).unwrap();
    let admitted = owner
        .acquire_executable(&request, &stub)
        .expect("generic admits staged row");
    assert_bind_sources(admitted.values(), true);
    assert!(admitted.nested_sandbox_off_allowed());
    let mut extra = row.clone();
    extra.nested_gate_helpers.push("unverified-extra".into());
    let denying = RuntimeExecutableOwner::new(fs, wrapper, extra)
        .unwrap()
        .acquire_executable(&request, &stub)
        .expect("gates do not affect admission");
    assert!(!denying.nested_sandbox_off_allowed());
}

#[test]
fn pi_mounts_the_verified_release_folder_and_pins_the_binary() {
    let root = stage("pi-folder");
    let fs = filesystem(&root);
    // A fetched install in the data dir, receipt included.
    let data = root.join("data");
    let install = data
        .join("runtimes")
        .join("fetched")
        .join("pi.pi")
        .join(format!(
            "9.9.9-fake-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    let folder = install.join("pi");
    let executable = folder.join("pi");
    let exe_bytes = b"fake-pi-bytes";
    write_executable(&executable, exe_bytes);
    std::fs::write(folder.join("package.json"), b"{}").unwrap();
    std::fs::create_dir_all(folder.join("theme")).unwrap();
    let budget = std::time::Duration::from_secs(60);
    let digest = wefton_host_state::release_tree::release_tree_digest(&install, budget).unwrap();
    std::fs::write(
        install.join("fetch-receipt.json"),
        serde_json::json!({
            "runtime_id": "pi.pi",
            "version": "9.9.9-fake",
            "sri": "sha512-test",
            "executable": "pi/pi",
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "payload_sha256": digest,
        })
        .to_string(),
    )
    .unwrap();
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let row = fake_row(
        "pi.pi",
        "one-shot",
        "install:pi",
        "/opt/wefton/pi/pi",
        &sha256_hex(exe_bytes),
        vec![],
    );
    let mut request = spawn_request();
    request.scope.data_dir_identity = data.to_str().unwrap().to_owned();
    apply_row(&mut request, &row, &executable);
    let stub = stub_profile(&request, "install:pi");
    let owner = RuntimeExecutableOwner::new(fs, wrapper, row).unwrap();
    let admitted = owner
        .acquire_executable(&request, &stub)
        .expect("pi admits the verified release");
    // The release folder first (read-only, so pi finds its theme, native
    // and asset files where it expects them), then the verified binary
    // over it (held open, so the bytes cannot be swapped after the check).
    let mounts = &admitted.values().installation_mounts;
    assert_eq!(mounts.len(), 2);
    assert_eq!(mounts[0].destination, PathBuf::from("/opt/wefton/pi"));
    assert_eq!(mounts[0].source, folder);
    assert!(matches!(mounts[0].access, LinuxMountAccess::ReadOnly));
    assert_eq!(mounts[1].destination, PathBuf::from("/opt/wefton/pi/pi"));
    assert!(matches!(mounts[1].access, LinuxMountAccess::ReadOnly));
    assert!(admitted.revalidate(&request).is_ok());
    // From the private verified copy, which holds the program and its named
    // helpers alone, the sandbox still sees the whole release.
    let copy = data.join("runtimes/snapshots/0123/pi/pi");
    write_executable(&copy, exe_bytes);
    std::fs::set_permissions(&copy, std::os::unix::fs::PermissionsExt::from_mode(0o500)).unwrap();
    let mut from_copy = request.clone();
    apply_row(&mut from_copy, owner.row(), &copy);
    let copied = owner
        .acquire_executable(&from_copy, &stub_profile(&from_copy, "install:pi"))
        .expect("pi runs from its verified copy");
    let mounts = &copied.values().installation_mounts;
    assert_eq!(mounts[0].source, folder);
    assert_eq!(mounts[1].destination, PathBuf::from("/opt/wefton/pi/pi"));
    assert!(copied.revalidate(&from_copy).is_ok());
    // A changed folder refuses when checked again at launch.
    std::fs::write(folder.join("evil.sh"), b"nope").unwrap();
    let error = admitted.revalidate(&request).unwrap_err();
    assert_eq!(error.reason_code, "pi_folder_install_changed");
}

#[test]
fn pi_mounts_a_signed_fetch_install_with_its_suffix_dir() {
    let root = stage("pi-signed-suffix");
    let fs = filesystem(&root);
    // A signed fetch places the install under the version dir with the
    // archive's 12-hex prefix after '~', receipt inside that folder.
    let data = root.join("data");
    let install = data
        .join("runtimes")
        .join("fetched")
        .join("pi.pi")
        .join(format!(
            "9.9.9-fake-{}-{}~0123456789ab",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    let folder = install.join("pi");
    let executable = folder.join("pi");
    let exe_bytes = b"fake-pi-bytes";
    write_executable(&executable, exe_bytes);
    std::fs::write(folder.join("package.json"), b"{}").unwrap();
    std::fs::create_dir_all(folder.join("theme")).unwrap();
    let budget = std::time::Duration::from_secs(60);
    let digest = wefton_host_state::release_tree::release_tree_digest(&install, budget).unwrap();
    std::fs::write(
        install.join("fetch-receipt.json"),
        serde_json::json!({
            "runtime_id": "pi.pi",
            "version": "9.9.9-fake",
            "sri": "sha512-test",
            "executable": "pi/pi",
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "payload_sha256": digest,
        })
        .to_string(),
    )
    .unwrap();
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let row = fake_row(
        "pi.pi",
        "one-shot",
        "install:pi",
        "/opt/wefton/pi/pi",
        &sha256_hex(exe_bytes),
        vec![],
    );
    let mut request = spawn_request();
    request.scope.data_dir_identity = data.to_str().unwrap().to_owned();
    apply_row(&mut request, &row, &executable);
    let stub = stub_profile(&request, "install:pi");
    let owner = RuntimeExecutableOwner::new(fs, wrapper, row).unwrap();
    let admitted = owner
        .acquire_executable(&request, &stub)
        .expect("pi admits the signed suffixed install");
    let mounts = &admitted.values().installation_mounts;
    assert_eq!(mounts.len(), 2);
    assert_eq!(mounts[0].source, folder);
    assert!(matches!(mounts[0].access, LinuxMountAccess::ReadOnly));
    assert!(admitted.revalidate(&request).is_ok());
}

#[test]
fn pi_refuses_a_folder_without_a_fetch_receipt() {
    let root = stage("pi-no-receipt");
    let fs = filesystem(&root);
    // A lone binary outside any fetched install: the parent folder of a
    // given path never mounts on its word.
    let data = root.join("data");
    let elsewhere = root.join("elsewhere");
    let executable = elsewhere.join("pi");
    let exe_bytes = b"fake-pi-bytes";
    write_executable(&executable, exe_bytes);
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let row = fake_row(
        "pi.pi",
        "one-shot",
        "install:pi",
        "/opt/wefton/pi/pi",
        &sha256_hex(exe_bytes),
        vec![],
    );
    let mut request = spawn_request();
    request.scope.data_dir_identity = data.to_str().unwrap().to_owned();
    apply_row(&mut request, &row, &executable);
    let stub = stub_profile(&request, "install:pi");
    let owner = RuntimeExecutableOwner::new(fs, wrapper, row).unwrap();
    let error = owner
        .acquire_executable(&request, &stub)
        .err()
        .expect("no receipt, no mount");
    assert_eq!(error.reason_code, "pi_folder_no_receipt");
}

#[test]
fn pi_mounts_an_exact_copy_at_another_path() {
    let root = stage("pi-copy");
    let fs = filesystem(&root);
    let data = root.join("data");
    let install = data
        .join("runtimes")
        .join("fetched")
        .join("pi.pi")
        .join(format!(
            "9.9.9-fake-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    let folder = install.join("pi");
    let exe_bytes = b"fake-pi-bytes";
    write_executable(&folder.join("pi"), exe_bytes);
    std::fs::write(folder.join("package.json"), b"{}").unwrap();
    let budget = std::time::Duration::from_secs(60);
    let digest = wefton_host_state::release_tree::release_tree_digest(&install, budget).unwrap();
    std::fs::write(
        install.join("fetch-receipt.json"),
        serde_json::json!({
            "runtime_id": "pi.pi",
            "version": "9.9.9-fake",
            "sri": "sha512-test",
            "executable": "pi/pi",
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "payload_sha256": digest,
        })
        .to_string(),
    )
    .unwrap();
    // The same files at another path, admitted binary inside.
    let elsewhere = root.join("elsewhere");
    write_executable(&elsewhere.join("pi"), exe_bytes);
    std::fs::write(elsewhere.join("package.json"), b"{}").unwrap();
    let executable = elsewhere.join("pi");
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let row = fake_row(
        "pi.pi",
        "one-shot",
        "install:pi",
        "/opt/wefton/pi/pi",
        &sha256_hex(exe_bytes),
        vec![],
    );
    let mut request = spawn_request();
    request.scope.data_dir_identity = data.to_str().unwrap().to_owned();
    apply_row(&mut request, &row, &executable);
    let stub = stub_profile(&request, "install:pi");
    let owner = RuntimeExecutableOwner::new(fs, wrapper, row).unwrap();
    let admitted = owner
        .acquire_executable(&request, &stub)
        .expect("an exact copy mounts");
    let mounts = &admitted.values().installation_mounts;
    assert_eq!(mounts[0].source, elsewhere);
    assert!(admitted.revalidate(&request).is_ok());
}

/// One fetched pi install for version 9.9.9-fake: `suffix` selects the
/// signed-fetch dir (`~<12-hex>`) or the legacy unsuffixed dir. The
/// marker tells two builds of the version apart. Returns the install
/// dir, the release folder and the executable.
fn stage_pi_install(
    data: &Path,
    suffix: Option<&str>,
    exe_bytes: &[u8],
    marker: &[u8],
) -> (PathBuf, PathBuf, PathBuf) {
    let base = format!(
        "9.9.9-fake-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let dir = match suffix {
        Some(suffix) => format!("{base}~{suffix}"),
        None => base,
    };
    let install = data
        .join("runtimes")
        .join("fetched")
        .join("pi.pi")
        .join(dir);
    let folder = install.join("pi");
    let executable = folder.join("pi");
    write_executable(&executable, exe_bytes);
    std::fs::write(folder.join("package.json"), b"{}").unwrap();
    std::fs::write(folder.join("build-marker.txt"), marker).unwrap();
    let budget = std::time::Duration::from_secs(60);
    let digest = wefton_host_state::release_tree::release_tree_digest(&install, budget).unwrap();
    std::fs::write(
        install.join("fetch-receipt.json"),
        serde_json::json!({
            "runtime_id": "pi.pi",
            "version": "9.9.9-fake",
            "sri": "sha512-test",
            "executable": "pi/pi",
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "payload_sha256": digest,
        })
        .to_string(),
    )
    .unwrap();
    (install, folder, executable)
}

#[test]
fn pi_mounts_the_install_the_admitted_program_came_from() {
    let root = stage("pi-two-builds");
    let fs = filesystem(&root);
    let data = root.join("data");
    let exe_bytes = b"fake-pi-bytes";
    // Two builds of one version, both with receipts; the admitted
    // program runs from the second (sorted-last), never the first.
    let (_first, _first_folder, _first_exe) =
        stage_pi_install(&data, Some("000000000000"), exe_bytes, b"build-one");
    let (_second, second_folder, second_exe) =
        stage_pi_install(&data, Some("ffffffffffff"), exe_bytes, b"build-two");
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let row = fake_row(
        "pi.pi",
        "one-shot",
        "install:pi",
        "/opt/wefton/pi/pi",
        &sha256_hex(exe_bytes),
        vec![],
    );
    let mut request = spawn_request();
    request.scope.data_dir_identity = data.to_str().unwrap().to_owned();
    apply_row(&mut request, &row, &second_exe);
    let stub = stub_profile(&request, "install:pi");
    let owner = RuntimeExecutableOwner::new(fs, wrapper, row).unwrap();
    let admitted = owner
        .acquire_executable(&request, &stub)
        .expect("the admitted program's own install mounts");
    let mounts = &admitted.values().installation_mounts;
    assert_eq!(mounts.len(), 2);
    assert_eq!(mounts[0].source, second_folder);
    assert!(matches!(mounts[0].access, LinuxMountAccess::ReadOnly));
    assert!(admitted.revalidate(&request).is_ok());
}

#[test]
fn pi_prefers_the_admitted_dir_over_the_unsuffixed_one() {
    let root = stage("pi-legacy-plus-signed");
    let fs = filesystem(&root);
    let data = root.join("data");
    let exe_bytes = b"fake-pi-bytes";
    // A legacy unsuffixed install beside a signed one: the admitted
    // program runs from the signed dir, so the signed dir mounts even
    // though the unsuffixed dir carries a receipt too.
    let (_legacy, _legacy_folder, _legacy_exe) =
        stage_pi_install(&data, None, exe_bytes, b"build-legacy");
    let (_signed, signed_folder, signed_exe) =
        stage_pi_install(&data, Some("0123456789ab"), exe_bytes, b"build-signed");
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let row = fake_row(
        "pi.pi",
        "one-shot",
        "install:pi",
        "/opt/wefton/pi/pi",
        &sha256_hex(exe_bytes),
        vec![],
    );
    let mut request = spawn_request();
    request.scope.data_dir_identity = data.to_str().unwrap().to_owned();
    apply_row(&mut request, &row, &signed_exe);
    let stub = stub_profile(&request, "install:pi");
    let owner = RuntimeExecutableOwner::new(fs, wrapper, row).unwrap();
    let admitted = owner
        .acquire_executable(&request, &stub)
        .expect("the admitted program's own install mounts");
    let mounts = &admitted.values().installation_mounts;
    assert_eq!(mounts[0].source, signed_folder);
    assert!(admitted.revalidate(&request).is_ok());
}

#[test]
fn pi_refuses_a_copy_when_two_installs_match() {
    let root = stage("pi-copy-ambiguous");
    let fs = filesystem(&root);
    let data = root.join("data");
    let exe_bytes = b"fake-pi-bytes";
    let (_first, _, _) = stage_pi_install(&data, Some("000000000000"), exe_bytes, b"build-one");
    let (_second, _, _) = stage_pi_install(&data, Some("ffffffffffff"), exe_bytes, b"build-two");
    // The program runs from its private verified copy: no fetched dir
    // holds it, and two installs match, so neither mounts.
    let copy = data.join("runtimes/snapshots/0123/pi/pi");
    write_executable(&copy, exe_bytes);
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let row = fake_row(
        "pi.pi",
        "one-shot",
        "install:pi",
        "/opt/wefton/pi/pi",
        &sha256_hex(exe_bytes),
        vec![],
    );
    let mut request = spawn_request();
    request.scope.data_dir_identity = data.to_str().unwrap().to_owned();
    apply_row(&mut request, &row, &copy);
    let stub = stub_profile(&request, "install:pi");
    let owner = RuntimeExecutableOwner::new(fs, wrapper, row).unwrap();
    let error = owner
        .acquire_executable(&request, &stub)
        .err()
        .expect("an ambiguous copy refuses");
    assert_eq!(error.reason_code, "pi_folder_ambiguous");
}

#[test]
fn runtime_executable_companion_hash_mismatch_refused() {
    let root = stage("companion-hash");
    let fs = filesystem(&root);
    let executable = root.join("bin").join("testlab");
    let exe_bytes = b"fake-executable-bytes";
    let helper_bytes = b"fake-helper-bytes";
    let bundle_bytes = b"fake-bundle-bytes";
    write_executable(&executable, exe_bytes);
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let row = fake_row(
        "testlab.comp",
        "test-mode",
        "install:testlab",
        "/opt/wefton/testlab",
        &sha256_hex(exe_bytes),
        vec![
            RuntimeCompanion {
                name: "helper".into(),
                rel: CompanionRel::Sibling,
                hash: sha256_hex(helper_bytes),
            },
            RuntimeCompanion {
                name: "pkg/bwrap".into(),
                rel: CompanionRel::NpmBundle,
                hash: sha256_hex(bundle_bytes),
            },
        ],
    );
    let npm_root = root.join("npm-pkg");
    let npm_exe = npm_root.join("bin").join("testlab");
    std::fs::create_dir_all(&npm_root).unwrap();
    std::fs::write(npm_root.join("codex-package.json"), "{}").unwrap();
    write_executable(&npm_exe, exe_bytes);
    write_executable(&npm_root.join("pkg").join("bwrap"), bundle_bytes);
    write_executable(&npm_exe.with_file_name("helper"), helper_bytes);
    let owner = RuntimeExecutableOwner::new(fs.clone(), wrapper, row.clone()).unwrap();
    let mut request = spawn_request();
    apply_row(&mut request, &row, &npm_exe);
    let stub = stub_profile(&request, "install:testlab");
    let admitted = owner.acquire_executable(&request, &stub).unwrap();
    assert_eq!(admitted.values().installation_mounts.len(), 3);
    assert!(admitted.revalidate(&request).is_ok());

    std::fs::remove_file(npm_exe.with_file_name("helper")).unwrap();
    let failure = refused(owner.acquire_executable(&request, &stub), "missing sibling");
    assert_eq!(
        failure.reason_code,
        "linux_executable_companion_identity_unconfirmed"
    );
    assert_eq!(
        failure.message_args.get("field"),
        Some(&JsonValue::String("helper".into()))
    );

    write_executable(&npm_exe.with_file_name("helper"), b"tampered-helper");
    let failure = refused(
        owner.acquire_executable(&request, &stub),
        "tampered sibling",
    );
    assert_eq!(
        failure.reason_code,
        "linux_executable_companion_digest_unconfirmed"
    );
    assert_eq!(
        failure.message_args.get("field"),
        Some(&JsonValue::String("helper".into()))
    );

    write_executable(&npm_exe.with_file_name("helper"), helper_bytes);
    write_executable(&npm_root.join("pkg").join("bwrap"), b"tampered-bundle");
    let failure = refused(owner.acquire_executable(&request, &stub), "tampered bundle");
    assert_eq!(
        failure.reason_code,
        "linux_executable_companion_digest_unconfirmed"
    );
    assert_eq!(
        failure.message_args.get("field"),
        Some(&JsonValue::String("pkg/bwrap".into()))
    );
}

#[test]
fn runtime_executable_second_row() {
    let root = stage("second-row");
    let fs = filesystem(&root);
    let executable = root.join("bin").join("other");
    let sibling = root.join("bin").join("sidecar");
    let exe_bytes = b"other-executable-bytes";
    let sidecar_bytes = b"other-sidecar-bytes";
    write_executable(&executable, exe_bytes);
    write_executable(&sibling, sidecar_bytes);
    let wrapper = root.join("bwrap-host");
    write_executable(&wrapper, b"wrapper-bytes");
    let row = fake_row(
        "other.second",
        "one-shot",
        "install:other",
        "/opt/wefton/other",
        &sha256_hex(exe_bytes),
        vec![RuntimeCompanion {
            name: "sidecar".into(),
            rel: CompanionRel::Sibling,
            hash: sha256_hex(sidecar_bytes),
        }],
    );
    let from_json = row_from_catalog_profile(&fake_profile_json(&row), &fake_identity(&row))
        .expect("fake row parses");
    assert_eq!(from_json, row);
    let mut bad = fake_profile_json(&row);
    if let JsonValue::Object(ref mut map) = bad {
        map.insert(
            "guest_executable_path".into(),
            JsonValue::String("relative/path".into()),
        );
    }
    assert!(row_from_catalog_profile(&bad, &fake_identity(&row)).is_none());

    let from_struct =
        RuntimeExecutableOwner::new(fs.clone(), wrapper.clone(), row.clone()).unwrap();
    let from_catalog = RuntimeExecutableOwner::new(fs.clone(), wrapper, from_json).unwrap();
    let mut request = spawn_request();
    apply_row(&mut request, &row, &executable);
    let stub = stub_profile(&request, "install:other");
    let a = from_struct.acquire_executable(&request, &stub).unwrap();
    let b = from_catalog.acquire_executable(&request, &stub).unwrap();
    assert_values_equal(a.values(), b.values());
    let values = a.values();
    assert_eq!(
        values.runtime_guest_executable,
        Path::new("/opt/wefton/other")
    );
    assert_eq!(
        values.runtime_executable_identity,
        executable.to_str().unwrap()
    );
    assert_eq!(values.installation_mounts.len(), 2);
    assert_eq!(
        values.installation_mounts[0].destination,
        Path::new("/opt/wefton/other")
    );
    assert_eq!(
        values.installation_mounts[1].destination,
        Path::new("/opt/wefton/sidecar")
    );
    assert!(
        values
            .installation_mounts
            .iter()
            .all(|mount| matches!(mount.access, LinuxMountAccess::ReadOnly))
    );
    assert!(a.revalidate(&request).is_ok());
    let mut changed = request.clone();
    changed.work.attempt_id.push('x');
    assert_eq!(
        a.revalidate(&changed).unwrap_err().reason_code,
        "linux_executable_identity_unconfirmed"
    );
    assert!(a.host_file_exists(&executable).unwrap());
    let mut tampered = request.clone();
    tampered.version.canonical_executable_identity =
        root.join("missing").to_str().unwrap().to_string();
    let tampered_stub = stub_profile(&tampered, "install:other");
    assert_eq!(
        refused(
            from_struct.acquire_executable(&tampered, &tampered_stub),
            "missing binary",
        )
        .reason_code,
        "linux_executable_identity_unconfirmed"
    );
}

fn fake_profile_json(row: &RuntimeExecutableRow) -> JsonValue {
    let companions = row
        .companions
        .iter()
        .map(|companion| {
            JsonValue::Object(
                [
                    (
                        "name".to_string(),
                        JsonValue::String(companion.name.clone()),
                    ),
                    (
                        "rel".to_string(),
                        JsonValue::String(
                            match companion.rel {
                                CompanionRel::Sibling => "sibling",
                                CompanionRel::NpmBundle => "npm-bundle",
                            }
                            .into(),
                        ),
                    ),
                    (
                        "hash".to_string(),
                        JsonValue::String(companion.hash.clone()),
                    ),
                ]
                .into_iter()
                .collect(),
            )
        })
        .collect();
    JsonValue::Object(
        [
            (
                "runtime_id".to_string(),
                JsonValue::String(row.runtime_id.clone()),
            ),
            ("mode".to_string(), JsonValue::String(row.mode.clone())),
            (
                "executable_template".to_string(),
                JsonValue::String(row.executable_template.clone()),
            ),
            (
                "guest_executable_path".to_string(),
                JsonValue::String(row.guest_executable_path.to_str().unwrap().to_string()),
            ),
            ("companions".to_string(), JsonValue::Array(companions)),
        ]
        .into_iter()
        .collect(),
    )
}
