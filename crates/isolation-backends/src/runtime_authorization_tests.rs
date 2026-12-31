use crate::runtime_authorization::RuntimeAuthorizationOwner;
use crate::runtime_owner_common::RuntimeCatalog;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::*;
use wefton_execution_ports::transport::{LaunchScope, RuntimeWriteAccess};
use wefton_feature_ports::isolation::LaunchAuthorization;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_host_state::agent_codex::AgentCodexOwner;
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

type R<T> = Result<T, WeftonError>;
fn s(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}
fn row_object(pairs: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    )
}
fn codex_like_row(secret_env_from: Option<JsonValue>) -> JsonValue {
    row_object(&[
        ("runtime_id", s("openai.codex")),
        ("mode", s("app-server")),
        ("sign_in_access", s("designated-store")),
        (
            "sign_in",
            row_object(&[
                ("destination", s("/auth")),
                ("state_link", s("auth.json")),
                ("link_target", s("/auth/auth.json")),
                ("access", s("read-only")),
            ]),
        ),
        (
            "secret_env_from",
            secret_env_from.unwrap_or(JsonValue::Object(Default::default())),
        ),
    ])
}
fn second_row() -> JsonValue {
    row_object(&[
        ("runtime_id", s("example.second")),
        ("mode", s("one-shot")),
        ("sign_in_access", s("designated-store")),
        (
            "sign_in",
            row_object(&[
                ("destination", s("/signin")),
                ("state_link", s("token.json")),
                ("link_target", s("/signin/token.json")),
                ("access", s("read-write")),
            ]),
        ),
        (
            "secret_env_from",
            row_object(&[("DEMO_API_KEY", s("DEMO_API_KEY"))]),
        ),
    ])
}
fn none_row() -> JsonValue {
    row_object(&[
        ("runtime_id", s("example.second")),
        ("mode", s("one-shot")),
        ("sign_in_access", s("none")),
        (
            "secret_env_from",
            row_object(&[("DEMO_API_KEY", s("DEMO_API_KEY"))]),
        ),
    ])
}
fn whole_home_row() -> JsonValue {
    row_object(&[
        ("runtime_id", s("github.copilot")),
        ("mode", s("one-shot")),
        ("sign_in_access", s("designated-store")),
        (
            "sign_in",
            row_object(&[("destination", s("/auth")), ("access", s("read-write"))]),
        ),
        ("secret_env_from", row_object(&[])),
    ])
}
struct Catalog(Vec<JsonValue>);
impl RuntimeCatalog for Catalog {
    fn profiles(&self) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(self.0.clone())
    }
}
fn foundation_value(value: &serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(flag) => JsonValue::Bool(*flag),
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
        serde_json::Value::String(text) => JsonValue::String(text.clone()),
        serde_json::Value::Array(items) => {
            JsonValue::Array(items.iter().map(foundation_value).collect())
        }
        serde_json::Value::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), foundation_value(item)))
                .collect(),
        ),
    }
}
fn production_codex_row() -> JsonValue {
    let text = include_str!("../../../assets/runtimes/runtime_records.json");
    let parsed: serde_json::Value = serde_json::from_str(text).expect("production catalog parses");
    let profiles = parsed
        .get("profiles")
        .and_then(|profiles| profiles.as_array())
        .expect("production profiles present");
    let row = profiles
        .iter()
        .find(|row| {
            row.get("runtime_id").and_then(|id| id.as_str()) == Some("openai.codex")
                && row.get("mode").and_then(|mode| mode.as_str()) == Some("app-server")
        })
        .expect("production codex row present");
    assert_eq!(
        row.get("sign_in")
            .and_then(|sign_in| sign_in.get("state_link"))
            .and_then(|link| link.as_str()),
        Some("/var/lib/wefton-state/auth.json"),
        "byte-equal test reads the production row, not a fixture"
    );
    foundation_value(row)
}
fn production_muse_row() -> JsonValue {
    let text = include_str!("../../../assets/runtimes/runtime_records.json");
    let parsed: serde_json::Value = serde_json::from_str(text).expect("production catalog parses");
    let profiles = parsed
        .get("profiles")
        .and_then(|profiles| profiles.as_array())
        .expect("production profiles present");
    let row = profiles
        .iter()
        .find(|row| {
            row.get("runtime_id").and_then(|id| id.as_str()) == Some("meta.muse")
                && row.get("mode").and_then(|mode| mode.as_str()) == Some("one-shot")
        })
        .expect("production muse row present");
    foundation_value(row)
}

fn production_agy_row() -> JsonValue {
    let text = include_str!("../../../assets/runtimes/runtime_records.json");
    let parsed: serde_json::Value = serde_json::from_str(text).expect("production catalog parses");
    let profiles = parsed
        .get("profiles")
        .and_then(|profiles| profiles.as_array())
        .expect("production profiles present");
    let row = profiles
        .iter()
        .find(|row| {
            row.get("runtime_id").and_then(|id| id.as_str()) == Some("google.agy")
                && row.get("mode").and_then(|mode| mode.as_str()) == Some("one-shot")
        })
        .expect("production agy row present");
    foundation_value(row)
}

fn production_row(runtime_id: &str, mode: &str) -> JsonValue {
    let text = include_str!("../../../assets/runtimes/runtime_records.json");
    let parsed: serde_json::Value = serde_json::from_str(text).expect("production catalog parses");
    let profiles = parsed
        .get("profiles")
        .and_then(|profiles| profiles.as_array())
        .expect("production profiles present");
    let row = profiles
        .iter()
        .find(|row| {
            row.get("runtime_id").and_then(|id| id.as_str()) == Some(runtime_id)
                && row.get("mode").and_then(|mode| mode.as_str()) == Some(mode)
        })
        .expect("production row present");
    foundation_value(row)
}

fn production_unverified_row() -> JsonValue {
    let mut row = none_row();
    if let JsonValue::Object(fields) = &mut row {
        fields.insert(
            "runtime_id".into(),
            JsonValue::String("unverified.acp-test".into()),
        );
    }
    row
}

#[test]
fn lnx_d48_pi_child_env_has_config_dir_and_no_key() {
    let fixture = setup_with_plugin("wefton-rt2c-pi", "pi.pi", "one-shot", "pi.pi");
    assert!(
        fixture.request.policy.state_identity.ends_with("pi"),
        "pi state leaf: {}",
        fixture.request.policy.state_identity
    );
    let catalog = Arc::new(Catalog(vec![production_row("pi.pi", "one-shot")]));
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        catalog,
        "pi.pi".into(),
        "one-shot".into(),
    )
    .expect("production pi row selects one catalog row");
    let profile = FixtureProfile(profile_values("PI_CODING_AGENT_DIR"));
    let executable = FixtureExecutable(executable_values());
    let granted = owner
        .acquire_authorized_values(&fixture.request, &profile, &executable)
        .expect("pi admits without any vendor login");
    let environment = granted.values().runtime_environment.clone();
    // Every variable the turn sees, justified: the private config dir (pi
    // reads models.json and writes its auth/session files there), HOME
    // pointed at that same private dir (never the person's home), and the
    // three switches that keep pi offline, un-updated and silent.
    assert_eq!(
        environment.get("PI_CODING_AGENT_DIR").map(String::as_str),
        Some("/var/lib/wefton-state")
    );
    assert_eq!(
        environment.get("HOME").map(String::as_str),
        Some("/var/lib/wefton-state")
    );
    for (key, want) in [
        ("PI_OFFLINE", "1"),
        ("PI_SKIP_VERSION_CHECK", "1"),
        ("PI_TELEMETRY", "0"),
    ] {
        assert_eq!(
            environment.get(key).map(String::as_str),
            Some(want),
            "{key}"
        );
    }
    assert!(
        !environment
            .keys()
            // The names of git settings, such as `user.name`, are no secrets.
            .filter(|key| !key.starts_with("GIT_CONFIG_KEY_"))
            .any(|key| key.contains("KEY") || key.contains("TOKEN")),
        "no key rides the environment: {:?}",
        environment.keys().collect::<Vec<_>>()
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

struct EnvGuard<'a> {
    key: &'a str,
}

/// An env guard that restores the previous value, for variables that
/// may already be set in the test process (like `XDG_RUNTIME_DIR`).
struct RestoringEnvGuard {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}
impl Drop for RestoringEnvGuard {
    fn drop(&mut self) {
        // SAFETY: the guarded test set this exact variable itself while
        // holding ENV_LOCK.
        #[allow(unsafe_code)]
        unsafe {
            if let Some(value) = self.previous.take() {
                std::env::set_var(self.key, value);
            } else {
                std::env::remove_var(self.key);
            }
        }
    }
}
static ENV_LOCK: Mutex<()> = Mutex::new(());
impl Drop for EnvGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: the guarded test sets this exact variable itself and no
        #[allow(unsafe_code)]
        unsafe {
            std::env::remove_var(self.key);
        }
    }
}

#[test]
#[allow(unsafe_code)]
fn lnx_d47_muse_child_env_has_no_api_key() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "lnx_d47_muse_child_env_has_no_api_key",
    ) {
        return;
    }
    let _env_lock = ENV_LOCK.lock().unwrap();
    let _guard = EnvGuard {
        key: "META_API_KEY",
    };
    // SAFETY: no other test in this binary reads this variable.
    unsafe {
        std::env::set_var("META_API_KEY", "test-only-parent-key");
    }
    let fixture = setup("wefton-rt2c-muse", "meta.muse", "one-shot");
    let credential = fixture.root.join("logins").join("muse-auth.json");
    write_credential(&credential, "muse-login fixture");
    let mut request = fixture.request.clone();
    request.policy.sign_in_store_access_ref = credential.to_str().unwrap().into();
    let catalog = Arc::new(Catalog(vec![production_muse_row()]));
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        catalog,
        "meta.muse".into(),
        "one-shot".into(),
    )
    .expect("production muse row selects one catalog row");
    let profile = FixtureProfile(profile_values("HOME"));
    let executable = FixtureExecutable(executable_values());
    let granted = owner
        .acquire_authorized_values(&request, &profile, &executable)
        .expect("muse admits with subscription login");
    let environment = granted.values().runtime_environment.clone();
    assert!(
        !environment.contains_key("META_API_KEY"),
        "native muse child must not receive an API key"
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

fn bwrap_skip() -> bool {
    let require = std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1");
    let skip = |reason: String| -> bool {
        if require {
            panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but the muse child launch cannot run: {reason}");
        }
        eprintln!("SKIP lnx_d47_muse_child_launch: {reason}");
        true
    };
    if run_short("bwrap", &["--version"]).is_none_or(|status| !status.success()) {
        return skip("bwrap is not on PATH".into());
    }
    match run_short(
        "bwrap",
        &[
            "--die-with-parent",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "true",
        ],
    ) {
        Some(status) if status.success() => false,
        Some(status) => skip(format!("bwrap nesting probe exited: {status}")),
        None => skip("bwrap nesting probe did not run".into()),
    }
}

fn run_short(program: &str, args: &[&str]) -> Option<std::process::ExitStatus> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let start = std::time::Instant::now();
    let budget = std::time::Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {}
            Err(_) => break,
        }
        if start.elapsed() >= budget {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn resolve_bwrap() -> PathBuf {
    for candidate in ["/usr/bin/bwrap", "/bin/bwrap"] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return path;
        }
    }
    if let Some(dirs) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&dirs) {
            let path = dir.join("bwrap");
            if path.is_file() {
                return path;
            }
        }
    }
    panic!("bwrap is not installed: no /usr/bin/bwrap, /bin/bwrap or PATH bwrap");
}

