use super::RuntimeProfileOwner;
use crate::runtime_owner_common::RuntimeCatalog;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendLaunchResult, BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformError,
    PlatformErrorClass, PlatformScope,
};
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeLivenessRequest,
    TreeLivenessResult, WorkIdentity,
};
use wefton_execution_ports::linux_launch_inputs::{
    AdmittedLinuxProfile, AuthorizedLinuxValues, LinuxAdmission, LinuxAdmissionBinding,
    LinuxAuthorizationPort, LinuxControlAdmissions, LinuxExecutablePort, LinuxLaunchInputs,
    LinuxMountAccess, LinuxNativeControl, LinuxNetworkControl, LinuxProfilePort,
    LinuxResourceControl, RetainedStdio, StdioRetentionFailure, StdioRetentionPort,
    VerifiedLinuxExecutable,
};
use wefton_execution_ports::process::{
    ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest, SpawnOutcome,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};

struct StaticCatalog {
    rows: Vec<JsonValue>,
}
impl RuntimeCatalog for StaticCatalog {
    fn profiles(&self) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(self.rows.clone())
    }
}
fn convert(value: &serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(flag) => JsonValue::Bool(*flag),
        serde_json::Value::Number(number) => JsonValue::Number(
            number
                .as_i64()
                .map(JsonNumber::Signed)
                .or_else(|| number.as_u64().map(JsonNumber::Unsigned))
                .unwrap_or_else(|| JsonNumber::Float(number.as_f64().unwrap_or(f64::NAN))),
        ),
        serde_json::Value::String(text) => JsonValue::String(text.clone()),
        serde_json::Value::Array(items) => JsonValue::Array(items.iter().map(convert).collect()),
        serde_json::Value::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), convert(item)))
                .collect(),
        ),
    }
}
fn production_rows() -> Vec<JsonValue> {
    let asset: serde_json::Value = serde_json::from_str(include_str!(
        "../../../assets/runtimes/runtime_records.json"
    ))
    .expect("embedded runtime records parse");
    match convert(&asset) {
        JsonValue::Object(mut root) => match root.remove("profiles") {
            Some(JsonValue::Array(rows)) => rows,
            _ => panic!("embedded runtime records hold a profiles array"),
        },
        _ => panic!("embedded runtime records hold an object"),
    }
}
fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}
fn object(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}
fn array(items: Vec<JsonValue>) -> JsonValue {
    JsonValue::Array(items)
}
fn second_row() -> JsonValue {
    object(vec![
        ("runtime_id", s("second.test")),
        ("mode", s("one-shot")),
        ("executable_template", s("install:second")),
        (
            "argv_template",
            array(vec![s("--json"), s("--provider"), s("second")]),
        ),
        ("cwd_alias", object(vec![("kind", s("work"))])),
        ("state_dir_ref", s("policy:stateIdentity")),
        ("state_destination", s("/var/lib/second-state")),
        ("state_home_env", s("SECOND_HOME")),
        ("sign_in_access", s("designated-store")),
        (
            "sign_in",
            object(vec![
                ("destination", s("/second-auth")),
                ("state_link", s("/var/lib/second-state/token.json")),
                ("link_target", s("/second-auth/token.json")),
                ("access", s("read-only")),
            ]),
        ),
        ("extra_read_roots", array(vec![s("extra-read")])),
        ("extra_write_roots", array(vec![])),
        ("enumerate_paths", array(vec![])),
        (
            "env_fixes",
            object(vec![("SECOND_HOME", s("/var/lib/second-state"))]),
        ),
        ("wrapper_choice", s("direct")),
        ("nested_sandbox", s("disabled-for-run")),
        ("prompt_input_route", s("argv-prompt-template")),
        ("guest_path", s("/second/bin:/usr/bin:/bin")),
    ])
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: Some("project-fixture".to_string()),
    }
}
fn deadline(operation_id: &str) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: operation_id.to_string(),
        phase: "fixture".to_string(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}
