use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_execution_ports::linux_launch_inputs::{LinuxMountAccess, LinuxProfilePort};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_isolation_backends::runtime_executable::{
    CompanionRel, codex_executable_identity, codex_executable_row, row_from_catalog_profile,
};
use wefton_isolation_backends::runtime_owner_common::RuntimeCatalog;
use wefton_isolation_backends::runtime_profile::RuntimeProfileOwner;

const PROFILE_REF: &str = "native-catalog:openai.codex:app-server";
const ARGV_REF: &str = "native-catalog:openai.codex:app-server:argv";
const SETTINGS_REF: &str = "native-catalog:openai.codex:app-server:settings";

const CUTOVER: &[(&str, &str)] = &[
    (
        "crates/wefton/src/app_entry/n01_process.rs",
        "RuntimeAuthorizationOwner::new_retained",
    ),
    ("crates/wefton/src/app_entry/execution_inputs.rs", ""),
];

const ROW_FUNCTIONS: &[(&str, &str)] = &[(
    "crates/wefton/src/app_entry/n01_process.rs",
    "executable_row_for_launch(&profiles, &identity)",
)];

fn bind_body<'a>(source: &'a str, relative: &str) -> &'a str {
    assert_eq!(
        source.match_indices("fn bind(").count(),
        1,
        "production file {relative} must have exactly one bind entry point"
    );
    let start = source
        .find("fn bind(")
        .expect("production file has a bind entry point");
    let after = &source[start..];

    match after.find("#[cfg(test)]") {
        Some(end) => &after[..end],
        None => after,
    }
}

const FORBIDDEN: &[&str] = &[
    concat!("Codex", "ProfileOwner::new"),
    concat!("Codex", "ExecutableOwner::new"),
    concat!("Codex", "ExecutableOwner::for_podman"),
    concat!("Codex", "AuthorizationOwner::new"),
    concat!("Codex", "AuthorizationOwner::new_retained"),
];

fn src_root() -> PathBuf {
    if let Ok(root) = std::env::var("RT2D_SRC_ROOT") {
        return PathBuf::from(root);
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

#[test]
fn rt2d_production_uses_generic_owners() {
    let root = src_root();
    assert!(
        root.join("Cargo.toml").is_file(),
        "no workspace at {root:?}"
    );
    for (relative, generic) in CUTOVER {
        let path = root.join(relative);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("cannot read production file {relative}"));
        for forbidden in FORBIDDEN {
            assert!(
                !source.contains(forbidden),
                "production file {relative} still constructs a Codex owner ({forbidden})"
            );
        }
        if !generic.is_empty() {
            assert!(
                source.contains(generic),
                "production file {relative} does not construct the generic owner ({generic})"
            );
        }
    }
    for (relative, row_call) in ROW_FUNCTIONS {
        let path = root.join(relative);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("cannot read production file {relative}"));
        let body = bind_body(&source, relative);
        assert!(
            body.contains(row_call),
            "production file {relative} does not build its row inside bind ({row_call})"
        );
    }
}

struct StaticCatalog {
    rows: Vec<JsonValue>,
}
impl RuntimeCatalog for StaticCatalog {
    fn profiles(&self) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(self.rows.clone())
    }
}

fn convert(value: serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::String(text) => JsonValue::String(text),
        serde_json::Value::Array(items) => {
            JsonValue::Array(items.into_iter().map(convert).collect())
        }
        serde_json::Value::Object(map) => JsonValue::Object(
            map.into_iter()
                .map(|(key, value)| (key, convert(value)))
                .collect(),
        ),
        serde_json::Value::Number(number) => JsonValue::String(number.to_string()),
        serde_json::Value::Bool(flag) => JsonValue::String(flag.to_string()),
        serde_json::Value::Null => JsonValue::String("null".into()),
    }
}

fn shipped_rows() -> Vec<JsonValue> {
    let data: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../assets/runtimes/runtime_records.json"
    ))
    .expect("shipped runtime records parse");
    data["profiles"]
        .as_array()
        .expect("shipped profiles array")
        .iter()
        .cloned()
        .map(convert)
        .collect()
}