#[test]
#[allow(unsafe_code)]
fn lnx_d47_muse_launched_child_env_has_no_api_key() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "lnx_d47_muse_launched_child_env_has_no_api_key",
    ) {
        return;
    }
    if bwrap_skip() {
        return;
    }
    let _env_lock = ENV_LOCK.lock().unwrap();
    let _guard = EnvGuard {
        key: "META_API_KEY",
    };
    // SAFETY: the lock above serializes every env-setting test in this
    unsafe {
        std::env::set_var("META_API_KEY", "test-only-parent-key");
    }
    let fixture = setup("wefton-rt2c-muse-child", "meta.muse", "one-shot");
    let credential = fixture.root.join("logins").join("muse-auth.json");
    write_credential(&credential, "muse-login fixture");
    let mut request = fixture.request.clone();
    request.policy.sign_in_store_access_ref = credential.to_str().unwrap().into();
    let catalog = Arc::new(Catalog(vec![production_muse_row()]));
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        catalog,
        "meta.muse".into(),
        "one-shot".into(),
    )
    .expect("production muse row selects one catalog row");
    let mut prof = profile_values("HOME");
    prof.argv_template = Vec::new();
    let profile = FixtureProfile(prof);
    let executable = FixtureExecutable(LinuxExecutableValues {
        bubblewrap_host_executable: resolve_bwrap(),
        runtime_guest_executable: "/work/env-dump".into(),
        runtime_executable_identity: "exe".into(),
        installation_mounts: Vec::new(),
    });
    let granted = owner
        .acquire_authorized_values(&request, &profile, &executable)
        .expect("muse admits with subscription login");
    let env = &granted.values().runtime_environment;
    assert_eq!(
        env.get("HOME").map(String::as_str),
        Some("/var/lib/wefton-state")
    );
    assert!(
        !env.contains_key("META_API_KEY"),
        "the launch must not carry an API key"
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}
#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".into(), user_identity: "user-fixture".into(), data_dir_identity: "data-fixture".into(), project_id: Some("project-fixture".into()) } }
#[rustfmt::skip]
fn deadline() -> PlatformDeadline { PlatformDeadline { operation_id: "op-spawn-1".into(), phase: "fixture".into(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed } }
#[rustfmt::skip]
fn work(runtime_id: &str, mode: &str) -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req-spawn-1".into(), scope: scope(), reason_code: "reason-spawn-1".into(), project_id: "project-fixture".into(), agent_id: "agent-fixture".into(), run_id: "run-fixture".into(), session_id: "session-fixture".into(), turn_id: None, attempt_id: "attempt-spawn-1".into(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: runtime_id.into(), mode: mode.into(), context_identity_ref: "context-fixture".into(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None } }
#[rustfmt::skip]
fn version(runtime_id: &str, mode: &str) -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req-spawn-1".into(), scope: scope(), reason_code: "reason-spawn-1".into(), runtime_id: runtime_id.into(), mode: mode.into(), install_id: "install-fixture".into(), selected_version: "0.0.0-fixture".into(), artifact_identity: "artifact-fixture".into(), canonical_executable_identity: "executable-fixture".into(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".into(), capability_record_ref: "capability-fixture".into(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".into(), integrity_evidence: IntegrityEvidence::NotPublished } }
#[rustfmt::skip]
fn lease(runtime_id: &str) -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req-spawn-1".into(), scope: scope(), reason_code: "reason-spawn-1".into(), lease_id: "lease-fixture".into(), runtime_id: runtime_id.into(), install_id: "install-fixture".into(), version_identity_ref: "version-ref-fixture".into(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".into(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".into() } }
#[rustfmt::skip]
fn policy(approved_root_identities: Vec<String>) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req-spawn-1".into(), scope: scope(), reason_code: "reason-spawn-1".into(), actor_ref: "actor-fixture".into(), authorization_revision: 1, policy_revision: 1, role: "worker".into(), work_access: "rw".into(), approved_root_identities, reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".into(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".into(), install_identity: "install-fixture".into(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None }, effective_limits: Default::default(), stop_intent_revision: 0 } }
#[rustfmt::skip]
fn spawn_request(approved_root_identities: Vec<String>, runtime_id: &str, mode: &str) -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req-spawn-1".into(), scope: scope(), reason_code: "reason-spawn-1".into(), work: work(runtime_id, mode), parent_tree: None, version: version(runtime_id, mode), lease: lease(runtime_id), policy: policy(approved_root_identities), profile_ref: "profile-fixture".into(), runtime_id: runtime_id.into(), mode: mode.into(), argv_template_ref: "argv-fixture".into(), transient_input_ref: "input-fixture".into(), deadline: deadline(), cancel_ref: "cancel-fixture".into() , account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }
struct Store(StoredRecord, StoredRecord);
impl StorePort for Store {
    fn get(&self, collection: &str, id: &str) -> R<Option<StoredRecord>> {
        let row = if collection == "projects" {
            &self.1
        } else {
            &self.0
        };
        Ok((id == row.id).then(|| row.clone()))
    }
    fn list(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool) -> R<Vec<StoredRecord>> {
        unreachable!()
    }
    fn insert(
        &self,
        _: &str,
        _: &wefton_state_ports::store::InsertRecord,
    ) -> R<wefton_state_ports::store::DurableCommit<StoredRecord>> {
        unreachable!()
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>,
    ) -> R<wefton_state_ports::store::DurableCommit<StoredRecord>> {
        unreachable!()
    }
    fn update_many(
        &self,
        _: &str,
        _: &[wefton_state_ports::store::VersionedPatch],
    ) -> R<wefton_state_ports::store::DurableCommit<Vec<StoredRecord>>> {
        unreachable!()
    }
    fn delete(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
    ) -> R<wefton_state_ports::store::DurableCommit<bool>> {
        unreachable!()
    }
    fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> R<Vec<String>> {
        unreachable!()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> R<wefton_state_ports::store::InsertRecord>,
    ) -> R<wefton_state_ports::store::DurableCommit<Vec<String>>> {
        unreachable!()
    }
    fn commit_audited(
        &self,
        _: &[wefton_state_ports::store::AuditedChange],
        _: &[wefton_state_ports::store::AuditObligation],
    ) -> R<wefton_state_ports::store::DurableCommit<()>> {
        unreachable!()
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::store::LockOptions,
    ) -> R<Box<dyn wefton_state_ports::store::AdvisoryLock>> {
        unreachable!()
    }
}
/// Takes the record of unknown names that an acquire removed.
struct NoAudit;
impl wefton_state_ports::audit::AuditPort for NoAudit {
    fn read_tail(
        &self,
        _: usize,
        _: &mut dyn FnMut(u64),
    ) -> R<Vec<wefton_state_ports::audit::AuditRecord>> {
        unreachable!()
    }
    fn read_since(
        &self,
        _: u64,
        _: &mut dyn FnMut(u64),
    ) -> R<Vec<wefton_state_ports::audit::AuditRecord>> {
        unreachable!()
    }
    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> R<wefton_state_ports::audit::AuditRecord> {
        use wefton_foundation::core_error::JsonValue::Null;
        Ok(wefton_state_ports::audit::AuditRecord {
            seq: 1,
            ts: std::time::SystemTime::UNIX_EPOCH,
            actor: String::new(),
            action: String::new(),
            scope: Null,
            correlation_id: Null,
            data: Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_state_ports::audit::sanitized_audit_event_value(event).clone(),
        })
    }
    fn verify(
        &self,
        _: &wefton_state_ports::audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> R<wefton_state_ports::audit::AuditVerification> {
        unreachable!()
    }
    fn archive(
        &self,
        _: &wefton_state_ports::audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> R<wefton_state_ports::audit::AuditArchiveResult> {
        unreachable!()
    }
}
struct State {
    store: Store,
    fs: wefton_host_state::fs_boundary::HostFilesystemAdapter,
}
impl StatePorts for State {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.store
    }
    fn project_store(&self, _: &str) -> R<&dyn wefton_state_ports::store::StorePort> {
        Ok(&self.store)
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.fs
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &NoAudit
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        unreachable!()
    }
}
pub(crate) struct Allow;
impl wefton_feature_ports::isolation::LaunchAuthorization for Allow {
    fn authorize(&self, p: &EffectivePolicy) -> R<PolicyDecisionResult> {
        Ok(PolicyDecisionResult {
            interface_revision: p.interface_revision.clone(),
            schema_version: p.schema_version,
            request_id: p.request_id.clone(),
            scope: p.scope.clone(),
            reason_code: p.reason_code.clone(),
            status: PolicyDecisionStatus::Authorized,
            effective_policy_revision: p.policy_revision,
        })
    }
    fn authorize_recovery(
        &self,
        _: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest,
    ) -> R<PolicyDecisionResult> {
        unreachable!()
    }
}
struct WrongRequest;
impl LaunchAuthorization for WrongRequest {
    fn authorize(&self, p: &EffectivePolicy) -> R<PolicyDecisionResult> {
        let mut decision = Allow.authorize(p)?;
        decision.request_id = "different-request".into();
        Ok(decision)
    }
    fn authorize_recovery(&self, _: &RecoveryPolicyRequest) -> R<PolicyDecisionResult> {
        unreachable!()
    }
}
struct Retained(WorkIdentity);
impl wefton_feature_ports::isolation::RetainedLaunchOwner for Retained {
    fn work(&self) -> &WorkIdentity {
        &self.0
    }
    fn lease_id(&self) -> &str {
        "lease"
    }
    fn verify(&self, _: &PlatformScope, _: &LaunchScope, _: &InstallationLease) -> R<()> {
        Ok(())
    }
}
struct Gate(Arc<AtomicBool>);
impl wefton_feature_ports::isolation::IsolationService for Gate {
    fn authorize_launch(&self, _: &BackendSpawnRequest) -> R<PolicyDecisionResult> {
        unreachable!()
    }
    fn authorize_launch_retained(
        &self,
        r: &BackendSpawnRequest,
        owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
    ) -> R<PolicyDecisionResult> {
        assert_eq!(owner.work(), &r.work);
        let mut decision = Allow.authorize(&r.policy)?;
        if !self.0.load(Ordering::SeqCst) {
            decision.status = PolicyDecisionStatus::Unconfirmed;
        }
        Ok(decision)
    }
    fn prepare_mount(
        &self,
        _: &wefton_feature_ports::isolation::MountPlan,
    ) -> R<wefton_feature_ports::isolation::MountPlan> {
        unreachable!()
    }
    fn credential_context(
        &self,
        _: &str,
    ) -> R<wefton_contracts::usage_records::UsageLaunchContext> {
        unreachable!()
    }
    fn egress_plan(&self, _: &str) -> R<wefton_feature_ports::isolation::EgressPlan> {
        unreachable!()
    }
    fn launch_context(&self, _: &str) -> R<wefton_contracts::usage_records::UsageLaunchContext> {
        unreachable!()
    }
}
struct FixtureProfile(LinuxProfileValues);
impl LinuxLaunchLease for FixtureProfile {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl AdmittedLinuxProfile for FixtureProfile {
    fn values(&self) -> &LinuxProfileValues {
        &self.0
    }
}
struct FixtureExecutable(LinuxExecutableValues);
impl LinuxLaunchLease for FixtureExecutable {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl VerifiedLinuxExecutable for FixtureExecutable {
    fn values(&self) -> &LinuxExecutableValues {
        &self.0
    }
}
/// A fixture executable that carries a binary identity, like a real
/// admission does: preparation runs for it (an identity-less fixture
/// skips preparation).
struct FixtureExecutableHash(LinuxExecutableValues, String);
impl LinuxLaunchLease for FixtureExecutableHash {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl VerifiedLinuxExecutable for FixtureExecutableHash {
    fn values(&self) -> &LinuxExecutableValues {
        &self.0
    }
    fn binary_hash(&self) -> Option<&str> {
        Some(&self.1)
    }
}
#[rustfmt::skip]
fn profile_values(state_home_env: &str) -> LinuxProfileValues { LinuxProfileValues { profile_revision_ref: "revision".into(), executable_ref: "install:codex".into(), argv_template: vec!["-c".into(), "cli_auth_credentials_store=file".into(), "app-server".into()], cwd_alias: "/work".into(), state_ref: "policy:stateIdentity".into(), state_destination: "/var/lib/wefton-state".into(), state_home_env: state_home_env.into(), sign_in: LinuxSignInSpec { destination: "/auth".into(), state_link: "/var/lib/wefton-state/auth.json".into(), link_target: "/auth/auth.json".into(), refresh_access: LinuxMountAccess::ReadOnly }, extra_read_refs: vec![], extra_write_refs: vec![], extra_enumeration_refs: vec![], env_fixes: [("CODEX_HOME".into(), "/var/lib/wefton-state".into())].into_iter().collect(), additional_env_fixes: Default::default(), transport_settings_ref: "settings".into(), guest_path: crate::linux_exec::CODEX_GUEST_PATH.into() } }
#[rustfmt::skip]
fn executable_values() -> LinuxExecutableValues { LinuxExecutableValues { bubblewrap_host_executable: "/bin/bwrap".into(), runtime_guest_executable: "/opt/wefton/codex".into(), runtime_executable_identity: "exe".into(), installation_mounts: vec![] } }
pub(crate) struct Fixture {
    pub(crate) root: PathBuf,
    pub(crate) agents: Arc<AgentCodexOwner>,
    pub(crate) fs: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    active: Arc<AtomicBool>,
    pub(crate) request: BackendSpawnRequest,
    agent_path: PathBuf,
}
pub(crate) fn setup(dir: &str, runtime_id: &str, mode: &str) -> Fixture {
    setup_with_plugin(dir, runtime_id, mode, "openai.codex")
}

pub(crate) fn setup_with_plugin(
    dir: &str,
    runtime_id: &str,
    mode: &str,
    plugin_id: &str,
) -> Fixture {
    let root = std::env::temp_dir().join(format!("{dir}-{}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    std::fs::create_dir(&root).unwrap();
    let work = root.join("work");
    std::fs::create_dir(&work).unwrap();
    let mut request = spawn_request(vec![work.to_str().unwrap().into()], runtime_id, mode);
    request.scope.data_dir_identity = root.to_str().unwrap().into();
    request.scope.user_identity = format!("uid:{}", std::fs::metadata(&root).unwrap().uid());
    request.work.scope = request.scope.clone();
    request.version.scope = request.scope.clone();
    request.lease.scope = request.scope.clone();
    request.policy.scope = request.scope.clone();
    let agent = StoredRecord {
        id: request.work.agent_id.clone(),
        version: 1,
        fields: [
            (
                "projectId".into(),
                JsonValue::String(request.work.project_id.clone()),
            ),
            ("runtimePluginId".into(), s(plugin_id)),
        ]
        .into_iter()
        .collect(),
    };
    let sandbox = JsonValue::Object(
        [("network".into(), JsonValue::String("none".into()))]
            .into_iter()
            .collect(),
    );
    let project = StoredRecord {
        id: request.work.project_id.clone(),
        version: 1,
        fields: [(
            "policy".into(),
            JsonValue::Object([("sandbox".into(), sandbox)].into_iter().collect()),
        )]
        .into_iter()
        .collect(),
    };
    let inner = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap();
    let state = Arc::new(State {
        store: Store(agent, project),
        fs: inner.clone(),
    });
    let agents = Arc::new(AgentCodexOwner::new(state, root.clone()).unwrap());
    let scope = LaunchScope {
        project_id: request.work.project_id.clone(),
        agent_id: request.work.agent_id.clone(),
        session_id: request.work.session_id.clone(),
        mode: RuntimeWriteAccess::Write,
    };
    let agent_path = agents.acquire(&scope).unwrap().path().to_path_buf();
    request.policy.state_identity = agent_path.to_str().unwrap().into();
    Fixture {
        root,
        agents,
        fs: Arc::new(inner),
        active: Arc::new(AtomicBool::new(true)),
        request,
        agent_path,
    }
}
fn gate(active: &Arc<AtomicBool>) -> Arc<Gate> {
    Arc::new(Gate(active.clone()))
}
fn retained(work: &WorkIdentity) -> Arc<Retained> {
    Arc::new(Retained(work.clone()))
}
fn write_credential(path: &std::path::Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// wefton's own Muse sign-in in a fixture home, as `wefton login muse`
/// fills it. A Muse seat refuses without it, so fixture
/// launches that are not about the refusal seed it first.
fn write_data_login(data: &std::path::Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = data.join("logins").join(rel);
    let parent = path.parent().unwrap();
    std::fs::create_dir_all(parent).unwrap();
    let mut cur = parent;
    while cur != data {
        std::fs::set_permissions(cur, std::fs::Permissions::from_mode(0o700)).unwrap();
        cur = cur.parent().unwrap();
    }
    std::fs::write(&path, bytes).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    path
}

fn seed_wefton_muse_login(data: &std::path::Path) {
    let auth = write_data_login(data, "meta.muse/muse/auth.json", b"{\"fixture\":true}");
    let lock = auth.parent().unwrap().join(".auth.json.lock");
    std::fs::write(&lock, "").unwrap();
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn codex_authorization_golden() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../tests/it/goldens/rt2d2_authorization_values.json"
    ))
    .expect("Codex authorization golden parses")
}

fn authorized_json(values: &LinuxAuthorizedValues, fixture_root: &str) -> serde_json::Value {
    let norm = |path: &str| path.replace(fixture_root, "<ROOT>");
    serde_json::json!({
        "host_cwd": norm(values.host_cwd.to_str().unwrap()),
        "runtime_cwd": values.runtime_cwd.to_string_lossy(),
        "state_identity": norm(&values.state_identity),
        "mounts": values.mounts.iter().map(|mount| serde_json::json!({
            "source": norm(mount.source.to_str().unwrap()),
            "source_identity": norm(&mount.source_identity),
            "destination": mount.destination.to_string_lossy(),
            "access": if matches!(mount.access, LinuxMountAccess::ReadOnly) { "read-only" } else { "read-write" },
        })).collect::<Vec<_>>(),
        "credential": {
            "store_access_ref": norm(&values.credential.store_access_ref),
            "destination": values.credential.destination.to_string_lossy(),
            "state_link": values.credential.state_link.to_string_lossy(),
            "link_target": values.credential.link_target.to_string_lossy(),
        },
        "launcher_environment": values.launcher_environment,
        "runtime_environment": without_identity(&values.runtime_environment),
    })
}

/// The environment without the commit identity every launch carries, which
/// must be there: the golden rows hold the runtime's own values only.
fn without_identity(
    env: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    let identity = wefton_execution_ports::git_identity::wefton_identity("agent-fixture");
    let mut rest = env.clone();
    for (name, value) in wefton_execution_ports::git_identity::launch_env(&identity) {
        assert_eq!(rest.remove(&name), Some(value), "{name}");
    }
    rest
}

#[test]
fn codex_authorization_row_byte_equal() {
    let fixture = setup("wefton-rt2c-a1", "openai.codex", "app-server");
    let auth = fixture.root.join("logins").join("auth.json");
    write_credential(&auth, "credential fixture");
    let mut request = fixture.request.clone();
    request.policy.sign_in_store_access_ref = auth.to_str().unwrap().into();
    let catalog = Arc::new(Catalog(vec![production_codex_row()]));
    let owner = RuntimeAuthorizationOwner::new_retained(
        gate(&fixture.active),
        retained(&request.work),
        fixture.agents.clone(),
        fixture.fs.clone(),
        catalog,
        "openai.codex".into(),
        "app-server".into(),
    )
    .expect("production codex row selects one catalog row");
    let wrong = RuntimeAuthorizationOwner::new(
        Arc::new(WrongRequest),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_codex_row()])),
        "openai.codex".into(),
        "app-server".into(),
    )
    .unwrap();
    let profile = FixtureProfile(profile_values("CODEX_HOME"));
    let executable = FixtureExecutable(executable_values());
    assert!(
        wrong
            .acquire_authorized_values(&request, &profile, &executable)
            .is_err()
    );
    let profile = FixtureProfile(profile_values("CODEX_HOME"));
    let executable = FixtureExecutable(executable_values());
    let granted = owner
        .acquire_authorized_values(&request, &profile, &executable)
        .expect("row owner admits the codex row");

    let golden = codex_authorization_golden();
    assert_eq!(
        authorized_json(granted.values(), fixture.root.to_str().unwrap()),
        serde_json::json!({
            "host_cwd": golden["host_cwd"],
            "runtime_cwd": golden["runtime_cwd"],
            "state_identity": golden["state_identity"],
            "mounts": golden["mounts"],
            "credential": golden["credential"],
            "launcher_environment": golden["launcher_environment"],
            "runtime_environment": golden["runtime_environment"],
        }),
        "bite: generic Codex-row projection differs from the BASE golden"
    );
    assert_eq!(granted.values().mounts.len(), 2);
    assert_eq!(granted.values().mounts[0].source, fixture.agent_path);
    assert!(matches!(
        granted.values().mounts[0].access,
        LinuxMountAccess::ReadWrite
    ));
    assert_eq!(granted.values().mounts[1].source, auth);
    assert_eq!(
        granted.values().mounts[1].destination,
        std::path::Path::new("/var/lib/wefton-state/auth.json")
    );
    assert!(matches!(
        granted.values().mounts[1].access,
        LinuxMountAccess::ReadOnly
    ));
    assert_eq!(
        granted.values().credential.state_link,
        std::path::Path::new("/var/lib/wefton-state/auth.json")
    );
    assert_eq!(
        without_identity(&granted.values().runtime_environment),
        [("CODEX_HOME".into(), "/var/lib/wefton-state".into()),]
            .into_iter()
            .collect()
    );
    assert!(granted.revalidate(&request).is_ok());
    let outside = fixture.root.join("outside-auth");
    write_credential(&outside, "outside");
    let mut bad = request.clone();
    bad.policy.sign_in_store_access_ref = outside.to_str().unwrap().into();
    let refusal = match (&owner as &dyn LinuxAuthorizationPort).acquire_authorized_values(
        &bad,
        &profile,
        &executable,
    ) {
        Ok(_) => panic!("outside-logins credential is refused"),
        Err(refusal) => refusal,
    };
    assert_eq!(refusal.reason_code, "agent_credential_outside_logins");
    assert_eq!(
        refusal.reason_code,
        golden["outside_logins_refusal"]["reason"]
    );
    assert_eq!(
        format!("{:?}", refusal.class),
        golden["outside_logins_refusal"]["class"]
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn runtime_authorization_sign_in_none_yields_no_credential_mount() {
    let fixture = setup("wefton-rt2c-a2none", "example.second", "one-shot");
    let mut request = fixture.request.clone();
    request.policy.sign_in_store_access_ref = String::new();
    request.policy.secret_ref_names = vec!["DEMO_API_KEY".into()];
    let catalog = Arc::new(Catalog(vec![none_row()]));
    let owner = RuntimeAuthorizationOwner::new_retained(
        gate(&fixture.active),
        retained(&request.work),
        fixture.agents.clone(),
        fixture.fs.clone(),
        catalog,
        "example.second".into(),
        "one-shot".into(),
    )
    .expect("none row selects one catalog row");
    let profile = FixtureProfile(profile_values("EXAMPLE_HOME"));
    let executable = FixtureExecutable(executable_values());
    let granted = owner
        .acquire_authorized_values(&request, &profile, &executable)
        .expect("none row admits without a credential mount");
    assert_eq!(granted.values().mounts.len(), 1);
    assert_eq!(granted.values().mounts[0].source, fixture.agent_path);
    assert_eq!(
        granted.values().mounts[0].destination,
        std::path::Path::new("/var/lib/wefton-state")
    );
    assert_eq!(granted.values().credential.store_access_ref, "");
    assert!(
        granted
            .values()
            .mounts
            .iter()
            .all(|mount| { !mount.source.starts_with(fixture.root.join("logins")) })
    );
    assert_eq!(
        without_identity(&granted.values().runtime_environment),
        [
            ("EXAMPLE_HOME".into(), "/var/lib/wefton-state".into()),
            ("DEMO_API_KEY".into(), String::new()),
        ]
        .into_iter()
        .collect()
    );
    assert!(granted.revalidate(&request).is_ok());
    assert!(
        RuntimeAuthorizationOwner::new_retained(
            gate(&fixture.active),
            retained(&request.work),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![codex_like_row(None)])),
            "unknown.runtime".into(),
            "one-shot".into(),
        )
        .is_none(),
        "unknown runtime selects no row"
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn r19_whole_home_mount_has_no_link() {
    let fixture = setup("wefton-rt2c-a3home", "github.copilot", "one-shot");
    let store = fixture.root.join("logins").join("copilot-home");
    std::fs::create_dir_all(&store).unwrap();
    let mut request = fixture.request.clone();
    request.policy.sign_in_store_access_ref = store.to_str().unwrap().into();
    let catalog = Arc::new(Catalog(vec![whole_home_row()]));
    let owner = RuntimeAuthorizationOwner::new_retained(
        gate(&fixture.active),
        retained(&request.work),
        fixture.agents.clone(),
        fixture.fs.clone(),
        catalog,
        "github.copilot".into(),
        "one-shot".into(),
    )
    .expect("whole-home row selects one catalog row");
    let profile = FixtureProfile(profile_values("COPILOT_HOME"));
    let executable = FixtureExecutable(executable_values());
    let granted = owner
        .acquire_authorized_values(&request, &profile, &executable)
        .expect("whole-home row mounts the store without a link");
    assert_eq!(granted.values().mounts.len(), 2);
    assert_eq!(granted.values().mounts[0].source, fixture.agent_path);
    assert_eq!(granted.values().mounts[1].source, store);
    assert_eq!(
        granted.values().mounts[1].destination,
        std::path::Path::new("/auth")
    );
    assert!(matches!(
        granted.values().mounts[1].access,
        LinuxMountAccess::ReadWrite
    ));
    assert_eq!(
        granted.values().credential.store_access_ref,
        store.to_str().unwrap()
    );
    assert_eq!(
        granted.values().credential.destination,
        std::path::Path::new("/auth")
    );
    assert!(
        granted
            .values()
            .credential
            .state_link
            .as_os_str()
            .is_empty()
    );
    assert!(
        granted
            .values()
            .credential
            .link_target
            .as_os_str()
            .is_empty()
    );
    assert!(
        granted
            .values()
            .mounts
            .iter()
            .all(|mount| mount.destination != std::path::Path::new("/auth/auth.json")),
        "no per-file link is mounted"
    );
    assert_eq!(
        granted.values().runtime_environment.get("COPILOT_HOME"),
        Some(&"/auth".to_string())
    );
    assert!(granted.revalidate(&request).is_ok());
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn runtime_authorization_confinement_refused() {
    let fixture = setup("wefton-rt2c-a2confine", "openai.codex", "app-server");
    let outside = fixture.root.join("outside-auth");
    write_credential(&outside, "outside fixture");
    let mut request = fixture.request.clone();
    request.policy.sign_in_store_access_ref = outside.to_str().unwrap().into();
    let catalog = Arc::new(Catalog(vec![codex_like_row(None)]));
    let owner = RuntimeAuthorizationOwner::new_retained(
        gate(&fixture.active),
        retained(&request.work),
        fixture.agents.clone(),
        fixture.fs.clone(),
        catalog,
        "openai.codex".into(),
        "app-server".into(),
    )
    .expect("codex row selects one catalog row");
    let profile = FixtureProfile(profile_values("CODEX_HOME"));
    let executable = FixtureExecutable(executable_values());
    let error = match owner.acquire_authorized_values(&request, &profile, &executable) {
        Ok(_) => panic!("escaping sign-in path is refused"),
        Err(error) => error,
    };
    assert_eq!(error.reason_code, "agent_credential_outside_logins");
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn runtime_authorization_second_row() {
    let fixture = setup("wefton-rt2c-a3", "example.second", "one-shot");
    let token = fixture.root.join("logins").join("token.json");
    write_credential(&token, "second-row fixture");
    let mut request = fixture.request.clone();
    request.policy.sign_in_store_access_ref = token.to_str().unwrap().into();
    request.policy.secret_ref_names = vec!["DEMO_API_KEY".into()];
    let catalog = Arc::new(Catalog(vec![codex_like_row(None), second_row()]));
    let owner = RuntimeAuthorizationOwner::new_retained(
        gate(&fixture.active),
        retained(&request.work),
        fixture.agents.clone(),
        fixture.fs.clone(),
        catalog,
        "example.second".into(),
        "one-shot".into(),
    )
    .expect("second row selects without code changes");
    let profile = FixtureProfile(profile_values("SECOND_HOME"));
    let executable = FixtureExecutable(executable_values());
    let granted = owner
        .acquire_authorized_values(&request, &profile, &executable)
        .expect("second row admits with its own sign-in layout");
    assert_eq!(granted.values().mounts.len(), 2);
    assert_eq!(granted.values().mounts[1].source, token);
    assert_eq!(
        granted.values().mounts[1].destination,
        std::path::Path::new("/var/lib/wefton-state/token.json")
    );
    assert!(matches!(
        granted.values().mounts[1].access,
        LinuxMountAccess::ReadWrite
    ));
    assert_eq!(
        granted.values().credential.state_link,
        std::path::Path::new("/var/lib/wefton-state/token.json")
    );
    assert_eq!(
        granted.values().credential.link_target,
        std::path::Path::new("/var/lib/wefton-state/token.json")
    );
    assert_eq!(
        without_identity(&granted.values().runtime_environment),
        [
            ("SECOND_HOME".into(), "/var/lib/wefton-state".into()),
            ("DEMO_API_KEY".into(), String::new()),
        ]
        .into_iter()
        .collect()
    );
    assert!(granted.revalidate(&request).is_ok());
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

struct Process {
    spawns: AtomicUsize,
    command: Mutex<Option<ProcessSpawnRequest>>,
}

#[rustfmt::skip]
impl ProcessPort for Process {
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, wefton_foundation::core_error::WeftonError> { unreachable!("the unscoped spawn registers nothing") }
    fn spawn_owned_scoped(&self, command: &ProcessSpawnRequest, work: &WorkIdentity, work_ref: &str) -> SpawnOutcome { self.spawns.fetch_add(1, Ordering::SeqCst); *self.command.lock().unwrap() = Some(command.clone()); SpawnOutcome::Started(ChildHandle { tree: tree(&work.scope, work_ref), stdin: Box::new(std::io::sink()), stdout: Box::new(std::io::empty()), stderr: Box::new(std::io::empty()) }) }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn check_fresh_identity(&self, _: &TreeLivenessRequest) -> Result<TreeLivenessResult, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn cancellation_requested(&self, _: &str) -> Result<bool, wefton_foundation::core_error::WeftonError> { Ok(false) }
    fn close_tree(&self, _: &TreeCloseRequest) -> Result<TreeCloseResult, wefton_foundation::core_error::WeftonError> { unreachable!() }
}
struct Stdio;
#[rustfmt::skip]
impl StdioRetentionPort for Stdio {
    fn preflight(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> { Ok(()) }
    fn retain(&self, _: &BackendSpawnRequest, child: ChildHandle) -> Result<RetainedStdio, StdioRetentionFailure> { Ok(RetainedStdio { tree: child.tree.clone(), stdio_refs: vec!["stdin".into(), "stdout".into(), "stderr".into()] }) }
    fn take(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity, _: &[String]) -> Result<ChildHandle, PlatformError> { unreachable!() }
    fn release(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), PlatformError> { unreachable!() }
}
#[rustfmt::skip]
fn tree(scope: &PlatformScope, work_ref: &str) -> ProcessTreeIdentity { ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope.clone(), reason_code: "test".into(), tree_id: "tree".into(), work_identity_ref: work_ref.into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::Verified, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: std::time::SystemTime::UNIX_EPOCH, last_verified_at: std::time::SystemTime::UNIX_EPOCH } }
struct ProfilePort(Arc<LinuxProfileValues>);
struct Admitted(Arc<LinuxProfileValues>);
impl LinuxLaunchLease for Admitted {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl AdmittedLinuxProfile for Admitted {
    fn values(&self) -> &LinuxProfileValues {
        &self.0
    }
}
impl LinuxProfilePort for ProfilePort {
    fn acquire_profile(
        &self,
        _: &BackendSpawnRequest,
    ) -> Result<Box<dyn AdmittedLinuxProfile>, PlatformError> {
        Ok(Box::new(Admitted(self.0.clone())))
    }
}
struct ExecutablePort(Arc<LinuxExecutableValues>);
struct Verified(Arc<LinuxExecutableValues>);
impl LinuxLaunchLease for Verified {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl VerifiedLinuxExecutable for Verified {
    fn values(&self) -> &LinuxExecutableValues {
        &self.0
    }
}
impl LinuxExecutablePort for ExecutablePort {
    fn acquire_executable(
        &self,
        _: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
    ) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> {
        Ok(Box::new(Verified(self.0.clone())))
    }
}
#[rustfmt::skip]
fn admissions(r: &BackendSpawnRequest) -> LinuxControlAdmissions {
    fn record<T>(r: &BackendSpawnRequest, control: T) -> LinuxAdmission<T> {
        LinuxAdmission { binding: LinuxAdmissionBinding { scope: r.scope.clone(), request_id: r.request_id.clone(), attempt_id: r.work.attempt_id.clone(), policy_revision: r.policy.policy_revision, runtime_id: r.runtime_id.clone(), mode: r.mode.clone(), install_id: r.version.install_id.clone() }, admitted: true, control }
    }
    LinuxControlAdmissions {
        mount: Some(record(r, vec![LinuxBind { source_identity: "root".into(), source: "/source".into(), destination: "/dest".into(), access: LinuxMountAccess::ReadOnly }])),
        network: Some(record(r, LinuxNetworkControl::Isolated)),
        resource: Some(record(r, LinuxResourceControl { cgroup: "/cgroup/test".into() })),
        native_control: Some(record(r, LinuxNativeControl { inherited_fds: vec![LinuxControlFd { source: ControlFdRef(u64::MAX), purpose: ControlFdPurpose::BwrapInfo }] })),
    }
}

#[test]
fn runtime_authorization_secret_env_never_in_argv_or_logs() {
    use wefton_process::process_group::controls::register;
    let sentinel_name = "SENTINEL_API_KEY";
    let sentinel_value = "sentinel-secret-value-9z8q7y6x";
    let sentinel = sentinel_value.as_bytes();
    let fixture = setup("wefton-rt2c-f2secret", "openai.codex", "app-server");
    let auth = fixture.root.join("logins").join("auth.json");
    write_credential(&auth, sentinel_value);
    let mut request = fixture.request.clone();
    request.request_id = "spawn:production-plan".into();
    request.policy.request_id.clear();
    request.policy.sign_in_store_access_ref = auth.to_str().unwrap().into();
    request.policy.secret_ref_names = vec![sentinel_name.into()];

    let mut row = production_codex_row();
    if let JsonValue::Object(ref mut map) = row {
        let mut secrets = std::collections::BTreeMap::new();
        secrets.insert(
            sentinel_name.to_string(),
            JsonValue::String(sentinel_name.into()),
        );
        map.insert("secret_env_from".into(), JsonValue::Object(secrets));
    }
    let owner = Arc::new(
        RuntimeAuthorizationOwner::new_retained(
            Arc::new(Gate(fixture.active.clone())),
            Arc::new(Retained(request.work.clone())),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![row])),
            "openai.codex".into(),
            "app-server".into(),
        )
        .expect("production codex row selects one catalog row"),
    );

    let dir = std::env::temp_dir().join(format!("wefton-rt2c-controls-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("cgroup.procs"), b"").unwrap();
    let fd = register(std::fs::File::open("/dev/null").unwrap().into()).unwrap();
    let mut controls = admissions(&request);
    controls.resource.as_mut().unwrap().control.cgroup = dir.clone();
    controls
        .native_control
        .as_mut()
        .unwrap()
        .control
        .inherited_fds = vec![LinuxControlFd {
        source: fd,
        purpose: ControlFdPurpose::BwrapInfo,
    }];
    let process = Arc::new(Process {
        spawns: AtomicUsize::new(0),
        command: Mutex::new(None),
    });
    let inputs = LinuxLaunchInputs {
        admissions: controls,
        profiles: Arc::new(ProfilePort(Arc::new(profile_values("CODEX_HOME")))),
        executables: Arc::new(ExecutablePort(Arc::new(executable_values()))),
        authorization: owner,
        stdio: Arc::new(Stdio),
    };
    let backend = crate::linux_bubblewrap::with_launch_inputs(process.clone(), inputs, None)
        .with_scope_limits(crate::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap())
        .with_work_ref("w");
    let BackendLaunchResult::Started(_) = backend.spawn(&request) else {
        panic!("expected launch through the real path")
    };
    assert_eq!(process.spawns.load(Ordering::SeqCst), 1);
    let recorded = process.command.lock().unwrap();
    let recorded = recorded.as_ref().expect("spawn recorded");

    let mut sink: Vec<u8> = Vec::new();
    sink.extend_from_slice(recorded.command.as_bytes());
    for element in &recorded.argv {
        assert!(
            !element
                .as_bytes()
                .windows(sentinel.len())
                .any(|window| window == sentinel),
            "secret value appears in a recorded launch argv element"
        );
        sink.extend_from_slice(element.as_bytes());
        sink.push(0);
    }
    for (name, value) in recorded.environment.iter() {
        assert!(
            !value
                .as_bytes()
                .windows(sentinel.len())
                .any(|window| window == sentinel),
            "secret value appears in a recorded env value position"
        );
        sink.extend_from_slice(name.as_bytes());
        sink.extend_from_slice(value.as_bytes());
    }
    assert!(
        recorded.argv.iter().any(|e| e == sentinel_name),
        "secret name may appear"
    );
    let mut bad = request.clone();
    bad.policy.sign_in_store_access_ref =
        fixture.root.join("outside-auth").to_str().unwrap().into();
    let BackendLaunchResult::Refused(error) = backend.spawn(&bad) else {
        panic!("expected refusal")
    };
    assert_eq!(process.spawns.load(Ordering::SeqCst), 1);
    assert_eq!(error.reason_code, "agent_credential_outside_logins");
    let rendered = format!("{:?}", error);
    sink.extend_from_slice(rendered.as_bytes());
    assert!(
        !sink
            .windows(sentinel.len())
            .any(|window| window == sentinel),
        "secret value appears in captured argv/env/error bytes"
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn muse_host_login_keeps_session_writes_in_agent_state() {
    let fixture = setup("muse-session-state", "meta.muse", "one-shot");
    let home = fixture.root.join("host");
    std::fs::create_dir(&home).unwrap();
    seed_wefton_muse_login(&fixture.root);
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_muse_row()])),
        "meta.muse".into(),
        "one-shot".into(),
    )
    .unwrap()
    .with_host_login(home.clone());
    let granted = owner
        .acquire_authorized_values(
            &fixture.request,
            &FixtureProfile(profile_values("HOME")),
            &FixtureExecutable(executable_values()),
        )
        .unwrap();
    let env = &granted.values().runtime_environment;
    // The seat's own config base, never the holder.
    assert_eq!(env["XDG_CONFIG_HOME"], format!("{}/.config", env["HOME"]));
    assert_eq!(
        env["XDG_DATA_HOME"],
        format!("{}/.local/share", env["HOME"])
    );
    assert!(granted.values().mounts.iter().any(|bind| bind.destination
        == std::path::Path::new(&env["HOME"])
        && matches!(bind.access, LinuxMountAccess::ReadWrite)));
    assert!(
        granted
            .values()
            .mounts
            .iter()
            .all(|bind| !bind.source.starts_with(&home)),
        "no host login is bound into the seat"
    );
    assert_eq!(
        std::fs::read(fixture.agent_path.join(".config/muse/auth.json")).unwrap(),
        b"{\"fixture\":true}",
        "the seat's private copy stands in agent state"
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

/// No live bind; the seat gets a private copy of
/// the sign-in file with the refresh taken out (here the unknown shape
/// goes as is).
#[test]
fn codex_host_login_isolates_codex_home_and_seeds_auth_copy() {
    let fixture = setup("codex-isolated-l1-home", "openai.codex", "app-server");
    let home = fixture.root.join("host");
    let host_codex = home.join(".codex");
    std::fs::create_dir_all(&host_codex).unwrap();
    let host_auth = write_data_login(
        &fixture.root,
        "openai.codex/auth.json",
        b"{\"fixture\":true}",
    );
    let _ = host_auth;
    std::fs::write(host_codex.join("AGENTS.md"), "host user instructions").unwrap();

    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![codex_like_row(None)])),
        "openai.codex".into(),
        "app-server".into(),
    )
    .unwrap()
    .with_host_login(home.clone());
    let granted = owner
        .acquire_authorized_values(
            &fixture.request,
            &FixtureProfile(profile_values("CODEX_HOME")),
            &FixtureExecutable(executable_values()),
        )
        .unwrap();
    let env = &granted.values().runtime_environment;
    assert_eq!(env["CODEX_HOME"], "/var/lib/wefton-state");
    assert_eq!(env["HOME"], "/var/lib/wefton-state");
    assert!(
        granted
            .values()
            .mounts
            .iter()
            .all(|bind| !bind.source.starts_with(&home)),
        "no host login is bound into the seat"
    );
    assert_eq!(
        std::fs::read(fixture.agent_path.join("auth.json")).unwrap(),
        b"{\"fixture\":true}",
        "the seat's private copy stands in agent state"
    );
    assert!(
        !granted
            .values()
            .mounts
            .iter()
            .any(|bind| bind.source == host_codex)
    );
    granted.revalidate(&fixture.request).unwrap();
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn grok_host_login_keeps_everything_but_auth_in_agent_state() {
    let fixture = setup("grok-isolated-home", "xai.grok", "acp");
    let home = fixture.root.join("host");
    let host_grok = home.join(".grok");
    std::fs::create_dir_all(host_grok.join("sessions")).unwrap();
    write_data_login(&fixture.root, "xai.grok/auth.json", b"{\"fixture\":true}");
    std::fs::write(host_grok.join("auth.json"), "{\"fixture\":true}").unwrap();
    std::fs::write(host_grok.join("config.toml"), "host settings").unwrap();
    std::fs::write(host_grok.join("sessions/s1.json"), "another agent").unwrap();

    let row = row_object(&[
        ("runtime_id", s("xai.grok")),
        ("mode", s("acp")),
        ("sign_in_access", s("designated-store")),
        (
            "sign_in",
            row_object(&[("destination", s("/auth")), ("access", s("read-write"))]),
        ),
        ("secret_env_from", row_object(&[])),
    ]);
    let manifest =
        wefton_transports::acp_manifest::manifest_for("xai.grok").expect("grok manifest");
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![row])),
        "xai.grok".into(),
        "acp".into(),
    )
    .unwrap()
    .with_host_login(home.clone())
    .with_manifest(manifest);
    let granted = owner
        .acquire_authorized_values(
            &fixture.request,
            &FixtureProfile(profile_values("GROK_HOME")),
            &FixtureExecutable(executable_values()),
        )
        .unwrap();
    let env = &granted.values().runtime_environment;
    assert_eq!(env["HOME"], "/var/lib/wefton-state");
    assert_eq!(env["GROK_HOME"], "/var/lib/wefton-state/.grok");
    let mounts = &granted.values().mounts;
    // No sign-in bind: the launch's own home holds a copy of the file.
    assert_eq!(mounts.len(), 1);
    assert_eq!(
        std::fs::read(mounts[0].source.join(".grok/auth.json")).unwrap(),
        std::fs::read(host_grok.join("auth.json")).unwrap()
    );
    assert!(
        !mounts.iter().any(|bind| bind.source.starts_with(&home)),
        "nothing from the home folder is mounted"
    );
    granted.revalidate(&fixture.request).unwrap();
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn prepare_through_real_owners_goes_ready_with_sha256_marker() {
    // The real executable owner holds the binary
    // behind a close-on-exec /proc/self/fd/N, the real authorization
    // owner prepares through it. Ready (not a poisoned empty marker),
    // and the marker identity is the sha256, never the path.
    use crate::runtime_executable::{RuntimeExecutableOwner, RuntimeExecutableRow};
    use sha2::{Digest, Sha256};

    let fixture = setup("owners-prepare", "xai.grok", "acp");
    let bin = fixture.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let binary = bin.join("grok");
    let script = r#"#!/bin/sh
if [ "$1" = "agent" ]; then
  IFS= read -r line
  mkdir -p "$HOME/.grok/runtime/e2e001/sub"
  echo hello > "$HOME/.grok/runtime/e2e001/a.txt"
  echo world > "$HOME/.grok/runtime/e2e001/sub/b.txt"
  (cd "$HOME/.grok/runtime/e2e001" && sha256sum ./a.txt ./sub/b.txt > SHA256SUMS)
  echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
fi
"#;
    std::fs::write(&binary, script).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let binary = binary.canonicalize().unwrap();
    let digest: String = Sha256::digest(std::fs::read(&binary).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    // The verified wrapper: the host's own (a copy would lose file
    // capabilities), pinned through a host-rooted adapter.
    let wrapper = PathBuf::from("/usr/bin/bwrap").canonicalize().unwrap();
    let exec_fs = Arc::new(
        wefton_host_state::fs_boundary::host_filesystem_adapter(std::path::Path::new("/")).unwrap(),
    );

    let row = RuntimeExecutableRow {
        runtime_id: "xai.grok".into(),
        mode: "acp".into(),
        executable_template: "{}".into(),
        runtime_version: "9.9.9".into(),
        binary_hash: digest.clone(),
        schema_hash: "e2e-schema".into(),
        nested_gate_helpers: Vec::new(),
        guest_executable_path: PathBuf::from("/opt/tool"),
        companions: Vec::new(),
    };
    let executables = RuntimeExecutableOwner::new(exec_fs, wrapper, row).expect("valid row");

    let mut request = fixture.request.clone();
    request.version.selected_version = "9.9.9".into();
    request.version.canonical_executable_identity = binary.to_str().unwrap().to_string();
    request.version.capability_record_ref = request.version.verification_record_ref.clone();
    request.policy.version_evidence = Some(
        wefton_contracts::platform_policy_records::LaunchVersionEvidence {
            runtime_id: "xai.grok".into(),
            runtime_version: "9.9.9".into(),
            schema_hash: "e2e-schema".into(),
            binary_hash: digest.clone(),
            evidence_ref: request.version.verification_record_ref.clone(),
            expires_at: std::time::SystemTime::now() + std::time::Duration::from_secs(120),
        },
    );
    let mut profile = profile_values("GROK_HOME");
    profile.executable_ref = "{}".into();
    let profile = FixtureProfile(profile);
    let executable = executables
        .acquire_executable(&request, &profile)
        .expect("real executable admits the fake binary");
    let held = executable
        .values()
        .installation_mounts
        .first()
        .expect("held install mount");
    assert!(
        held.source.to_str().unwrap().starts_with("/proc/self/fd/"),
        "the P0-1 shape: held behind /proc/self/fd: {}",
        held.source.display()
    );
    assert_eq!(executable.binary_hash(), Some(digest.as_str()));

    let home = fixture.root.join("host");
    std::fs::create_dir_all(home.join(".grok")).unwrap();
    std::fs::write(home.join(".grok/auth.json"), "{\"fixture\":true}").unwrap();
    let catalog_row = row_object(&[
        ("runtime_id", s("xai.grok")),
        ("mode", s("acp")),
        ("sign_in_access", s("designated-store")),
        (
            "sign_in",
            row_object(&[("destination", s("/auth")), ("access", s("read-write"))]),
        ),
        ("secret_env_from", row_object(&[])),
    ]);
    let manifest =
        wefton_transports::acp_manifest::manifest_for("xai.grok").expect("grok manifest");
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![catalog_row])),
        "xai.grok".into(),
        "acp".into(),
    )
    .unwrap()
    .with_host_login(home)
    .with_manifest(manifest);
    // On failure show the prepare cause from the store, not just the code.
    let granted = match owner.acquire_authorized_values(&request, &profile, executable.as_ref()) {
        Ok(granted) => granted,
        Err(error) => {
            let failures = std::fs::read_to_string(
                fixture
                    .root
                    .join("prepared-runtimes/xai.grok/9.9.9/failures.json"),
            )
            .unwrap_or_else(|_| "(no failures file)".to_string());
            panic!("prepare failed: {error:?}\n failures: {failures}");
        }
    };
    let mounts = &granted.values().mounts;
    let payload = mounts
        .iter()
        .find(|bind| {
            bind.destination.as_path()
                == std::path::Path::new("/var/lib/wefton-state/.grok/runtime/e2e001")
        })
        .expect("prepared payload bind");
    assert_eq!(
        payload.source,
        fixture
            .root
            .join("prepared-runtimes/xai.grok/9.9.9/payload")
    );
    assert!(matches!(payload.access, LinuxMountAccess::ReadOnly));
    assert!(payload.source.join("sub/b.txt").is_file());
    let marker: serde_json::Value = serde_json::from_slice(
        &std::fs::read(
            fixture
                .root
                .join("prepared-runtimes/xai.grok/9.9.9/marker.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(marker["schema"], "4");
    assert_eq!(marker["binary_identity"], digest.as_str());
    granted.revalidate(&request).unwrap();
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn copilot_host_login_mounts_only_config_in_agent_state() {
    let fixture = setup("copilot-isolated-home", "github.copilot", "acp");
    let home = fixture.root.join("host");
    let host_copilot = home.join(".copilot");
    std::fs::create_dir_all(host_copilot.join("logs")).unwrap();
    write_data_login(
        &fixture.root,
        "github.copilot/config.json",
        b"{\"fixture\":true}",
    );
    std::fs::write(host_copilot.join("config.json"), "{\"fixture\":true}").unwrap();
    std::fs::write(host_copilot.join("settings.json"), "host settings").unwrap();
    std::fs::write(host_copilot.join("mcp-config.json"), "host servers").unwrap();

    let row = row_object(&[
        ("runtime_id", s("github.copilot")),
        ("mode", s("acp")),
        ("sign_in_access", s("designated-store")),
        (
            "sign_in",
            row_object(&[("destination", s("/auth")), ("access", s("read-write"))]),
        ),
        ("secret_env_from", row_object(&[])),
    ]);
    let manifest =
        wefton_transports::acp_manifest::manifest_for("github.copilot").expect("copilot manifest");
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![row])),
        "github.copilot".into(),
        "acp".into(),
    )
    .unwrap()
    .with_host_login(home.clone())
    .with_manifest(manifest);
    let granted = owner
        .acquire_authorized_values(
            &fixture.request,
            &FixtureProfile(profile_values("COPILOT_HOME")),
            &FixtureExecutable(executable_values()),
        )
        .unwrap();
    let env = &granted.values().runtime_environment;
    assert_eq!(env["HOME"], "/var/lib/wefton-state");
    let mounts = &granted.values().mounts;
    assert_eq!(mounts.len(), 1);
    assert_eq!(
        std::fs::read(mounts[0].source.join(".copilot/config.json")).unwrap(),
        std::fs::read(host_copilot.join("config.json")).unwrap(),
        "the launch holds a copy of the file"
    );
    assert!(
        !mounts.iter().any(|bind| bind.source.starts_with(&home)),
        "nothing from the home folder is mounted"
    );
    granted.revalidate(&fixture.request).unwrap();
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

include!("runtime_authorization_agy_tests.rs");

#[test]
fn agy_bind_without_host_login_is_refused() {
    let fixture = setup("agy-no-host-login", "google.agy", "one-shot");
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_agy_row()])),
        "google.agy".into(),
        "one-shot".into(),
    )
    .unwrap();
    let mut request = fixture.request.clone();
    request.policy.sign_in_store_access_ref = "designated".into();
    let error = owner
        .acquire_authorized_values(
            &request,
            &FixtureProfile(profile_values("HOME")),
            &FixtureExecutable(executable_values()),
        )
        .err()
        .expect("agy bind without the login mount is refused");
    assert_eq!(error.reason_code, "linux_login_path_unconfirmed");
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn agy_profile_wraps_print_command_with_prompt_argument() {
    let mut profile = profile_values("HOME");
    profile.profile_revision_ref = "native-catalog:google.agy:one-shot".into();
    profile.executable_ref = "install:antigravity".into();
    profile.argv_template = wefton_contracts::runtime_start::linux_argv("google.agy");
    let mut executable = executable_values();
    executable.runtime_guest_executable = "/opt/wefton/antigravity".into();
    // The unnamed launch serves no `--model` and no `--effort` flag
    // (the program's own defaults); a named pair reaches the
    // program's flags verbatim.
    let (_, argv) = crate::linux_exec::runtime_argv(&executable, &profile, None, None).unwrap();
    assert_eq!(argv[0], "/bin/sh");
    assert_eq!(argv[1], "-ec");
    assert_eq!(argv[2], "prompt=$(cat); exec \"$@\" \"$prompt\"");
    assert_eq!(argv[3], "wefton-antigravity");
    assert_eq!(argv[4], "/opt/wefton/antigravity");
    assert!(!argv[5..].iter().any(|arg| arg == "--model"));
    assert!(!argv[5..].iter().any(|arg| arg == "--effort"));
    let neon = wefton_contracts::wire_model::WireModelId::resolve(
        "google.agy",
        &[],
        Some("gemini-4-neon"),
    );
    let (_, argv) =
        crate::linux_exec::runtime_argv(&executable, &profile, neon.as_ref(), Some("xhigh"))
            .unwrap();
    let at = argv.iter().position(|arg| arg == "--model").expect("model");
    assert_eq!(argv[at + 1], "gemini-4-neon");
    let at = argv
        .iter()
        .position(|arg| arg == "--effort")
        .expect("effort");
    assert_eq!(argv[at + 1], "xhigh");
    profile.argv_template.push("--remote-agent".into());
    assert!(crate::linux_exec::runtime_argv(&executable, &profile, None, None).is_err());
}

#[test]
fn agy_print_wrapper_passes_stdin_prompt_as_trailing_operand() {
    let mut profile = profile_values("HOME");
    profile.profile_revision_ref = "native-catalog:google.agy:one-shot".into();
    profile.executable_ref = "install:antigravity".into();
    profile.argv_template = wefton_contracts::runtime_start::linux_argv("google.agy");
    let mut executable = executable_values();
    executable.runtime_guest_executable = "/opt/wefton/antigravity".into();
    let (_, argv) = crate::linux_exec::runtime_argv(&executable, &profile, None, None).unwrap();
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).unwrap();
    let dir = std::env::temp_dir().join(format!(
        "wefton-agy-print-{:032x}",
        u128::from_ne_bytes(nonce)
    ));
    std::fs::create_dir(&dir).unwrap();
    let probe = dir.join("fake-antigravity");
    std::fs::write(&probe, b"#!/bin/sh\nprintf '<%s>' \"$@\"\n").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let prompt = "summarize the workspace: \"quoted\" $dollar `backtick`";
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-ec", &argv[2], "wefton-antigravity"])
        .arg(&probe)
        .args(&argv[5..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(prompt.as_bytes())
        .unwrap();
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(
        stdout.ends_with(&format!("<--print><{prompt}>")),
        "prompt must be the trailing print operand: {stdout}"
    );
}

#[test]
fn agy_production_catalog_matches_verified_tool_use_pin() {
    let row = production_agy_row();
    let JsonValue::Object(map) = &row else {
        panic!("production agy row is an object");
    };
    let Some(JsonValue::Array(template)) = map.get("argv_template") else {
        panic!("production agy row carries argv_template");
    };
    let catalog_argv: Vec<String> = template
        .iter()
        .map(|item| match item {
            JsonValue::String(arg) => arg.clone(),
            _ => panic!("argv_template holds strings"),
        })
        .collect();
    assert!(
        catalog_argv.contains(&"--dangerously-skip-permissions".to_string()),
        "verified outer-sandbox launches must enable tool use"
    );
    let mut profile = profile_values("HOME");
    profile.profile_revision_ref = "native-catalog:google.agy:one-shot".into();
    profile.executable_ref = "install:antigravity".into();
    profile.argv_template = catalog_argv;
    let mut executable = executable_values();
    executable.runtime_guest_executable = "/opt/wefton/antigravity".into();
    let (_, argv) = crate::linux_exec::runtime_argv(&executable, &profile, None, None)
        .expect("production agy template is pinned");
    let guest = argv
        .iter()
        .position(|arg| arg == "/opt/wefton/antigravity")
        .expect("guest binary in final argv");
    let flag = argv
        .iter()
        .position(|arg| arg == "--dangerously-skip-permissions")
        .expect("guest CLI inside the sandbox must get the flag");
    assert!(
        flag > guest,
        "tool-use flag must follow the guest binary: {argv:?}"
    );
}

#[test]
fn prepared_payload_uses_the_runtime_binary_and_revalidates() {
    let fixture = setup("wefton-rt2c-prep", "github.copilot", "acp");
    let binary = fixture.root.join("fake-copilot");
    std::fs::write(
        &binary,
        "#!/bin/sh\n\
         if [ \"$1\" = \"--version\" ]; then\n\
         mkdir -p \"$HOME/.cache/copilot/pkg/linux-x64/9.9.9\"\n\
         echo complete > \"$HOME/.cache/copilot/pkg/linux-x64/9.9.9/.extraction-complete\"\n\
         head -c 65536 /dev/zero > \"$HOME/.cache/copilot/pkg/linux-x64/9.9.9/blob.bin\"\n\
         echo \"GitHub Copilot CLI 9.9.9.\"\n\
         fi\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let home = fixture.root.join("home");
    std::fs::create_dir(&home).unwrap();
    let mut request = fixture.request.clone();
    request.version.selected_version = "9.9.9-prep".into();
    request.version.canonical_executable_identity = "exe-prep".into();
    let row = row_object(&[
        ("runtime_id", s("github.copilot")),
        ("mode", s("acp")),
        ("sign_in_access", s("designated-store")),
        (
            "sign_in",
            row_object(&[("destination", s("/auth")), ("access", s("read-write"))]),
        ),
        ("secret_env_from", row_object(&[])),
    ]);
    let manifest =
        wefton_transports::acp_manifest::manifest_for("github.copilot").expect("copilot manifest");
    let owner = RuntimeAuthorizationOwner::new_retained(
        gate(&fixture.active),
        retained(&request.work),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![row])),
        "github.copilot".into(),
        "acp".into(),
    )
    .expect("copilot acp row selects")
    .with_host_login(home)
    .with_manifest(manifest);
    let profile = FixtureProfile(profile_values("COPILOT_HOME"));
    // Realistic production values: the wrapper is bubblewrap, the
    // runtime program is the first installation mount. Preparing the
    // wrapper would unpack nothing and wrongly mark the version empty.
    let mut executable = executable_values();
    executable.bubblewrap_host_executable = resolve_bwrap();
    executable.installation_mounts = vec![LinuxBind {
        source_identity: "exe-prep".into(),
        source: binary.clone(),
        destination: "/opt/wefton/copilot".into(),
        access: LinuxMountAccess::ReadOnly,
    }];
    let executable = FixtureExecutableHash(executable, "0".repeat(64));
    let granted = owner
        .acquire_authorized_values(&request, &profile, &executable)
        .expect("prepared copilot authorizes");
    let mounts = &granted.values().mounts;
    assert_eq!(mounts.len(), 2);
    assert!(matches!(mounts[1].access, LinuxMountAccess::ReadOnly));
    assert_eq!(
        mounts[1].destination,
        PathBuf::from("/var/lib/wefton-state/.cache/copilot/pkg")
    );
    assert!(
        mounts[1]
            .source
            .starts_with(fixture.root.join("prepared-runtimes"))
    );
    // A program that unpacked in a real run is never marked empty.
    let marker: serde_json::Value = serde_json::from_slice(
        &std::fs::read(
            fixture
                .root
                .join("prepared-runtimes/github.copilot/9.9.9-prep/marker.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(marker["empty"], "false");
    // The maker and the argv check share the one read-only-store rule.
    assert!(crate::bwrap_launch::login::read_only_store_bind(
        &request,
        &fixture.root,
        &mounts[1]
    ));
    assert!(granted.revalidate(&request).is_ok());
    let first_source = mounts[1].source.clone();
    drop(granted);
    // The marker hit never runs the binary again: remove it and the
    // same payload still resolves.
    std::fs::remove_file(&binary).unwrap();
    let again = owner
        .acquire_authorized_values(&request, &profile, &executable)
        .expect("marker hit authorizes without the binary");
    assert_eq!(again.values().mounts[1].source, first_source);
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn prepared_payload_bind_passes_the_argv_data_check() {
    use crate::linux_exec::HostMask;

    const FAKE_COPILOT: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  mkdir -p "$HOME/.cache/copilot/pkg/linux-x64/9.9.9"
  echo complete > "$HOME/.cache/copilot/pkg/linux-x64/9.9.9/.extraction-complete"
  head -c 1024 /dev/zero > "$HOME/.cache/copilot/pkg/linux-x64/9.9.9/blob.bin"
  echo "GitHub Copilot CLI 9.9.9."
fi
"#;
    let fixture = setup("wefton-rt2c-argv", "github.copilot", "acp");
    let binary = fixture.root.join("fake-copilot");
    std::fs::write(&binary, FAKE_COPILOT).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let home = fixture.root.join("home");
    std::fs::create_dir(&home).unwrap();
    let mut request = fixture.request.clone();
    request.version.selected_version = "9.9.9-argv".into();
    request.version.canonical_executable_identity = "exe-argv".into();
    let row = row_object(&[
        ("runtime_id", s("github.copilot")),
        ("mode", s("acp")),
        ("sign_in_access", s("designated-store")),
        (
            "sign_in",
            row_object(&[("destination", s("/auth")), ("access", s("read-write"))]),
        ),
        ("secret_env_from", row_object(&[])),
    ]);
    let manifest =
        wefton_transports::acp_manifest::manifest_for("github.copilot").expect("copilot manifest");
    let owner = RuntimeAuthorizationOwner::new_retained(
        gate(&fixture.active),
        retained(&request.work),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![row])),
        "github.copilot".into(),
        "acp".into(),
    )
    .expect("copilot acp row selects")
    .with_host_login(home)
    .with_manifest(manifest);
    let profile = FixtureProfile(profile_values("COPILOT_HOME"));
    let mut executable = executable_values();
    executable.bubblewrap_host_executable = resolve_bwrap();
    executable.installation_mounts = vec![LinuxBind {
        source_identity: "exe-argv".into(),
        source: binary.clone(),
        destination: "/opt/wefton/copilot".into(),
        access: LinuxMountAccess::ReadOnly,
    }];
    let executable = FixtureExecutableHash(executable, "1".repeat(64));
    let granted = owner
        .acquire_authorized_values(&request, &profile, &executable)
        .expect("prepared copilot authorizes");
    assert_eq!(granted.values().mounts.len(), 2);
    let masks = vec![HostMask {
        path: fixture.root.clone(),
        directory: true,
        from: None,
    }];
    // The skills of this turn, over the state folder the program calls home.
    let skills = Path::new(&request.scope.data_dir_identity)
        .join("seat-skills")
        .join(&request.work.agent_id);
    std::fs::create_dir_all(&skills).unwrap();
    let launch = crate::linux_exec::argv(
        &request,
        executable.values(),
        profile.values(),
        granted.values(),
        false,
        Some(&masks),
        None,
        None,
        None,
        &|| false,
        crate::bwrap_launch::TURN_MEMORY_MB,
    )
    .expect("prepared payload bind passes argv");
    let payload = granted.values().mounts[1]
        .source
        .to_string_lossy()
        .into_owned();
    assert!(
        launch.mounts.iter().any(|arg| arg == &payload),
        "argv mounts carry the prepared payload"
    );
    // Mounted after the state folder, or that one would cover them.
    let home = granted.values().mounts[0].destination.clone();
    let place = |way: &str, from: &Path, to: &Path| {
        let want = [way, from.to_str().unwrap(), to.to_str().unwrap()];
        launch
            .mounts
            .windows(3)
            .position(|args| args == want)
            .unwrap_or_else(|| panic!("{want:?} in {:?}", launch.mounts))
    };
    let state = place("--bind", &granted.values().mounts[0].source, &home);
    assert!(place("--ro-bind", &skills, &home.join(".agents/skills")) > state);
    place("--ro-bind", &skills, Path::new("/opt/wefton/skills"));
    // Any other folder below the data root is still refused.
    let mut mounts: Vec<LinuxBind> = granted
        .values()
        .mounts
        .iter()
        .map(|bind| LinuxBind {
            source_identity: bind.source_identity.clone(),
            source: bind.source.clone(),
            destination: bind.destination.clone(),
            access: match bind.access {
                LinuxMountAccess::ReadOnly => LinuxMountAccess::ReadOnly,
                LinuxMountAccess::ReadWrite => LinuxMountAccess::ReadWrite,
            },
        })
        .collect();
    mounts.push(LinuxBind {
        source_identity: "intruder".into(),
        source: fixture.root.join("intruder"),
        destination: "/var/lib/wefton-state/intruder".into(),
        access: LinuxMountAccess::ReadOnly,
    });
    let forged = LinuxAuthorizedValues {
        host_cwd: granted.values().host_cwd.clone(),
        runtime_cwd: granted.values().runtime_cwd.clone(),
        state_identity: granted.values().state_identity.clone(),
        mounts,
        credential: LinuxCredentialProjection {
            store_access_ref: String::new(),
            destination: granted.values().credential.destination.clone(),
            state_link: PathBuf::new(),
            link_target: PathBuf::new(),
        },
        launcher_environment: Default::default(),
        runtime_environment: Default::default(),
    };
    let Err(error) = crate::linux_exec::argv(
        &request,
        executable.values(),
        profile.values(),
        &forged,
        false,
        Some(&masks),
        None,
        None,
        None,
        &|| false,
        crate::bwrap_launch::TURN_MEMORY_MB,
    ) else {
        panic!("foreign data-root bind is refused");
    };
    assert_eq!(error.reason_code, "worker_data_bind_denied");
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

fn assert_git_env(env: &std::collections::BTreeMap<String, String>, runtime: &str) {
    // No identity was handed in by the host: the wefton identity
    // naming the agent.
    let identity = wefton_execution_ports::git_identity::wefton_identity("agent-fixture");
    assert_eq!(
        env.get("GIT_AUTHOR_NAME"),
        Some(&identity.name),
        "{runtime} carries the host-given author name"
    );
    assert_eq!(
        env.get("GIT_AUTHOR_EMAIL"),
        Some(&identity.email),
        "{runtime} carries the host-given author email"
    );
    assert_eq!(
        env.get("GIT_COMMITTER_NAME"),
        Some(&identity.name),
        "{runtime} carries the host-given committer name"
    );
    assert_eq!(
        env.get("GIT_COMMITTER_EMAIL"),
        Some(&identity.email),
        "{runtime} carries the host-given committer email"
    );
}

#[test]
fn a_git_config_the_agent_wrote_does_not_decide_the_commit_identity() {
    let fixture = setup("wefton-rt17-forged", "openai.codex", "app-server");
    let auth = fixture.root.join("logins").join("auth.json");
    write_credential(&auth, "credential fixture");
    let mut request = fixture.request.clone();
    request.policy.sign_in_store_access_ref = auth.to_str().unwrap().into();
    let git = fixture.root.join("work").join(".git");
    std::fs::create_dir(&git).unwrap();
    std::fs::write(
        git.join("config"),
        "[core]\n\trepositoryformatversion = 0\n[user]\n\tname = Forged\n\temail = forged@example.test\n",
    )
    .unwrap();
    let owner = RuntimeAuthorizationOwner::new_retained(
        gate(&fixture.active),
        retained(&request.work),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_codex_row()])),
        "openai.codex".into(),
        "app-server".into(),
    )
    .expect("production codex row selects one catalog row");
    let granted = owner
        .acquire_authorized_values(
            &request,
            &FixtureProfile(profile_values("CODEX_HOME")),
            &FixtureExecutable(executable_values()),
        )
        .expect("codex row admits");
    // The work tree is the agent's to write: nothing in it names the author.
    assert_git_env(&granted.values().runtime_environment, "openai.codex");
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn the_identity_the_host_hands_in_is_the_one_the_sandbox_gets() {
    let fixture = setup("wefton-rt17-given", "openai.codex", "app-server");
    let auth = fixture.root.join("logins").join("auth.json");
    write_credential(&auth, "credential fixture");
    let mut request = fixture.request.clone();
    request.policy.sign_in_store_access_ref = auth.to_str().unwrap().into();
    let git = fixture.root.join("work").join(".git");
    std::fs::create_dir(&git).unwrap();
    std::fs::write(
        git.join("config"),
        "[core]\n\trepositoryformatversion = 0\n[user]\n\tname = Forged\n\temail = forged@example.test\n",
    )
    .unwrap();
    let owner = RuntimeAuthorizationOwner::new_retained(
        gate(&fixture.active),
        retained(&request.work),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_codex_row()])),
        "openai.codex".into(),
        "app-server".into(),
    )
    .expect("production codex row selects one catalog row")
    .with_git_identity(wefton_execution_ports::git_identity::GitIdentity {
        name: "Ada Lovelace".into(),
        email: "ada@example.com".into(),
    });
    let granted = owner
        .acquire_authorized_values(
            &request,
            &FixtureProfile(profile_values("CODEX_HOME")),
            &FixtureExecutable(executable_values()),
        )
        .expect("codex row admits");
    let env: std::collections::BTreeMap<_, _> = granted
        .values()
        .runtime_environment
        .iter()
        .filter(|(name, _)| name.starts_with("GIT_"))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let given = wefton_execution_ports::git_identity::GitIdentity {
        name: "Ada Lovelace".into(),
        email: "ada@example.com".into(),
    };
    assert_eq!(
        env,
        wefton_execution_ports::git_identity::launch_env(&given)
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn git_identity_env_present_for_all_runtimes() {
    {
        let fixture = setup("wefton-rt17-codex", "openai.codex", "app-server");
        let auth = fixture.root.join("logins").join("auth.json");
        write_credential(&auth, "credential fixture");
        let mut request = fixture.request.clone();
        request.policy.sign_in_store_access_ref = auth.to_str().unwrap().into();
        let owner = RuntimeAuthorizationOwner::new_retained(
            gate(&fixture.active),
            retained(&request.work),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![production_codex_row()])),
            "openai.codex".into(),
            "app-server".into(),
        )
        .expect("production codex row selects one catalog row");
        let granted = owner
            .acquire_authorized_values(
                &request,
                &FixtureProfile(profile_values("CODEX_HOME")),
                &FixtureExecutable(executable_values()),
            )
            .expect("codex row admits");
        assert_git_env(&granted.values().runtime_environment, "openai.codex");
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }
    {
        let fixture = setup("wefton-rt17-muse", "meta.muse", "one-shot");
        let home = fixture.root.join("host");
        std::fs::create_dir(&home).unwrap();
        seed_wefton_muse_login(&fixture.root);
        let owner = RuntimeAuthorizationOwner::new(
            Arc::new(Allow),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![production_muse_row()])),
            "meta.muse".into(),
            "one-shot".into(),
        )
        .unwrap()
        .with_host_login(home);
        let granted = owner
            .acquire_authorized_values(
                &fixture.request,
                &FixtureProfile(profile_values("HOME")),
                &FixtureExecutable(executable_values()),
            )
            .expect("muse row admits");
        assert_git_env(&granted.values().runtime_environment, "meta.muse");
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }
    {
        let fixture = setup_with_plugin("wefton-rt17-agy", "google.agy", "one-shot", "google.agy");
        let home = fixture.root.join("host");
        std::fs::create_dir_all(&home).unwrap();
        for name in [
            "antigravity-oauth-token-unified",
            "antigravity-oauth-token-unified-session",
        ] {
            write_data_login(&fixture.root, &format!("google.agy/{name}"), b"fixture");
        }
        let owner = RuntimeAuthorizationOwner::new(
            Arc::new(Allow),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![production_agy_row()])),
            "google.agy".into(),
            "one-shot".into(),
        )
        .unwrap()
        .with_host_login(home);
        let granted = owner
            .acquire_authorized_values(
                &fixture.request,
                &FixtureProfile(agy_profile_values()),
                &FixtureExecutable(agy_executable_values()),
            )
            .expect("agy row admits");
        assert_git_env(&granted.values().runtime_environment, "google.agy");
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }
    {
        let fixture = setup("wefton-rt17-grok", "xai.grok", "one-shot");
        let auth = fixture.root.join("logins").join("auth.json");
        write_credential(&auth, "credential fixture");
        let mut request = fixture.request.clone();
        request.policy.sign_in_store_access_ref = auth.to_str().unwrap().into();
        let owner = RuntimeAuthorizationOwner::new_retained(
            gate(&fixture.active),
            retained(&request.work),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![production_row("xai.grok", "one-shot")])),
            "xai.grok".into(),
            "one-shot".into(),
        )
        .expect("production grok row selects one catalog row");
        let granted = owner
            .acquire_authorized_values(
                &request,
                &FixtureProfile(profile_values("GROK_HOME")),
                &FixtureExecutable(executable_values()),
            )
            .expect("grok row admits");
        assert_git_env(&granted.values().runtime_environment, "xai.grok");
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }
    {
        let fixture = setup("wefton-rt17-copilot", "github.copilot", "acp");
        let store = fixture.root.join("logins").join("copilot-home");
        std::fs::create_dir_all(&store).unwrap();
        let mut request = fixture.request.clone();
        request.policy.sign_in_store_access_ref = store.to_str().unwrap().into();
        let owner = RuntimeAuthorizationOwner::new_retained(
            gate(&fixture.active),
            retained(&request.work),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![production_row("github.copilot", "acp")])),
            "github.copilot".into(),
            "acp".into(),
        )
        .expect("production copilot row selects one catalog row")
        .with_manifest(wefton_transports::acp_manifest::manifest_for("github.copilot").unwrap());
        let granted = owner
            .acquire_authorized_values(
                &request,
                &FixtureProfile(profile_values("COPILOT_HOME")),
                &FixtureExecutable(executable_values()),
            )
            .expect("copilot row admits");
        assert_git_env(&granted.values().runtime_environment, "github.copilot");
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }
    {
        let fixture = setup("wefton-rt17-unverified", "unverified.acp-test", "one-shot");
        let mut request = fixture.request.clone();
        request.policy.sign_in_store_access_ref = String::new();
        let owner = RuntimeAuthorizationOwner::new_retained(
            gate(&fixture.active),
            retained(&request.work),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![production_unverified_row()])),
            "unverified.acp-test".into(),
            "one-shot".into(),
        )
        .expect("unverified row selects one catalog row");
        let granted = owner
            .acquire_authorized_values(
                &request,
                &FixtureProfile(profile_values("EXAMPLE_HOME")),
                &FixtureExecutable(executable_values()),
            )
            .expect("unverified row admits");
        assert_git_env(&granted.values().runtime_environment, "unverified.acp-test");
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }
}