fn work() -> WorkIdentity {
    WorkIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
        project_id: "project-fixture".to_string(),
        agent_id: "agent-fixture".to_string(),
        run_id: "run-fixture".to_string(),
        session_id: "session-fixture".to_string(),
        turn_id: None,
        attempt_id: "attempt-spawn-1".to_string(),
        request_message_ids: Vec::new(),
        task_ids: Vec::new(),
        runtime_id: "openai.codex".to_string(),
        mode: "app-server".to_string(),
        context_identity_ref: "context-fixture".to_string(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    }
}
fn version() -> LaunchVersionIdentity {
    LaunchVersionIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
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
    }
}
fn lease() -> InstallationLease {
    InstallationLease {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
        lease_id: "lease-fixture".to_string(),
        runtime_id: "openai.codex".to_string(),
        install_id: "install-fixture".to_string(),
        version_identity_ref: "version-ref-fixture".to_string(),
        purpose: LeasePurpose::RunUse,
        owner_identity: "owner-fixture".to_string(),
        owner_epoch: 1,
        fencing_revision: 1,
        expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
        operation_id: "op-lease-fixture".to_string(),
    }
}
fn policy() -> EffectivePolicy {
    EffectivePolicy {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
        actor_ref: "actor-fixture".to_string(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "worker".to_string(),
        work_access: "rw".to_string(),
        approved_root_identities: vec!["/repo".to_string()],
        reference_roots: Vec::new(),
        review_roots: Vec::new(),
        data_mounts: Vec::new(),
        git_metadata_roots: Vec::new(),
        git_metadata_authority: None,
        state_identity: "state-fixture".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "sign-in-fixture".to_string(),
        install_identity: "install-fixture".to_string(),
        env_name_allowlist: Vec::new(),
        secret_ref_names: Vec::new(),
        network: NetworkPolicy {
            mode: NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}
fn spawn_request(profile_ref: &str, argv_ref: &str) -> BackendSpawnRequest {
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
        work: work(),
        parent_tree: None,
        version: version(),
        lease: lease(),
        policy: policy(),
        profile_ref: profile_ref.to_string(),
        runtime_id: "openai.codex".to_string(),
        mode: "app-server".to_string(),
        argv_template_ref: argv_ref.to_string(),
        transient_input_ref: "input-fixture".to_string(),
        deadline: deadline("op-spawn-1"),
        cancel_ref: "cancel-fixture".to_string(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}
fn owner_refs() -> (String, String, String) {
    (
        "native-catalog:openai.codex:app-server".to_string(),
        "native-catalog:openai.codex:app-server:argv".to_string(),
        "native-catalog:openai.codex:app-server:settings".to_string(),
    )
}
fn binding_changed(error: &PlatformError) {
    assert_eq!(error.class, PlatformErrorClass::Conflict);
    assert_eq!(error.reason_code, "linux_profile_binding_changed");
}

#[derive(Default)]
struct UnreachedExecutable {
    calls: AtomicUsize,
}
impl LinuxExecutablePort for UnreachedExecutable {
    fn acquire_executable(
        &self,
        r: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
    ) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(crate::runtime_owner_common::error(
            r,
            PlatformErrorClass::Conflict,
            "test_executable_stage_reached",
        ))
    }
}

#[derive(Default)]
struct UnreachedAuthorization {
    calls: AtomicUsize,
}
impl LinuxAuthorizationPort for UnreachedAuthorization {
    fn acquire_authorized_values(
        &self,
        r: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
        _: &dyn VerifiedLinuxExecutable,
    ) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(crate::runtime_owner_common::error(
            r,
            PlatformErrorClass::Conflict,
            "test_authorization_stage_reached",
        ))
    }
}

#[derive(Default)]
struct UnreachedStdio;
impl StdioRetentionPort for UnreachedStdio {
    fn preflight(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
    fn retain(
        &self,
        _: &BackendSpawnRequest,
        _: ChildHandle,
    ) -> Result<RetainedStdio, StdioRetentionFailure> {
        unreachable!("profile refuses before stdio is retained")
    }
    fn take(
        &self,
        _: &BackendSpawnRequest,
        _: &ProcessTreeIdentity,
        _: &[String],
    ) -> Result<ChildHandle, PlatformError> {
        unreachable!("profile refuses before stdio is taken")
    }
    fn release(
        &self,
        _: &BackendSpawnRequest,
        _: &ProcessTreeIdentity,
    ) -> Result<(), PlatformError> {
        unreachable!("profile refuses before stdio is released")
    }
}

#[derive(Default)]
struct SpawnRecorder {
    spawned: AtomicBool,
}
#[rustfmt::skip]
impl ProcessPort for SpawnRecorder {
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, WeftonError> { unreachable!("profile refuses before any wait") }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> { unreachable!("profile refuses before any spawn") }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> { unreachable!("profile refuses before any spawn") }
    fn spawn_owned_scoped(&self, _: &ProcessSpawnRequest, _: &WorkIdentity, _: &str) -> SpawnOutcome {
        self.spawned.store(true, Ordering::SeqCst);
        panic!("production launch reached spawn: the keyless guest_path row was not refused");
    }
    fn check_fresh_identity(&self, _: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> { unreachable!("profile refuses before identity checks") }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<ProcessActivitySample, WeftonError> { unreachable!("profile refuses before sampling") }
    fn cancellation_requested(&self, _: &str) -> Result<bool, WeftonError> { Ok(false) }
    fn close_tree(&self, _: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> { unreachable!("profile refuses before any tree exists") }
}

fn test_admissions(request: &BackendSpawnRequest) -> LinuxControlAdmissions {
    fn record<T>(request: &BackendSpawnRequest, control: T) -> LinuxAdmission<T> {
        LinuxAdmission {
            binding: LinuxAdmissionBinding {
                scope: request.scope.clone(),
                request_id: request.request_id.clone(),
                attempt_id: request.work.attempt_id.clone(),
                policy_revision: request.policy.policy_revision,
                runtime_id: request.runtime_id.clone(),
                mode: request.mode.clone(),
                install_id: request.version.install_id.clone(),
            },
            admitted: true,
            control,
        }
    }
    LinuxControlAdmissions {
        mount: Some(record(request, Vec::new())),
        network: Some(record(request, LinuxNetworkControl::Isolated)),
        resource: Some(record(
            request,
            LinuxResourceControl {
                cgroup: std::path::PathBuf::new(),
            },
        )),
        native_control: Some(record(
            request,
            LinuxNativeControl {
                inherited_fds: Vec::new(),
            },
        )),
    }
}

fn codex_row_golden() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../tests/it/goldens/rt2d2_profile_values.json"
    ))
    .expect("Codex profile golden parses")
}

fn values_json(
    values: &wefton_execution_ports::linux_launch_inputs::LinuxProfileValues,
) -> serde_json::Value {
    serde_json::json!({
        "profile_revision_ref": values.profile_revision_ref,
        "executable_ref": values.executable_ref,
        "argv_template": values.argv_template,
        "cwd_alias": values.cwd_alias.to_string_lossy(),
        "state_ref": values.state_ref,
        "state_destination": values.state_destination.to_string_lossy(),
        "state_home_env": values.state_home_env,
        "sign_in": {
            "destination": values.sign_in.destination.to_string_lossy(),
            "state_link": values.sign_in.state_link.to_string_lossy(),
            "link_target": values.sign_in.link_target.to_string_lossy(),
            "refresh_access": if matches!(values.sign_in.refresh_access, LinuxMountAccess::ReadOnly) { "read-only" } else { "read-write" },
        },
        "extra_read_refs": values.extra_read_refs,
        "extra_write_refs": values.extra_write_refs,
        "extra_enumeration_refs": values.extra_enumeration_refs,
        "guest_path": values.guest_path,
        "env_fixes": values.env_fixes,
        "additional_env_fixes": values.additional_env_fixes,
        "transport_settings_ref": values.transport_settings_ref,
    })
}

#[test]
fn codex_row_byte_equal() {
    let catalog: Arc<dyn RuntimeCatalog> = Arc::new(StaticCatalog {
        rows: production_rows(),
    });
    let (profile_ref, argv_ref, settings_ref) = owner_refs();
    let generic = RuntimeProfileOwner::new(
        profile_ref.clone(),
        argv_ref.clone(),
        settings_ref.clone(),
        "openai.codex".to_string(),
        "app-server".to_string(),
        catalog,
    )
    .expect("production Codex row admits the generic owner");
    let request = spawn_request(&profile_ref, &argv_ref);
    let generic_admitted = generic
        .acquire_profile(&request)
        .expect("generic admits the fixture request");
    let generic_values = generic_admitted.values();

    assert_eq!(
        values_json(generic_values),
        codex_row_golden(),
        "bite: generic Codex-row output differs from the BASE golden"
    );
    assert_eq!(generic_values.executable_ref, "install:codex");
    assert_eq!(generic_values.state_home_env, "CODEX_HOME");
    assert!(matches!(
        generic_values.sign_in.refresh_access,
        LinuxMountAccess::ReadOnly
    ));

    generic_admitted
        .revalidate(&request)
        .expect("generic revalidation holds");
}

#[test]
fn runtime_profile_unknown_runtime_refused() {
    let catalog: Arc<dyn RuntimeCatalog> = Arc::new(StaticCatalog {
        rows: production_rows(),
    });
    let (profile_ref, argv_ref, settings_ref) = owner_refs();
    assert!(
        RuntimeProfileOwner::new(
            profile_ref,
            argv_ref,
            settings_ref,
            "unknown.runtime".to_string(),
            "app-server".to_string(),
            catalog,
        )
        .is_none()
    );
}

#[test]
fn runtime_profile_argv_ref_mismatch_refused() {
    let catalog: Arc<dyn RuntimeCatalog> = Arc::new(StaticCatalog {
        rows: production_rows(),
    });
    let (profile_ref, argv_ref, settings_ref) = owner_refs();
    let generic = RuntimeProfileOwner::new(
        profile_ref.clone(),
        argv_ref.clone(),
        settings_ref,
        "openai.codex".to_string(),
        "app-server".to_string(),
        catalog,
    )
    .expect("production Codex row admits the generic owner");
    let mut request = spawn_request(&profile_ref, &argv_ref);
    request.argv_template_ref = "native-catalog:openai.codex:app-server:wrong".to_string();
    let generic_error = generic
        .acquire_profile(&request)
        .err()
        .expect("generic refuses the wrong argv ref");
    binding_changed(&generic_error);
}

#[test]
fn generic_profile_second_row() {
    let mut rows = production_rows();
    rows.push(second_row());
    let catalog: Arc<dyn RuntimeCatalog> = Arc::new(StaticCatalog { rows });
    let owner = RuntimeProfileOwner::new(
        "profile:second".to_string(),
        "argv:second".to_string(),
        "settings:second".to_string(),
        "second.test".to_string(),
        "one-shot".to_string(),
        catalog,
    )
    .expect("second row needs no code changes");
    let mut request = spawn_request("profile:second", "argv:second");
    request.runtime_id = "second.test".to_string();
    request.mode = "one-shot".to_string();
    request.work.runtime_id = "second.test".to_string();
    request.work.mode = "one-shot".to_string();
    request.version.runtime_id = "second.test".to_string();
    request.version.mode = "one-shot".to_string();
    request.lease.runtime_id = "second.test".to_string();
    let admitted = owner
        .acquire_profile(&request)
        .expect("second row admits its request");
    let values = admitted.values();
    assert_eq!(values.executable_ref, "install:second");
    assert_eq!(values.argv_template, vec!["--json", "--provider", "second"]);
    assert_eq!(
        values.state_destination,
        std::path::PathBuf::from("/var/lib/second-state")
    );
    assert_eq!(values.state_home_env, "SECOND_HOME");
    assert_eq!(values.extra_read_refs, vec!["extra-read".to_string()]);
    assert_eq!(
        values.env_fixes.get("SECOND_HOME"),
        Some(&"/var/lib/second-state".to_string())
    );
    assert_eq!(
        values.sign_in.destination,
        std::path::PathBuf::from("/second-auth")
    );
    assert_eq!(values.guest_path, "/second/bin:/usr/bin:/bin");
    assert!(
        !values.guest_path.contains("codex"),
        "a non-Codex row never inherits the Codex PATH"
    );
}

#[test]
fn second_row_without_guest_path_refused_named() {
    for (case, guest_path) in [
        ("missing", None),
        ("empty", Some(JsonValue::String(String::new()))),
        (
            "non_string",
            Some(JsonValue::Array(vec![JsonValue::String(
                "/second/bin".to_string(),
            )])),
        ),
    ] {
        let mut rows = production_rows();
        let mut row = match second_row() {
            JsonValue::Object(map) => map,
            _ => panic!("second row is an object"),
        };
        match guest_path {
            Some(value) => {
                row.insert("guest_path".to_string(), value);
            }
            None => {
                row.remove("guest_path");
            }
        }
        rows.push(JsonValue::Object(row));
        let catalog: Arc<dyn RuntimeCatalog> = Arc::new(StaticCatalog { rows });
        let owner = RuntimeProfileOwner::new(
            "profile:second".to_string(),
            "argv:second".to_string(),
            "settings:second".to_string(),
            "second.test".to_string(),
            "one-shot".to_string(),
            catalog,
        )
        .expect("structural admission still binds; refusal surfaces at acquire");
        let mut request = spawn_request("profile:second", "argv:second");
        // A launch needs a data folder that exists: the request self-binds.
        let scratch = wefton_testkit::TempDir::new("profile-second-row");
        let data: &std::path::Path = scratch.as_ref();
        let bound: String = data.to_string_lossy().into_owned();
        request.scope.data_dir_identity = bound.clone();
        request.work.scope.data_dir_identity = bound.clone();
        request.version.scope.data_dir_identity = bound.clone();
        request.lease.scope.data_dir_identity = bound.clone();
        request.policy.scope.data_dir_identity = bound;
        request.runtime_id = "second.test".to_string();
        request.mode = "one-shot".to_string();
        request.work.runtime_id = "second.test".to_string();
        request.work.mode = "one-shot".to_string();
        request.version.runtime_id = "second.test".to_string();
        request.version.mode = "one-shot".to_string();
        request.lease.runtime_id = "second.test".to_string();

        let reached_executable = Arc::new(UnreachedExecutable::default());
        let executables: Arc<dyn LinuxExecutablePort> = reached_executable.clone();
        let reached_authorization = Arc::new(UnreachedAuthorization::default());
        let authorization: Arc<dyn LinuxAuthorizationPort> = reached_authorization.clone();
        let recorder = Arc::new(SpawnRecorder::default());
        let inputs = LinuxLaunchInputs {
            admissions: test_admissions(&request),
            profiles: Arc::new(owner),
            executables,
            authorization,
            stdio: Arc::new(UnreachedStdio),
        };
        let owned = std::sync::Mutex::<Vec<crate::linux_exec::OwnedLaunch>>::new(Vec::new());
        let links = crate::linux_exec::TreeLeaseLinks::default();
        match crate::linux_exec::launch_with_secret_env(
            &request,
            recorder.as_ref(),
            &inputs,
            &owned,
            &links,
            None,
            "work-fixture",
            None,
            false,
            None,
            #[cfg(target_os = "linux")]
            0,
            None,
            None,
            #[cfg(target_os = "linux")]
            crate::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
        ) {
            BackendLaunchResult::Refused(error) => {
                assert_eq!(error.class, PlatformErrorClass::Conflict, "{case}");
                assert_eq!(error.reason_code, "runtime_guest_path_missing", "{case}");
                assert!(
                    !error.reason_code.contains("codex"),
                    "refusal names the missing key, not a Codex value ({case})"
                );
            }
            other => panic!(
                "{case}: production launch must refuse the keyless row before launch, got {other:?}"
            ),
        }
        assert!(
            !recorder.spawned.load(Ordering::SeqCst),
            "{case}: no spawn ran for the keyless row"
        );
        assert_eq!(
            reached_executable.calls.load(Ordering::SeqCst),
            0,
            "{case}: executable hop never reached"
        );
        assert_eq!(
            reached_authorization.calls.load(Ordering::SeqCst),
            0,
            "{case}: authorization hop never reached"
        );
    }
}

#[test]
fn runtime_profile_malformed_row_refused() {
    let mut rows = production_rows();
    let broken = match rows.remove(0) {
        JsonValue::Object(mut row) => {
            row.remove("state_destination");
            JsonValue::Object(row)
        }
        _ => panic!("production holds a Codex object row"),
    };
    rows.push(broken);
    let catalog: Arc<dyn RuntimeCatalog> = Arc::new(StaticCatalog { rows });
    let (profile_ref, argv_ref, settings_ref) = owner_refs();
    assert!(
        RuntimeProfileOwner::new(
            profile_ref,
            argv_ref,
            settings_ref,
            "openai.codex".to_string(),
            "app-server".to_string(),
            catalog,
        )
        .is_none()
    );
}