fn codex_row_json() -> JsonValue {
    shipped_rows()
        .into_iter()
        .find(|value| {
            matches!(
                value,
                JsonValue::Object(row)
                    if matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == "openai.codex")
                        && matches!(row.get("mode"), Some(JsonValue::String(mode)) if mode == "app-server")
            )
        })
        .expect("shipped Codex row")
}

fn with_key(mut row: JsonValue, key: &str, value: JsonValue) -> JsonValue {
    match &mut row {
        JsonValue::Object(map) => {
            map.insert(key.into(), value);
        }
        _ => panic!("profile row is an object"),
    }
    row
}

#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()) } }
#[rustfmt::skip]
fn deadline() -> PlatformDeadline { PlatformDeadline { operation_id: "op-spawn-1".to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed } }
#[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None } }
#[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished } }
#[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "openai.codex".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string() } }
#[rustfmt::skip]
fn policy() -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities: vec!["/work-fixture".to_string()], reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None }, effective_limits: BTreeMap::new(), stop_intent_revision: 0 } }
#[rustfmt::skip]
fn spawn_request() -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(), profile_ref: PROFILE_REF.to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), argv_template_ref: ARGV_REF.to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline(), cancel_ref: "cancel-fixture".to_string() , account_login_ref: None , model: None, effort: None, session_id: None, compact: false,} }

fn generic_owner(rows: Vec<JsonValue>) -> RuntimeProfileOwner {
    let catalog: Arc<dyn RuntimeCatalog> = Arc::new(StaticCatalog { rows });
    RuntimeProfileOwner::new(
        PROFILE_REF.into(),
        ARGV_REF.into(),
        SETTINGS_REF.into(),
        "openai.codex".into(),
        "app-server".into(),
        catalog,
    )
    .expect("Codex row admits the generic profile owner")
}

fn codex_launch_golden() -> serde_json::Value {
    serde_json::from_str(include_str!("goldens/rt2d2_launch_values.json"))
        .expect("Codex launch golden parses")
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
        "env_fixes": values.env_fixes,
        "additional_env_fixes": values.additional_env_fixes,
        "transport_settings_ref": values.transport_settings_ref,
    })
}