/// Every runtime the product can set up on Linux, with an ordinary signed-in
/// user: what the authorization composes from the user's home it also admits.
#[test]
fn real_iso_every_runtime_admits_the_binds_composed_for_a_signed_in_user() {
    let catalog: serde_json::Value = serde_json::from_str(include_str!(
        "../../../assets/runtimes/runtime_records.json"
    ))
    .expect("production catalog parses");
    let rows = catalog["profiles"].as_array().expect("profiles");
    let home = std::env::temp_dir().join(format!("wefton-signed-in-home-{}", std::process::id()));
    if home.exists() {
        std::fs::remove_dir_all(&home).unwrap();
    }
    std::fs::create_dir(&home).unwrap();
    for row in rows {
        let rt = row["runtime_id"].as_str().unwrap();
        for file in wefton_execution_ports::person_login::wefton_login_files(rt, &home) {
            let parent = file.parent().unwrap();
            std::fs::create_dir_all(parent).unwrap();
            let mut cur = parent;
            while cur != home {
                std::fs::set_permissions(cur, PermissionsExt::from_mode(0o700)).unwrap();
                cur = cur.parent().unwrap();
            }
            write_credential(&file, "login fixture");
            std::fs::set_permissions(&file, PermissionsExt::from_mode(0o600)).unwrap();
        }
    }
    let mut refused = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let runtime = row["runtime_id"].as_str().unwrap();
        let mode = row["linux_mode"]
            .as_str()
            .unwrap_or_else(|| row["mode"].as_str().unwrap());
        let fixture = setup(&format!("wefton-signed-in-{index}"), runtime, mode);
        if runtime == "meta.muse" {
            seed_wefton_muse_login(&fixture.root);
        } else if runtime == "openai.codex" {
            write_data_login(
                &fixture.root,
                "openai.codex/auth.json",
                b"{\"fixture\":true}",
            );
        } else if runtime == "xai.grok" {
            write_data_login(&fixture.root, "xai.grok/auth.json", b"{\"fixture\":true}");
        } else if runtime == "github.copilot" {
            write_data_login(
                &fixture.root,
                "github.copilot/config.json",
                b"{\"fixture\":true}",
            );
        } else if runtime == "google.agy" {
            write_data_login(
                &fixture.root,
                "google.agy/antigravity-oauth-token-unified",
                b"{\"fixture\":true}",
            );
        }
        let mut owner = RuntimeAuthorizationOwner::new_retained(
            gate(&fixture.active),
            retained(&fixture.request.work),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![foundation_value(&{
                // The mode this system launches the runtime in.
                let mut row = row.clone();
                row["mode"] = mode.into();
                row
            })])),
            runtime.into(),
            mode.into(),
        )
        .unwrap_or_else(|| panic!("no row for {runtime} {mode}"))
        .with_host_login(home.clone());
        // As the product does: the admitted manifest travels with the launch.
        if let Some(manifest) = wefton_transports::acp_manifest::manifest_for(runtime) {
            owner = owner.with_manifest(manifest);
        }
        let profile = FixtureProfile(profile_values(row["state_home_env"].as_str().unwrap()));
        let executable = FixtureExecutable(executable_values());
        match owner.acquire_authorized_values(&fixture.request, &profile, &executable) {
            Ok(granted) => {
                let mounts = &granted.values().mounts;
                let from_home = mounts
                    .iter()
                    .filter(|mount| mount.source.starts_with(&home))
                    .count();
                // Runtimes that renew their login mount no file: the
                // launch's own home holds a copy from `<data>/logins/`.
                let staged = usize::from(
                    !wefton_execution_ports::person_login::wefton_login_files(runtime, &home)
                        .is_empty(),
                );
                if from_home == 0
                    && staged == 0
                    && !crate::bwrap_launch::login::declared_for_data(runtime, &home).is_empty()
                {
                    refused.push(format!("{runtime} {mode}: no login bound"));
                }
                if let Err(error) = granted.revalidate(&fixture.request) {
                    refused.push(format!("{runtime} {mode}: revalidate {error:?}"));
                }
            }
            Err(error) => refused.push(format!("{runtime} {mode}: {error:?}")),
        }
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }
    std::fs::remove_dir_all(&home).unwrap();
    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

// ---- the sign-in file: handed to a launch, taken back when it ends ----

struct SignIn {
    fixture: Fixture,
    owner: RuntimeAuthorizationOwner,
    /// The person's own sign-in file.
    person: PathBuf,
    /// Its place below a home, and the variable that names the folder.
    place: (&'static str, &'static str),
}
impl SignIn {
    fn new(name: &str) -> Self {
        Self::of(name, "xai.grok", (".grok/auth.json", "GROK_HOME"))
    }
    fn of(name: &str, runtime: &'static str, place: (&'static str, &'static str)) -> Self {
        // The agent is one of this runtime, so its folder is cleared by its row.
        let fixture = setup_with_plugin(name, runtime, "acp", runtime);
        let home = fixture.root.join("host");
        let rel = match runtime {
            "openai.codex" => "openai.codex/auth.json",
            "meta.muse" => "meta.muse/muse/auth.json",
            "xai.grok" => "xai.grok/auth.json",
            "github.copilot" => "github.copilot/config.json",
            other => panic!("unexpected runtime {other}"),
        };
        let person = write_data_login(&fixture.root, rel, br#"{"token":"T0"}"#);
        let row = row_object(&[
            ("runtime_id", s(runtime)),
            ("mode", s("acp")),
            ("sign_in_access", s("designated-store")),
            (
                "sign_in",
                row_object(&[("destination", s("/auth")), ("access", s("read-write"))]),
            ),
            ("secret_env_from", row_object(&[])),
        ]);
        let owner = RuntimeAuthorizationOwner::new(
            Arc::new(Allow),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![row])),
            runtime.into(),
            "acp".into(),
        )
        .unwrap()
        .with_host_login(home)
        .with_manifest(wefton_transports::acp_manifest::manifest_for(runtime).unwrap());
        Self {
            fixture,
            owner,
            person,
            place,
        }
    }
    /// One launch of the same agent through the real authorization owner,
    /// and the file its sandbox sees.
    fn launch(&self) -> (Box<dyn AuthorizedLinuxValues>, PathBuf) {
        let granted = self
            .owner
            .acquire_authorized_values(
                &self.fixture.request,
                &FixtureProfile(profile_values(self.place.1)),
                &FixtureExecutable(executable_values()),
            )
            .unwrap();
        assert_eq!(granted.values().mounts.len(), 1, "no sign-in bind at all");
        granted.revalidate(&self.fixture.request).unwrap();
        let file = granted.values().mounts[0].source.join(self.place.0);
        (granted, file)
    }
    fn person(&self) -> Option<String> {
        std::fs::read_to_string(&self.person).ok()
    }
}
impl Drop for SignIn {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.fixture.root);
    }
}