#[test]
fn rt2d_codex_launch_byte_equal() {
    let rows = shipped_rows();

    let mut ids = rows
        .iter()
        .map(|row| match row {
            JsonValue::Object(map) => match map.get("runtime_id") {
                Some(JsonValue::String(id)) => id.clone(),
                _ => panic!("profile holds a runtime_id string"),
            },
            _ => panic!("profile is an object"),
        })
        .collect::<Vec<_>>();
    ids.sort();
    assert_eq!(
        ids,
        vec![
            "github.copilot",
            "google.agy",
            "meta.muse",
            "openai.codex",
            "pi.pi",
            "xai.grok"
        ]
    );
    let request = spawn_request();
    let admitted = generic_owner(rows)
        .acquire_profile(&request)
        .expect("generic owner admits the Codex fixture request");
    let values = admitted.values();

    assert_eq!(
        values_json(values),
        codex_launch_golden(),
        "bite: generic Codex launch output differs from the BASE golden"
    );
    assert_eq!(values.profile_revision_ref, PROFILE_REF);
    assert_eq!(values.executable_ref, "install:codex");
    assert_eq!(
        values.argv_template,
        vec![
            "-c".to_string(),
            "cli_auth_credentials_store=file".to_string(),
            "app-server".to_string(),
        ]
    );
    assert_eq!(values.cwd_alias, Path::new("/work"));
    assert_eq!(values.state_ref, "policy:stateIdentity");
    assert_eq!(values.state_destination, Path::new("/var/lib/wefton-state"));
    assert_eq!(values.state_home_env, "CODEX_HOME");
    assert_eq!(values.sign_in.destination, Path::new("/auth"));
    assert_eq!(
        values.sign_in.state_link,
        Path::new("/var/lib/wefton-state/auth.json")
    );
    assert_eq!(values.sign_in.link_target, Path::new("/auth/auth.json"));
    assert!(matches!(
        values.sign_in.refresh_access,
        LinuxMountAccess::ReadOnly
    ));
    assert!(values.extra_read_refs.is_empty());
    assert!(values.extra_write_refs.is_empty());
    assert!(values.extra_enumeration_refs.is_empty());
    assert_eq!(
        values.env_fixes,
        [(
            "CODEX_HOME".to_string(),
            "/var/lib/wefton-state".to_string()
        )]
        .into_iter()
        .collect()
    );
    assert!(values.additional_env_fixes.is_empty());
    assert_eq!(values.transport_settings_ref, SETTINGS_REF);
    let row = row_from_catalog_profile(&codex_row_json(), &codex_executable_identity())
        .expect("Codex row parses as an executable row");
    assert_eq!(row, codex_executable_row());
    assert_eq!(row.executable_template, "install:codex");
    assert_eq!(row.guest_executable_path, Path::new("/opt/wefton/codex"));
    assert_eq!(
        row.companions
            .iter()
            .map(|companion| (companion.name.as_str(), &companion.rel))
            .collect::<Vec<_>>(),
        vec![
            ("codex-code-mode-host", &CompanionRel::Sibling),
            ("codex-resources/bwrap", &CompanionRel::NpmBundle),
            ("codex-path/rg", &CompanionRel::NpmBundle),
        ]
    );
    for invalid in [
        "relative/path",
        "/opt/../codex",
        "/opt/codex/..",
        "/opt/\0codex",
    ] {
        let candidate = with_key(
            codex_row_json(),
            "guest_executable_path",
            JsonValue::String(invalid.into()),
        );
        assert!(
            row_from_catalog_profile(&candidate, &codex_executable_identity()).is_none(),
            "{invalid:?}"
        );
    }
    for valid in ["/opt/wefton/codex", "/opt/.../codex"] {
        let candidate = with_key(
            codex_row_json(),
            "guest_executable_path",
            JsonValue::String(valid.into()),
        );
        assert!(
            row_from_catalog_profile(&candidate, &codex_executable_identity()).is_some(),
            "{valid:?}"
        );
    }
    let altered_argv = with_key(
        codex_row_json(),
        "argv_template",
        JsonValue::Array(vec![
            JsonValue::String("-c".into()),
            JsonValue::String("cli_auth_credentials_store=file".into()),
            JsonValue::String("app-server".into()),
            JsonValue::String("extra-arg".into()),
        ]),
    );
    let altered_argv_admitted = generic_owner(vec![altered_argv])
        .acquire_profile(&request)
        .expect("altered row still admits");
    assert_ne!(
        altered_argv_admitted.values().argv_template,
        vec![
            "-c".to_string(),
            "cli_auth_credentials_store=file".to_string(),
            "app-server".to_string(),
        ],
        "altered argv must differ from the golden launch plan"
    );
    let altered_link = with_key(
        codex_row_json(),
        "sign_in",
        JsonValue::Object(
            [
                ("destination".to_string(), JsonValue::String("/auth".into())),
                (
                    "state_link".to_string(),
                    JsonValue::String("/var/lib/wefton-state/changed.json".into()),
                ),
                (
                    "link_target".to_string(),
                    JsonValue::String("/auth/changed.json".into()),
                ),
                ("access".to_string(), JsonValue::String("read-only".into())),
            ]
            .into_iter()
            .collect(),
        ),
    );
    let altered_link_admitted = generic_owner(vec![altered_link])
        .acquire_profile(&request)
        .expect("altered row still admits");
    assert_ne!(
        altered_link_admitted.values().sign_in.state_link,
        Path::new("/var/lib/wefton-state/auth.json"),
        "altered state_link must differ from the golden launch plan"
    );
}