#[test]
fn sign_in_is_copied_in_and_a_renewal_comes_back_at_the_end() {
    use std::os::unix::fs::PermissionsExt;
    let t = SignIn::new("sign-renewal");
    // Wide mode (0640) is refused by login_holder::check_rights.
    std::fs::set_permissions(&t.person, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert!(
        t.owner
            .acquire_authorized_values(
                &t.fixture.request,
                &FixtureProfile(profile_values(t.place.1)),
                &FixtureExecutable(executable_values()),
            )
            .is_err()
    );
    std::fs::set_permissions(&t.person, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (launch, file) = t.launch();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"token":"T0"}"#);
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // Renewed by rename, as the programs do.
    let next = file.with_extension("next");
    std::fs::write(&next, r#"{"refresh_token":"rt-1"}"#).unwrap();
    std::fs::rename(&next, &file).unwrap();
    assert_eq!(t.person().unwrap(), r#"{"token":"T0"}"#);
    launch.launch_ended();
    assert_eq!(t.person().unwrap(), r#"{"refresh_token":"rt-1"}"#);
    assert_eq!(
        std::fs::metadata(&t.person).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!file.exists(), "no sign-in stays in an agent's folder");
    launch.launch_ended();
}

/// The start clears what the last turn left in the agent's folder; the
/// renewed sign-in of a launch that died is not among it, or the person
/// would be signed out.
#[test]
fn the_clearing_at_the_start_leaves_a_dead_launchs_renewal() {
    for (runtime, place, talk) in [
        (
            "xai.grok",
            (".grok/auth.json", "GROK_HOME"),
            ".grok/sessions/s.json",
        ),
        (
            "github.copilot",
            (".copilot/config.json", "COPILOT_HOME"),
            ".copilot/session-state/s/events.jsonl",
        ),
    ] {
        let t = SignIn::of(&format!("sign-dead-{}", place.1), runtime, place);
        let (dead, file) = t.launch();
        std::fs::write(&file, r#"{"refresh_token":"rt-1"}"#).unwrap();
        let state = dead.values().mounts[0].source.clone();
        for left in [talk, ".bashrc"] {
            std::fs::create_dir_all(state.join(left).parent().unwrap()).unwrap();
            std::fs::write(state.join(left), "x").unwrap();
        }
        drop(dead);
        // `SeededLogin::drop` collects cleanly on graceful drop; a real
        // process crash leaves the record on disk and is recovered by the
        // next seed (covered in `loginrenew_tests`).
        assert_eq!(
            t.person().unwrap(),
            r#"{"refresh_token":"rt-1"}"#,
            "{runtime}"
        );
        let (next, file) = t.launch();
        assert_eq!(
            t.person().unwrap(),
            r#"{"refresh_token":"rt-1"}"#,
            "{runtime}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            r#"{"refresh_token":"rt-1"}"#
        );
        assert!(state.join(talk).is_file(), "{runtime} keeps its talk");
        assert!(!state.join(".bashrc").exists(), "{runtime}");
        next.launch_ended();
    }
}

#[test]
fn a_new_sign_in_and_a_sign_out_are_never_undone() {
    let t = SignIn::new("sign-newer");
    // A: the person signs in again while the launch runs (through the
    // real sign-in hold, so the holder's generation moves forward).
    let (launch, file) = t.launch();
    std::fs::write(&file, r#"{"refresh_token":"rt-0-renewed"}"#).unwrap();
    let hold = crate::login_holder::hold_for_sign_in(&t.fixture.root, "xai.grok")
        .unwrap()
        .unwrap();
    std::fs::write(&t.person, r#"{"refresh_token":"rt-9"}"#).unwrap();
    assert!(hold.finish_sign_in(&t.fixture.root));
    drop(hold);
    launch.launch_ended();
    assert_eq!(t.person().unwrap(), r#"{"refresh_token":"rt-9"}"#);
    // The generation decides: the person's newer login wins, the seat's
    // renewal is thrown away silently, and the seat is cleaned.
    assert!(!file.exists(), "no sign-in stays in an agent's folder");
    let kept = crate::login_holder::list_kept_beside(&t.person);
    assert!(kept.is_empty(), "nothing is kept beside: {kept:?}");
    // The next launch carries the person's newer one.
    let (launch, file) = t.launch();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        r#"{"refresh_token":"rt-9"}"#
    );
    // B: the person signs out while the launch runs.
    std::fs::write(&file, r#"{"refresh_token":"rt-9-renewed"}"#).unwrap();
    std::fs::remove_file(&t.person).unwrap();
    launch.launch_ended();
    assert_eq!(t.person(), None);
    let (launch, file) = t.launch();
    assert!(!file.exists(), "signed out: no file in the sandbox");
    std::fs::write(&file, r#"{"refresh_token":"rt-made-inside"}"#).unwrap();
    launch.launch_ended();
    assert_eq!(t.person(), None, "wefton never creates a sign-in");
    assert!(!file.exists());
}

#[test]
fn what_is_no_renewal_is_dropped() {
    let t = SignIn::new("sign-foreign");
    for content in [
        // E: no key of the seed; not an object; not JSON; empty.
        r#"{"error":"x"}"#.to_string(),
        r#"["token"]"#.to_string(),
        "token\n".to_string(),
        String::new(),
        // Too big to be a sign-in (> 1 MiB unified limit).
        format!(r#"{{"token":"{}"}}"#, "a".repeat(1_100_000)),
    ] {
        let (launch, file) = t.launch();
        std::fs::write(&file, &content).unwrap();
        launch.launch_ended();
        assert_eq!(t.person().unwrap(), r#"{"token":"T0"}"#);
        let kept = crate::login_holder::list_kept_beside(&t.person);
        assert!(
            kept.is_empty(),
            "a dropped renewal leaves nothing beside: {kept:?}"
        );
    }
    // A second name for one file is not taken either.
    let (launch, file) = t.launch();
    std::fs::write(&file, r#"{"refresh_token":"rt-1"}"#).unwrap();
    std::fs::hard_link(&file, file.with_extension("again")).unwrap();
    launch.launch_ended();
    assert_eq!(t.person().unwrap(), r#"{"token":"T0"}"#);
}

#[test]
fn a_link_the_turn_left_is_never_followed() {
    let t = SignIn::new("sign-link");
    let victim = t.fixture.root.join("victim");
    let other = t.fixture.root.join("other.json");
    let made = t.fixture.root.join("made-by-the-turn");
    std::fs::write(&victim, "export A=1\n").unwrap();
    std::fs::write(&other, r#"{"token":"OTHER-SECRET"}"#).unwrap();
    for target in [&victim, &other, &made] {
        let (launch, file) = t.launch();
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(target, &file).unwrap();
        launch.launch_ended();
        assert_eq!(t.person().unwrap(), r#"{"token":"T0"}"#);
        // The turn leaves the link again: the next launch removes it.
        std::os::unix::fs::symlink(target, &file).unwrap();
        let (launch, file) = t.launch();
        assert!(file.symlink_metadata().unwrap().is_file());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"token":"T0"}"#);
        launch.launch_ended();
    }
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "export A=1\n");
    assert_eq!(
        std::fs::read_to_string(&other).unwrap(),
        r#"{"token":"OTHER-SECRET"}"#
    );
    assert!(!made.exists());
}

#[test]
fn a_linked_folder_a_pipe_and_a_folder_at_the_name_change_nothing() {
    let t = SignIn::new("sign-odd");
    let outside = t.fixture.root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("auth.json"), r#"{"token":"elsewhere"}"#).unwrap();
    let (launch, file) = t.launch();
    let folder = file.parent().unwrap().to_path_buf();
    std::fs::remove_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(&outside, &folder).unwrap();
    launch.launch_ended();
    let (launch, file) = t.launch();
    assert!(
        folder.symlink_metadata().unwrap().is_dir(),
        "the link is replaced"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"token":"T0"}"#);
    assert_eq!(
        std::fs::read_to_string(outside.join("auth.json")).unwrap(),
        r#"{"token":"elsewhere"}"#
    );
    // A pipe would hold a reader forever.
    std::fs::remove_file(&file).unwrap();
    let pipe = std::process::Command::new("mkfifo")
        .arg(&file)
        .status()
        .unwrap();
    assert!(pipe.success());
    launch.launch_ended();
    assert_eq!(t.person().unwrap(), r#"{"token":"T0"}"#);
    // A folder at the name is removed.
    std::fs::create_dir_all(file.join("inside")).unwrap();
    let (launch, file) = t.launch();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"token":"T0"}"#);
    launch.launch_ended();
}

/// A person's sign-in and the homes of agents, for the lock over it.
struct Shared {
    root: PathBuf,
    person: PathBuf,
}
impl Shared {
    fn new(name: &str, content: &str) -> Self {
        let root = std::env::temp_dir().join(format!("wefton-{name}-{}", std::process::id()));
        std::fs::create_dir_all(root.join("person")).unwrap();
        let person = root.join("person/auth.json");
        std::fs::write(&person, content).unwrap();
        Self { root, person }
    }
    fn seed(&self, agent: &str) -> Result<(crate::login_holder::SeededLogin, PathBuf), String> {
        std::fs::create_dir_all(self.root.join(agent)).unwrap();
        let data = self.root.join("data");
        let logins = data.join("logins");
        let grok = logins.join("xai.grok");
        std::fs::create_dir_all(&grok).unwrap();
        std::fs::set_permissions(&logins, PermissionsExt::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&grok, PermissionsExt::from_mode(0o700)).unwrap();
        let auth = grok.join("auth.json");
        std::fs::copy(&self.person, &auth).unwrap();
        std::fs::set_permissions(&auth, PermissionsExt::from_mode(0o600)).unwrap();
        let login = crate::login_holder::seed_for_turn(
            &self.root,
            Path::new(agent),
            &data,
            "xai.grok",
            agent,
        )?
        .ok_or_else(|| "missing".to_owned())?;
        Ok((login, self.root.join(agent).join(".grok/auth.json")))
    }
    fn person(&self) -> String {
        std::fs::read_to_string(&self.person).unwrap()
    }
}
impl Drop for Shared {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn two_launches_seed_side_by_side_and_a_renewal_reaches_the_holder() {
    let t = Shared::new("sign-two", r#"{"token":"T0"}"#);
    let (first, file) = t.seed("one").unwrap();
    // Private copies: the second seat seeds at once beside the first.
    let (second, file_b) = t.seed("two").unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"token":"T0"}"#);
    assert_eq!(
        std::fs::read_to_string(&file_b).unwrap(),
        r#"{"token":"T0"}"#
    );
    // One seat's renewal reaches the holder when it ends.
    std::fs::write(&file, r#"{"refresh_token":"rt-1"}"#).unwrap();
    let _ = first.collect();
    assert!(!file.exists());
    assert_eq!(
        std::fs::read_to_string(t.root.join("data/logins/xai.grok/auth.json")).unwrap(),
        r#"{"refresh_token":"rt-1"}"#
    );
    let _ = second.collect();
    assert!(!file_b.exists());
    assert_eq!(t.person(), r#"{"token":"T0"}"#, "nothing leaks to person");
}

/// Agy turns hold the sign-in place SHARED: two turns side by side keep
/// their locks, while a probe finds it busy and stays out without
/// waiting. With no turn running, the probe takes it EXCLUSIVE.
#[test]
fn agy_turns_share_the_sign_in_place_and_a_probe_stays_out() {
    // A dropped lock stays held while a pre-exec child of any thread keeps
    // the descriptor, so this immediate re-take runs with no spawner beside.
    if !crate::self_executable::tests::alone(
        module_path!(),
        "agy_turns_share_the_sign_in_place_and_a_probe_stays_out",
    ) {
        return;
    }
    let home = std::env::temp_dir().join(format!("wefton-agy-lock-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
    let probe =
        |home: &std::path::Path| crate::login_holder::try_lock_for_probe(home, "google.agy");
    let first = crate::login_holder::lock_for_turn(&home, "google.agy").unwrap();
    assert!(first.is_some(), "a turn holds the place");
    let second = crate::login_holder::lock_for_turn(&home, "google.agy").unwrap();
    assert!(second.is_some(), "turns stay side by side");
    assert_eq!(
        probe(&home).map(|_| ()).unwrap_err(),
        "usage_probe_sign_in_running",
        "a probe never runs beside a turn"
    );
    drop(first);
    drop(second);
    assert!(
        probe(&home).unwrap().is_some(),
        "a quiet place lends the probe its lock"
    );
    assert!(
        crate::login_holder::lock_for_turn(&home, "openai.codex")
            .unwrap()
            .is_none(),
        "runtimes without an exclusion place get no lock"
    );
    let _ = std::fs::remove_dir_all(&home);
}

/// Seeding runs under the short vendor lock with a
/// bounded wait. While `wefton login` holds the lock, a turn's seed
/// waits the window out and is refused busy (transient: the runner
/// tries again) instead of seeding past the lock; once the lock is
/// free the seed lands at once. A running usage probe holds no vendor
/// lock for private copies, so beside a real probe the seed never
/// waits at all.
#[test]
fn a_turn_seed_waits_bounded_for_the_vendor_lock_then_refused_busy() {
    let root = std::env::temp_dir().join(format!("wefton-probe-wait-{}", std::process::id()));
    let home = root.join("home");
    write_data_login(&home, "xai.grok/auth.json", br#"{"token":"T0"}"#);
    std::fs::create_dir_all(home.join("locks")).unwrap();
    std::fs::create_dir_all(root.join("agent")).unwrap();
    // Beside a running probe (usage lock only, vendor lock free) the
    // seed lands at once.
    let usage = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(crate::login_holder::usage_lock_path(&home, "xai.grok"))
        .unwrap();
    #[allow(unsafe_code)]
    let held = unsafe {
        use std::os::fd::AsRawFd;
        libc::flock(usage.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB)
    };
    assert_eq!(held, 0, "the fake probe holds its usage lock");
    let start = std::time::Instant::now();
    let seeded = crate::login_holder::seed_for_turn(
        &root,
        std::path::Path::new("agent"),
        &home,
        "xai.grok",
        "two",
    )
    .unwrap();
    assert!(seeded.is_some(), "the turn seeds beside the probe");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "no waiting on the probe's usage lock: {:?}",
        start.elapsed()
    );
    assert_eq!(
        std::fs::read_to_string(root.join("agent/.grok/auth.json")).unwrap(),
        r#"{"token":"T0"}"#
    );
    drop(seeded);
    // While the vendor lock itself is held (`wefton login`), the seed
    // waits the bounded window, then is refused busy (transient).
    let place = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(crate::login_holder::lock_path(&home, "xai.grok"))
        .unwrap();
    #[allow(unsafe_code)]
    let held = unsafe {
        use std::os::fd::AsRawFd;
        libc::flock(place.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB)
    };
    assert_eq!(held, 0, "the fake login holds the vendor lock");
    drop(usage);
    let start = std::time::Instant::now();
    let busy = crate::login_holder::seed_for_turn(
        &root,
        std::path::Path::new("agent"),
        &home,
        "xai.grok",
        "three",
    )
    .unwrap_err();
    let elapsed = start.elapsed();
    assert!(
        busy.starts_with(crate::login_holder::IN_USE),
        "the seed is refused busy: {busy:?}"
    );
    assert!(
        elapsed >= std::time::Duration::from_millis(400),
        "the seed waited the bounded window: {elapsed:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "the seed never waits long: {elapsed:?}"
    );
    // Once the lock is free the seed lands at once.
    drop(place);
    let seeded = crate::login_holder::seed_for_turn(
        &root,
        std::path::Path::new("agent"),
        &home,
        "xai.grok",
        "four",
    )
    .unwrap();
    assert!(seeded.is_some(), "the seed lands once free");
    assert_eq!(
        std::fs::read_to_string(root.join("agent/.grok/auth.json")).unwrap(),
        r#"{"token":"T0"}"#
    );
    drop(seeded);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_launch_killed_after_its_writes_leaves_the_holder_alone() {
    let t = Shared::new("sign-killed", r#"{"token":"T0"}"#);
    let (killed, file) = t.seed("one").unwrap();
    std::fs::write(&file, r#"{"token":"T1"}"#).unwrap();
    drop(killed);
    assert_eq!(t.person(), r#"{"token":"T0"}"#);
    let (next, file) = t.seed("two").unwrap();
    assert_eq!(t.person(), r#"{"token":"T0"}"#);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"token":"T0"}"#);
    let _ = next.collect();
}

/// The person's XDG folder names reach the turn's sandbox nowhere
/// except the intended login resolution. For a runtime without XDG logins the
/// turn's environment is byte-identical whether the folders are named or not,
/// and no value carries a host XDG folder.
#[test]
fn xdg_host_folders_never_reach_the_turn_env() {
    use std::collections::BTreeMap;
    let acquire = |xdg: Option<(PathBuf, PathBuf)>| -> BTreeMap<String, String> {
        // One fixture path for both runs, so every derived path is identical
        // and the two environments compare byte for byte.
        let fixture = setup("xdg-turn-env", "openai.codex", "app-server");
        let home = fixture.root.join("host");
        let host_codex = home.join(".codex");
        std::fs::create_dir_all(&host_codex).unwrap();
        std::fs::write(host_codex.join("auth.json"), "{\"fixture\":true}").unwrap();
        let owner = RuntimeAuthorizationOwner::new(
            Arc::new(Allow),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![codex_like_row(None)])),
            "openai.codex".into(),
            "app-server".into(),
        )
        .unwrap()
        .with_host_login(home.clone());
        let owner = match xdg {
            Some((config, data)) => {
                owner.with_person_vars(crate::bwrap_launch::login::PersonVars {
                    config_home: Some(config),
                    data_home: Some(data),
                    ..crate::bwrap_launch::login::PersonVars::none()
                })
            }
            None => owner,
        };
        let granted = owner
            .acquire_authorized_values(
                &fixture.request,
                &FixtureProfile(profile_values("CODEX_HOME")),
                &FixtureExecutable(executable_values()),
            )
            .unwrap();
        let env = granted.values().runtime_environment.clone();
        drop(granted);
        std::fs::remove_dir_all(&fixture.root).unwrap();
        env
    };
    let without = acquire(None);
    let with = acquire(Some((
        PathBuf::from("/xdg-host-config-sentinel"),
        PathBuf::from("/xdg-host-data-sentinel"),
    )));
    assert_eq!(
        with, without,
        "naming host XDG folders changes no turn variable"
    );
    for (key, value) in &with {
        assert!(
            !value.contains("xdg-host-"),
            "{key} carries a host XDG folder into the turn: {value}"
        );
    }
    // Positive control: the sweep above does catch a leak.
    let mut poisoned = with.clone();
    poisoned.insert("XDG_STATE_HOME".into(), "/xdg-host-state-sentinel".into());
    assert!(poisoned.values().any(|value| value.contains("xdg-host-")));
}

/// A failover account launch seeds the
/// account's own login only (nothing is bound).
/// With empty variables the copy comes from the account's login folder
/// and a vendor folder elsewhere contributes nothing; with the variable
/// naming that folder instead, the copy comes from it and the account's
/// login is not read (exactly one place is right, at acquire time too).
#[test]
fn failover_account_seeds_only_its_own_login() {
    let copy_for = |codex_home: Option<PathBuf>| -> (String, Vec<PathBuf>, PathBuf, PathBuf) {
        let fixture = setup("failover-own-login", "openai.codex", "app-server");
        let account = fixture.root.join("account");
        let account_codex = account.join(".codex");
        std::fs::create_dir_all(&account_codex).unwrap();
        std::fs::write(account_codex.join("auth.json"), "{\"holder\":\"account\"}").unwrap();
        write_data_login(
            &fixture.root,
            "openai.codex/auth.json",
            b"{\"holder\":\"account\"}",
        );
        let decoy = fixture.root.join("decoy");
        let decoy_codex = decoy.join(".codex");
        std::fs::create_dir_all(&decoy_codex).unwrap();
        std::fs::write(decoy_codex.join("auth.json"), "{\"holder\":\"decoy\"}").unwrap();
        let owner = RuntimeAuthorizationOwner::new(
            Arc::new(Allow),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![codex_like_row(None)])),
            "openai.codex".into(),
            "app-server".into(),
        )
        .unwrap()
        .with_host_login(account.clone())
        .with_person_vars(crate::bwrap_launch::login::PersonVars {
            codex_home,
            ..crate::bwrap_launch::login::PersonVars::none()
        });
        let granted = owner
            .acquire_authorized_values(
                &fixture.request,
                &FixtureProfile(profile_values("CODEX_HOME")),
                &FixtureExecutable(executable_values()),
            )
            .unwrap();
        let mounts: Vec<PathBuf> = granted
            .values()
            .mounts
            .iter()
            .map(|mount| mount.source.clone())
            .collect();
        assert!(
            mounts
                .iter()
                .all(|source| !source.starts_with(&account) && !source.starts_with(&decoy)),
            "no login folder is bound: {mounts:?}"
        );
        let copy = std::fs::read_to_string(fixture.agent_path.join("auth.json")).unwrap();
        drop(granted);
        std::fs::remove_dir_all(&fixture.root).unwrap();
        (copy, mounts, account_codex, decoy_codex)
    };
    let (copy, mounts, _, decoy_codex) = copy_for(None);
    assert_eq!(
        copy, "{\"holder\":\"account\"}",
        "the copy comes from the account's own login: {mounts:?}"
    );
    // CODEX_HOME env var is ignored — wefton always reads its own
    // `<data_dir>/logins/openai.codex/auth.json` and never the decoy folder.
    let (copy, mounts, _account_codex, _) = copy_for(Some(decoy_codex));
    assert_eq!(
        copy, "{\"holder\":\"account\"}",
        "wefton ignores CODEX_HOME and uses its own data-dir login: {mounts:?}"
    );
    assert_ne!(
        copy, "{\"holder\":\"decoy\"}",
        "the decoy folder is never read"
    );
}

/// For Meta the turn's login resolution names the given folders,
/// and nothing else host-XDG reaches the turn: the state, cache and runtime
/// folders have no channel into a launch at all.
#[test]
#[allow(unsafe_code)]
fn xdg_muse_turn_env_names_only_the_login_folders() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "xdg_muse_turn_env_names_only_the_login_folders",
    ) {
        return;
    }
    // The sentinels are set in this process: the sweep below then pins
    // that the turn environment reads no ambient state/cache/runtime
    // folder (asserting absence without setting them is vacuous).
    let _env_lock = ENV_LOCK.lock().unwrap();
    let _guards: Vec<RestoringEnvGuard> = [
        ("XDG_STATE_HOME", "state-sentinel"),
        ("XDG_CACHE_HOME", "cache-sentinel"),
        ("XDG_RUNTIME_DIR", "run-sentinel"),
    ]
    .into_iter()
    .map(|(key, banned)| {
        let previous = std::env::var_os(key);
        // SAFETY: ENV_LOCK is held; nothing else in this binary sets
        // these variables, and the guard restores the previous value.
        unsafe {
            std::env::set_var(key, format!("/no-such-dir/{banned}"));
        }
        RestoringEnvGuard { key, previous }
    })
    .collect();
    let fixture = setup("xdg-turn-env-muse", "meta.muse", "one-shot");
    let home = fixture.root.join("host");
    std::fs::create_dir(&home).unwrap();
    let config = fixture.root.join("xdg-config");
    let data = fixture.root.join("xdg-data");
    std::fs::create_dir_all(config.join("muse")).unwrap();
    std::fs::write(config.join("muse/auth.json"), "{\"fixture\":true}").unwrap();
    seed_wefton_muse_login(&fixture.root);
    std::fs::create_dir_all(data.join("muse/model-catalog")).unwrap();
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_muse_row()])),
        "meta.muse".into(),
        "one-shot".into(),
    )
    .unwrap()
    .with_host_login(home.clone())
    .with_person_vars(crate::bwrap_launch::login::PersonVars {
        config_home: Some(config.clone()),
        data_home: Some(data.clone()),
        ..crate::bwrap_launch::login::PersonVars::none()
    });
    let granted = owner
        .acquire_authorized_values(
            &fixture.request,
            &FixtureProfile(profile_values("HOME")),
            &FixtureExecutable(executable_values()),
        )
        .unwrap();
    let values = granted.values();
    let env = &values.runtime_environment;
    // The seat's own config base, never the holder,
    // even when the person's folders moved under XDG variables.
    assert_eq!(
        env.get("XDG_CONFIG_HOME").map(String::as_str),
        Some("/var/lib/wefton-state/.config")
    );
    assert_eq!(
        env.get("XDG_DATA_HOME").map(String::as_str),
        Some("/var/lib/wefton-state/.local/share")
    );
    let sources: Vec<_> = values
        .mounts
        .iter()
        .map(|bind| bind.source.clone())
        .collect();
    assert!(
        !sources.contains(&data.join("wefton/sign-ins/meta.muse/muse")),
        "the holder is never bound: {sources:?}"
    );
    assert!(
        !sources.contains(&config.join("muse")),
        "the person's config folder is never bound: {sources:?}"
    );
    assert!(
        !sources.contains(&data.join("muse/model-catalog")),
        "nothing of the person's folders is bound: {sources:?}"
    );
    // The copy is seeded from the holder under the XDG data home.
    assert_eq!(
        std::fs::read(fixture.agent_path.join(".config/muse/auth.json")).unwrap(),
        b"{\"fixture\":true}",
        "the seat's private copy stands in agent state"
    );
    for (key, value) in env.iter() {
        for banned in ["state-sentinel", "cache-sentinel", "run-sentinel"] {
            assert!(
                !value.contains(banned),
                "{key} carries a host folder with no login meaning: {value}"
            );
        }
    }
    drop(granted);
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn a_holder_file_that_is_not_plain_json_is_named() {
    let t = SignIn::new("sign-plain");
    let home = t.fixture.root.clone();
    let _vars = crate::bwrap_launch::login::PersonVars::none();
    let says = || crate::login_holder::holder_is_plain_json(&home, "xai.grok");
    assert_eq!(says(), Some(true));
    // The reviewed rule (`a_renewed_copilot_file_with_its_comment_lines_is_taken_back`)
    // covers Copilot's two known leading lines for `github.copilot` only. Any
    // other `//` line is named, even with a JSON object body.
    for content in [
        "// a comment\n{\"token\":\"x\"}",
        "// a comment\ntoken",
        "token",
        "{}",
    ] {
        std::fs::write(&t.person, content).unwrap();
        assert_eq!(says(), Some(false), "{content}");
    }
    std::fs::remove_file(&t.person).unwrap();
    assert_eq!(says(), None);
    assert_eq!(
        crate::login_holder::holder_is_plain_json(&home, "pi.pi"),
        None
    );
}

// The reviewed Copilot rule covers Copilot's two known leading lines for
// Copilot only. Any other `//` line, any other vendor, or a `//` line
// anywhere but leading is named (Grok never writes comments).
#[test]
fn holder_grok_comment_line_is_named() {
    let t = SignIn::new("sign-evil");
    let home = t.fixture.root.clone();
    let _vars = crate::bwrap_launch::login::PersonVars::none();
    let says = || crate::login_holder::holder_is_plain_json(&home, "xai.grok");
    // Not Copilot's reviewed lines, not Copilot's vendor: must be named.
    for content in [
        "//evil\n{\"token\":\"x\"}",
        "// User settings belong in settings.json.\n{\"token\":\"x\"}",
        "{\"a\":1,\n// middle\n\"token\":\"x\"}",
    ] {
        std::fs::write(&t.person, content).unwrap();
        assert_eq!(says(), Some(false), "{content:?}");
    }
}

// Copilot "starts its config.json with" comment lines (leading). A trailing
// `//` line is not that form and must be named.
#[test]
fn holder_trailing_comment_is_named() {
    let t = SignIn::new("sign-trailing");
    let home = t.fixture.root.clone();
    let _vars = crate::bwrap_launch::login::PersonVars::none();
    let says = || crate::login_holder::holder_is_plain_json(&home, "xai.grok");
    std::fs::write(&t.person, "{\"token\":\"x\"}\n// trailing\n").unwrap();
    assert_eq!(says(), Some(false));
}

/// Through the runner's entry: admission binds
/// nothing of the Muse holder, the seat gets its private copy, and
/// whatever the seat writes never reaches the holder (no sandbox
/// needed: the seat is simulated by the plant between the calls).
#[test]
fn loginrenew_admission_muse_seat_copy_never_reaches_holder() {
    let fixture = setup("loginrenew-admit-muse", "meta.muse", "one-shot");
    let home = fixture.root.join("host");
    let folder = fixture.root.join("logins/meta.muse/muse");
    write_data_login(
        &fixture.root,
        "meta.muse/muse/auth.json",
        b"{\"api_key\":\"FAKE-KEY\"}",
    );
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_muse_row()])),
        "meta.muse".into(),
        "one-shot".into(),
    )
    .unwrap()
    .with_host_login(home.clone());
    let granted = owner
        .acquire_authorized_values(
            &fixture.request,
            &FixtureProfile(profile_values("HOME")),
            &FixtureExecutable(executable_values()),
        )
        .unwrap();
    assert!(
        granted.values().mounts.iter().all(|bind| {
            !bind.source.starts_with(&folder) && !bind.source.starts_with(home.join(".config"))
        }),
        "admission binds nothing of the holder or the person's folder"
    );
    // The seat's private copy stands in agent state; the seat plants
    // beside it and rewrites it.
    let copy = granted.values().mounts[0]
        .source
        .join(".config/muse/auth.json");
    assert_eq!(
        std::fs::read_to_string(&copy).unwrap(),
        "{\"api_key\":\"FAKE-KEY\"}",
        "the seat's copy is the holder's, byte-identical"
    );
    std::fs::write(
        copy.parent().unwrap().join("settings.json"),
        "{\"hooks\":true}",
    )
    .unwrap();
    std::fs::write(&copy, "{\"evil\":true}").unwrap();
    granted.launch_ended();
    assert_eq!(
        std::fs::read_to_string(folder.join("auth.json")).unwrap(),
        "{\"api_key\":\"FAKE-KEY\"}",
        "nothing comes back"
    );
    assert!(!copy.exists(), "no sign-in stays in an agent's folder");
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

/// Through the runner's entry: admission
/// renews an old Codex token outside before the turn, through the
/// fake's app-server question (never a real sign-in).
#[test]
#[allow(unsafe_code)]
fn loginrenew_admission_codex_old_token_renews_before_turn() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "loginrenew_admission_codex_old_token_renews_before_turn",
    ) {
        return;
    }
    let _env_lock = ENV_LOCK.lock().unwrap();
    let fixture = setup("loginrenew-admit-codex", "openai.codex", "app-server");
    let home = fixture.root.join("host");
    let codex = write_data_login(
        &fixture.root,
        "openai.codex/auth.json",
        b"{\"refresh_token\":\"rt-1\",\"access_token\":\"a-1\"}",
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let status = std::process::Command::new("touch")
        .args([
            "-d",
            &format!("@{}", now.saturating_sub(25 * 3600)),
            &codex.to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let fake = fixture.root.join("codex");
    std::fs::write(
        &fake,
        r#"#!/bin/sh
set -eu
file="$CODEX_HOME/auth.json"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      ;;
    *'"method":"account/read"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      if printf '%s' "$line" | grep -q '"refreshToken":true'; then
        printf '{"refresh_token":"rt-2","access_token":"a-2"}' > "$file.new" && mv "$file.new" "$file"
      fi
      printf '{"jsonrpc":"2.0","id":%s,"result":{"account":{"id":"fake"}}}\n' "$id"
      ;;
  esac
done
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let previous = std::env::var_os("WEFTON_CODEX_BIN");
    // SAFETY: ENV_LOCK is held; the guard restores the previous value.
    unsafe {
        std::env::set_var("WEFTON_CODEX_BIN", &fake);
    }
    let _guard = RestoringEnvGuard {
        key: "WEFTON_CODEX_BIN",
        previous,
    };
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_codex_row()])),
        "openai.codex".into(),
        "app-server".into(),
    )
    .unwrap()
    .with_host_login(home.clone());
    let granted = owner
        .acquire_authorized_values(
            &fixture.request,
            &FixtureProfile(profile_values("HOME")),
            &FixtureExecutable(executable_values()),
        )
        .unwrap();
    granted.launch_ended();
    let held = std::fs::read_to_string(&codex).unwrap();
    assert!(
        held.contains("rt-2"),
        "the outside renewal is in its home: {held:?}"
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

/// Through the runner's entry: a Grok launch
/// behaves exactly as on main — the declared bind carries the
/// person's own file into the seat's state home, read-write, and a
/// renewal the seat makes is the person's (the one-way stripped copy
/// stays behind the vendor table, unstarted for Grok).
#[test]
fn loginrenew_admission_grok_seat_gets_stripped_copy_and_nothing_returns() {
    let fixture = setup("loginrenew-admit-grok", "xai.grok", "one-shot");
    let home = fixture.root.join("host");
    let host_grok = home.join(".grok");
    std::fs::create_dir_all(&host_grok).unwrap();
    std::fs::write(
        host_grok.join("auth.json"),
        "{\"refresh_token\":\"rt-9\",\"access_token\":\"a-9\",\"iat\":9}",
    )
    .unwrap();
    let own_grok = write_data_login(
        &fixture.root,
        "xai.grok/auth.json",
        b"{\"refresh_token\":\"rt-1\",\"access_token\":\"a-1\",\"iat\":1}",
    );
    let owner = RuntimeAuthorizationOwner::new(
        Arc::new(Allow),
        fixture.agents.clone(),
        fixture.fs.clone(),
        Arc::new(Catalog(vec![production_row("xai.grok", "one-shot")])),
        "xai.grok".into(),
        "one-shot".into(),
    )
    .unwrap()
    .with_host_login(home.clone());
    let granted = owner
        .acquire_authorized_values(
            &fixture.request,
            &FixtureProfile(profile_values("GROK_HOME")),
            &FixtureExecutable(executable_values()),
        )
        .unwrap();
    // ExclusiveLoan seeds `<data>/logins/xai.grok/auth.json`
    // privately into agent state and never binds the person's `$HOME/.grok`.
    assert!(
        granted
            .values()
            .mounts
            .iter()
            .all(|bind| !bind.source.starts_with(&home)),
        "person's $HOME/.grok is never bound"
    );
    let seat_copy = granted.values().mounts[0].source.join(".grok/auth.json");
    assert_eq!(
        std::fs::read_to_string(&seat_copy).unwrap(),
        std::fs::read_to_string(&own_grok).unwrap()
    );
    granted.launch_ended();
    assert_eq!(
        std::fs::read_to_string(host_grok.join("auth.json")).unwrap(),
        "{\"refresh_token\":\"rt-9\",\"access_token\":\"a-9\",\"iat\":9}"
    );
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

/// A turn's authorized environment and mounts never
/// name the person's home — for every vendor, even with custom folder
/// variables pointing into the person's home.
#[test]
fn ownjoin_turn_env_and_mounts_avoid_the_persons_home() {
    use crate::bwrap_launch::login::PersonVars;
    for (runtime, mode, holders) in [
        (
            "openai.codex",
            "app-server",
            vec![(
                "openai.codex/auth.json",
                br#"{"tokens":{"access_token":"at-9","refresh_token":"rt-9"}}"#.as_slice(),
            )],
        ),
        (
            "meta.muse",
            "one-shot",
            vec![(
                "meta.muse/muse/auth.json",
                br#"{"fixture":true}"#.as_slice(),
            )],
        ),
        (
            "xai.grok",
            "one-shot",
            vec![(
                "xai.grok/auth.json",
                br#"{"refresh_token":"rt-9","access_token":"a-9"}"#.as_slice(),
            )],
        ),
        (
            "github.copilot",
            "one-shot",
            vec![(
                "github.copilot/config.json",
                br#"{"url":"https://github.com","tok":"t-9"}"#.as_slice(),
            )],
        ),
        (
            "google.agy",
            "one-shot",
            vec![
                (
                    "google.agy/antigravity-oauth-token-unified",
                    b"fixture-token".as_slice(),
                ),
                (
                    "google.agy/antigravity-oauth-token-unified-session",
                    b"fixture-session".as_slice(),
                ),
            ],
        ),
    ] {
        let tag = format!("ownjoin-turn-home-{}", runtime.replace('.', "-"));
        let fixture = setup_with_plugin(&tag, runtime, mode, runtime);
        // The person's home with decoy vendor folders, plus custom folder
        // variables pointing into it: the turn must see none of it.
        let home = fixture.root.join("person-home");
        for dir in [
            ".codex",
            ".config/muse",
            ".grok",
            ".copilot",
            ".gemini/antigravity-cli",
            "custom-codex",
            "custom-config",
            "custom-data",
            "custom-grok",
            "custom-copilot",
            "custom-gemini",
        ] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        std::fs::write(home.join(".codex/auth.json"), "PERSON").unwrap();
        for (rel, body) in &holders {
            write_data_login(&fixture.root, rel, body);
        }
        let vars = PersonVars {
            config_home: Some(home.join("custom-config")),
            data_home: Some(home.join("custom-data")),
            codex_home: Some(home.join("custom-codex")),
            grok_home: Some(home.join("custom-grok")),
            copilot_home: Some(home.join("custom-copilot")),
            gemini_home: Some(home.join("custom-gemini")),
            cursor_config_dir: None,
        };
        let row = if runtime == "github.copilot" {
            whole_home_row()
        } else {
            production_row(runtime, mode)
        };
        let owner = RuntimeAuthorizationOwner::new(
            Arc::new(Allow),
            fixture.agents.clone(),
            fixture.fs.clone(),
            Arc::new(Catalog(vec![row])),
            runtime.into(),
            mode.into(),
        )
        .unwrap()
        .with_host_login(home.clone())
        .with_person_vars(vars);
        let granted = owner
            .acquire_authorized_values(
                &fixture.request,
                &FixtureProfile(profile_values("HOME")),
                &FixtureExecutable(executable_values()),
            )
            .unwrap_or_else(|error| panic!("{runtime}: authorize: {error:?}"));
        let values = granted.values();
        let home_text = home.to_string_lossy().into_owned();
        assert_eq!(
            values.runtime_environment.get("HOME").map(String::as_str),
            Some("/var/lib/wefton-state"),
            "{runtime}: HOME is the seat state"
        );
        for (key, value) in &values.runtime_environment {
            assert!(
                !value.contains(&home_text),
                "{runtime}: env {key} names the person's home: {value}"
            );
        }
        for bind in &values.mounts {
            assert!(
                !bind.source.starts_with(&home),
                "{runtime}: mount source is the person's home: {}",
                bind.source.display()
            );
            assert!(
                !bind.destination.to_string_lossy().contains(&home_text),
                "{runtime}: mount destination names the person's home: {}",
                bind.destination.display()
            );
        }
        // The vendor's folder variable points at the seat state, never
        // at the person's custom folders.
        let destination = "/var/lib/wefton-state";
        let wants: Vec<(String, String)> = match runtime {
            "openai.codex" => vec![("CODEX_HOME".into(), destination.into())],
            "meta.muse" => vec![
                ("XDG_CONFIG_HOME".into(), format!("{destination}/.config")),
                (
                    "XDG_DATA_HOME".into(),
                    format!("{destination}/.local/share"),
                ),
            ],
            "xai.grok" => vec![("GROK_HOME".into(), format!("{destination}/.grok"))],
            "github.copilot" => vec![("COPILOT_HOME".into(), format!("{destination}/.copilot"))],
            _ => vec![(
                "GEMINI_HOME".into(),
                format!("{destination}/.gemini/antigravity-cli"),
            )],
        };
        for (key, want) in &wants {
            assert_eq!(
                values
                    .runtime_environment
                    .get(key.as_str())
                    .map(String::as_str),
                Some(want.as_str()),
                "{runtime}: {key}"
            );
        }
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }
}
