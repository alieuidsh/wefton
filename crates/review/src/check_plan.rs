use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;

use crate::verify_checks::{
    CheckDefinition, check_definition_of, required_check_definitions, sandbox_check_executables,
};
use crate::verify_exec::CheckExecutor;

pub const MANIFEST_VERSION: u64 = 1;
pub const LINUX_HOST_TARGET: &str = "x86_64-unknown-linux-gnu";
pub const DEFAULT_CHECK_OUTPUT_CAP_BYTES: usize = 64 * 1024;
pub const MAX_MANIFEST_STEPS: usize = 20;
pub const RETIRED_STEP_TEXT: &str = "no longer part of wefton / wefton 已移除此檢查步驟";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionProfile {
    pub profile_id: String,
    pub host_os: String,
    pub host_target: String,
    pub is_rust_workspace: bool,
    pub locked: bool,
    pub has_cargo: bool,
    pub has_clippy: bool,
    pub has_fmt: bool,
    pub rustc_version: Option<String>,
    pub image_digest: Option<String>,
    pub sandbox_supported: bool,
    pub sandbox_reason: Option<String>,
    pub profile_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResourceLimits {
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
    pub max_steps: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckStepPlan {
    pub step_id: String,
    pub order: usize,
    pub kind: String,
    pub argv: Vec<String>,
    pub cwd: String,
    pub sandbox: bool,
    pub target: String,
    pub cross: bool,
    pub linked: bool,
    pub toolchain_digest: Option<String>,
    pub image_digest: Option<String>,
    pub limits: CheckResourceLimits,
    pub filters: Vec<String>,
    pub exclusions: Vec<String>,
    pub evidence_requirements: Vec<String>,
    pub failure_mapping: String,
    pub allowed_executables: Vec<String>,
    pub unavailable_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckManifest {
    pub manifest_version: u64,
    pub profile_id: String,
    pub profile_digest: String,
    pub policy_digest: String,
    pub task_requirements_digest: String,
    pub manifest_digest: String,
    pub steps: Vec<CheckStepPlan>,
    pub unavailable_reason: Option<String>,
    pub unavailable_detail: Option<String>,
    pub unavailable_step: Option<String>,
}

pub trait CheckEnvironmentPort: Send + Sync {
    fn select_execution_profile(
        &self,
        worktree: &Path,
        policy: &JsonValue,
        task: &JsonValue,
    ) -> Result<ExecutionProfile, WeftonError>;

    fn check_executor(&self, project_id: &str) -> Result<Arc<CheckExecutor>, WeftonError>;

    fn resolve_worktree_head(
        &self,
        worktree: &Path,
        whose: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<Option<String>, WeftonError>;

    /// Whether the standard library of `target` is there for a check.
    fn cross_target_installed(&self, _target: &str) -> bool {
        true
    }
}

pub fn json_sha256(value: &JsonValue) -> String {
    match wefton_foundation::core_error::canonical_body_digest(value) {
        Ok((_, hex)) => hex,
        Err(_) => {
            let canonical = wefton_foundation::core_error::canonicalize_whole_numbers(value);
            let mut digest = Sha256::new();
            digest.update(format!("{canonical:?}").as_bytes());
            let mut hex = String::with_capacity(64);
            for byte in digest.finalize() {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{byte:02x}");
            }
            hex
        }
    }
}

fn as_object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn as_str(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn as_array(value: &JsonValue) -> Option<&[JsonValue]> {
    match value {
        JsonValue::Array(items) => Some(items.as_slice()),
        _ => None,
    }
}

fn string_list(value: Option<&JsonValue>) -> Vec<String> {
    value
        .and_then(as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| as_str(item).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

pub fn compute_profile_digest(profile: &ExecutionProfile) -> String {
    let payload = JsonValue::Object(BTreeMap::from([
        (
            "profileId".into(),
            JsonValue::String(profile.profile_id.clone()),
        ),
        ("hostOs".into(), JsonValue::String(profile.host_os.clone())),
        (
            "hostTarget".into(),
            JsonValue::String(profile.host_target.clone()),
        ),
        (
            "isRustWorkspace".into(),
            JsonValue::Bool(profile.is_rust_workspace),
        ),
        ("locked".into(), JsonValue::Bool(profile.locked)),
        ("hasCargo".into(), JsonValue::Bool(profile.has_cargo)),
        ("hasClippy".into(), JsonValue::Bool(profile.has_clippy)),
        ("hasFmt".into(), JsonValue::Bool(profile.has_fmt)),
        (
            "rustcVersion".into(),
            profile
                .rustc_version
                .clone()
                .map_or(JsonValue::Null, JsonValue::String),
        ),
        (
            "imageDigest".into(),
            profile
                .image_digest
                .clone()
                .map_or(JsonValue::Null, JsonValue::String),
        ),
        (
            "sandboxSupported".into(),
            JsonValue::Bool(profile.sandbox_supported),
        ),
        (
            "sandboxReason".into(),
            profile
                .sandbox_reason
                .clone()
                .map_or(JsonValue::Null, JsonValue::String),
        ),
    ]));
    json_sha256(&payload)
}

use wefton_execution_ports::isolation_backend::cargo_target_arg;
pub use wefton_feature_ports::review::precheck_policy_digest as policy_digest;

pub fn task_requirements_digest(task: &StoredRecord) -> String {
    let meta = task
        .fields
        .get("meta")
        .and_then(as_object)
        .map_or(JsonValue::Null, |m| {
            JsonValue::Object(BTreeMap::from([(
                "checks".into(),
                m.get("checks").cloned().unwrap_or(JsonValue::Null),
            )]))
        });
    let payload = JsonValue::Object(BTreeMap::from([
        ("taskId".into(), JsonValue::String(task.id.clone())),
        ("meta".into(), meta),
    ]));
    json_sha256(&payload)
}

pub fn task_record_as_json(task: &StoredRecord) -> JsonValue {
    let mut map = task.fields.clone();
    map.insert("id".into(), JsonValue::String(task.id.clone()));
    JsonValue::Object(map)
}

/// Identifies a built-in step stored in an earlier manifest or receipt that
/// wefton no longer adds automatically.
pub fn is_retired_step_json(step: &BTreeMap<String, JsonValue>) -> bool {
    matches!(step.get("kind").and_then(as_str), Some("cross_lint"))
        || matches!(
            step.get("failureMapping").and_then(as_str),
            Some("cross_lint")
        )
        || step
            .get("evidenceRequirements")
            .and_then(as_array)
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|item| as_str(item) == Some("cross_target_no_link"))
            })
}

/// Keeps a step from an earlier manifest readable, marked as
/// "no longer part of wefton", and non-blocking.
pub fn normalize_stored_step_json(value: &JsonValue) -> JsonValue {
    let Some(map) = as_object(value) else {
        return value.clone();
    };
    if !is_retired_step_json(map) {
        return value.clone();
    }
    let mut out = map.clone();
    out.insert("status".into(), JsonValue::String("retired".into()));
    out.insert("reason".into(), JsonValue::String("retired".into()));
    out.insert("blocks".into(), JsonValue::Bool(false));
    out.insert(
        "unavailableReason".into(),
        JsonValue::String(RETIRED_STEP_TEXT.into()),
    );
    JsonValue::Object(out)
}

/// Normalizes every step entry inside a stored `steps` array.
pub fn normalize_stored_steps_json(value: &JsonValue) -> JsonValue {
    let Some(items) = as_array(value) else {
        return value.clone();
    };
    JsonValue::Array(items.iter().map(normalize_stored_step_json).collect())
}

/// Returns whether a stored manifest or receipt step blocks completion.
pub fn stored_manifest_step_blocks(value: &JsonValue) -> bool {
    let Some(map) = as_object(value) else {
        return false;
    };
    if is_retired_step_json(map) {
        return false;
    }
    !matches!(
        map.get("status").and_then(as_str),
        Some("passed" | "not_run_here" | "skipped" | "retired")
    )
}

fn check_kind_for(step_id: &str, argv: &[String]) -> String {
    let sub = if argv.first().map(String::as_str) == Some("cargo") {
        argv.get(1).map(String::as_str)
    } else {
        None
    };
    if matches!(step_id, "fmt" | "format" | "cargo-fmt") || sub == Some("fmt") {
        return "format".into();
    }
    if matches!(step_id, "lint" | "clippy" | "cargo-clippy") || sub == Some("clippy") {
        return "lint".into();
    }
    if step_id.starts_with("structural") || step_id.starts_with("check-") || sub == Some("xtask") {
        return "structural".into();
    }
    if step_id.contains("entry-proof") || step_id.contains("entry_proof") {
        return "entry_proof".into();
    }
    if step_id == "test" || step_id.starts_with("test-") || sub == Some("test") {
        return "test".into();
    }
    "configured".into()
}

fn failure_mapping_for(kind: &str) -> String {
    match kind {
        "format" => "format".into(),
        "lint" => "lint".into(),
        "structural" => "structural".into(),
        "entry_proof" => "entry_proof".into(),
        _ => "code".into(),
    }
}

fn step_order_rank(kind: &str) -> usize {
    match kind {
        "format" => 0,
        "lint" => 1,
        "structural" => 2,
        "test" => 3,
        "entry_proof" => 4,
        _ => 5,
    }
}

pub fn validate_step_argv(step_id: &str, argv: &[String]) -> Result<(), WeftonError> {
    if argv.is_empty() || argv.iter().any(|arg| arg.is_empty() || arg.contains('\0')) {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!("Check step `{step_id}` has invalid empty or NUL argv"),
            details: BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("check_argv_invalid".into()),
                ),
                ("failingStep".into(), JsonValue::String(step_id.to_string())),
            ]),
        });
    }
    let exe = argv[0].as_str();
    if exe.contains('/') || exe.contains('\\') || exe == "." || exe == ".." || exe.starts_with('-')
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!("Check step `{step_id}` must use a bare executable name"),
            details: BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("check_argv_invalid".into()),
                ),
                ("failingStep".into(), JsonValue::String(step_id.to_string())),
            ]),
        });
    }
    if exe == "cargo" {
        let mut saw_double_dash = false;
        let mut subcommand: Option<&str> = None;
        for arg in argv.iter().skip(1) {
            if arg == "--" {
                saw_double_dash = true;
                continue;
            }
            if saw_double_dash {
                continue;
            }
            let flag = arg.split('=').next().unwrap_or(arg.as_str());
            if matches!(
                flag,
                "--manifest-path" | "-Z" | "--config" | "--config-file" | "-C" | "--target-dir"
            ) || arg.starts_with("-Z")
            {
                return Err(WeftonError {
                    code: ErrorCode::Forbidden,
                    message: format!(
                        "Check step `{step_id}` contains a forbidden cargo escape flag"
                    ),
                    details: BTreeMap::from([
                        (
                            "reason".into(),
                            JsonValue::String("check_argv_forbidden".into()),
                        ),
                        ("failingStep".into(), JsonValue::String(step_id.to_string())),
                    ]),
                });
            }
            if !arg.starts_with('-') && subcommand.is_none() {
                subcommand = Some(arg.as_str());
            }
        }
        if !matches!(
            subcommand,
            Some("test" | "clippy" | "fmt" | "check" | "xtask" | "nextest")
        ) {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: format!("Check step `{step_id}` uses an unapproved cargo subcommand"),
                details: BTreeMap::from([
                    (
                        "reason".into(),
                        JsonValue::String("check_argv_invalid".into()),
                    ),
                    ("failingStep".into(), JsonValue::String(step_id.to_string())),
                ]),
            });
        }
    }
    Ok(())
}

/// Use the same project-relative subdirectory as precheck. A root check
/// passes the root path, so the copy boundary receives an empty suffix.
pub fn check_workdir(
    root: &Path,
    policy: &JsonValue,
    step_id: &str,
) -> Result<String, WeftonError> {
    let cwd = check_definition_cwd(policy, step_id)?;
    Ok(if cwd == "." || cwd.is_empty() {
        root.to_string_lossy().into_owned()
    } else {
        cwd
    })
}

pub fn check_definition_cwd(policy: &JsonValue, step_id: &str) -> Result<String, WeftonError> {
    let raw = as_object(policy)
        .and_then(|p| {
            p.get("sandbox_checks")
                .or_else(|| p.get("sandboxChecks"))
                .and_then(as_object)
        })
        .and_then(|checks| checks.get(step_id))
        .and_then(as_object)
        .and_then(|entry| entry.get("cwd"))
        .and_then(as_str)
        .unwrap_or(".");
    if raw.contains('\0')
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || Path::new(raw)
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!("Check step `{step_id}` cwd escapes candidate worktree"),
            details: BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("check_cwd_invalid".into()),
                ),
                ("failingStep".into(), JsonValue::String(step_id.to_string())),
            ]),
        });
    }
    Ok(raw.to_string())
}

fn default_evidence_requirements() -> Vec<String> {
    vec![
        "exit_code".into(),
        "log_sha256".into(),
        "duration_ms".into(),
        "immutable_copy".into(),
    ]
}

pub fn allowed_executables_for(argv: &[String]) -> Vec<String> {
    let mut allowed = sandbox_check_executables();
    // `cargo nextest` runs the `cargo-nextest` binary beside cargo: where the
    // host provides it system-wide, the sandbox binds it too.
    if crate::verify_checks::host_check_tool_available("cargo-nextest")
        && !allowed.iter().any(|item| item == "cargo-nextest")
    {
        allowed.push("cargo-nextest".into());
    }
    if let Some(first) = argv.first() {
        let exe = first
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(first)
            .split('.')
            .next()
            .unwrap_or(first);
        // A stored cargo check runs where `checks set` accepted it: carry its capabilities.
        if exe == "cargo" {
            for tool in ["cargo", "cargo-clippy", "cargo-fmt"] {
                if !allowed.iter().any(|item| item == tool) {
                    allowed.push(tool.into());
                }
            }
        }
    }
    allowed
}

fn host_check_refused_error(name: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "host check definitions are refused; verification runs sandboxed checks only"
            .to_string(),
        details: BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("host_check_refused".into()),
            ),
            ("check".into(), JsonValue::String(name.to_string())),
            ("failingStep".into(), JsonValue::String(name.to_string())),
        ]),
    }
}

fn collect_task_check_names(task: &StoredRecord) -> Vec<String> {
    let mut names = Vec::new();
    let Some(meta) = task.fields.get("meta").and_then(as_object) else {
        return names;
    };
    let Some(extra) = meta.get("checks").and_then(as_array) else {
        return names;
    };
    for item in extra {
        let Some(name) = as_str(item) else {
            continue;
        };
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_string());
        }
    }
    names
}

#[path = "check_plan/resolve.rs"]
mod resolve;
pub use resolve::*;
#[cfg(test)]
mod tests {
    use super::*;

    fn linux_rust_profile() -> ExecutionProfile {
        let mut profile = ExecutionProfile {
            profile_id: "linux-rust-workspace".into(),
            host_os: "linux".into(),
            host_target: LINUX_HOST_TARGET.into(),
            is_rust_workspace: true,
            locked: true,
            has_cargo: true,
            has_clippy: true,
            has_fmt: true,
            rustc_version: Some("rustc 1.85.0".into()),
            image_digest: Some("img-digest-1".into()),
            sandbox_supported: true,
            sandbox_reason: None,
            profile_digest: String::new(),
        };
        profile.profile_digest = compute_profile_digest(&profile);
        profile
    }

    fn test_task() -> StoredRecord {
        StoredRecord {
            id: "T-1".into(),
            version: 1,
            fields: BTreeMap::new(),
        }
    }

    fn cargo_test_policy() -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            (
                "required_checks".into(),
                JsonValue::Array(vec![JsonValue::String("test".into())]),
            ),
            (
                "sandbox_checks".into(),
                JsonValue::Object(BTreeMap::from([(
                    "test".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "argv".into(),
                        JsonValue::Array(vec![
                            JsonValue::String("cargo".into()),
                            JsonValue::String("test".into()),
                            JsonValue::String("--offline".into()),
                            JsonValue::String("--locked".into()),
                        ]),
                    )])),
                )])),
            ),
        ]))
    }

    #[test]
    fn resolve_manifest_contains_only_project_checks_and_is_deterministic() {
        let policy = cargo_test_policy();
        let task = test_task();
        let profile = linux_rust_profile();
        let first = resolve_manifest(&policy, &task, &profile).unwrap();
        let second = resolve_manifest(&policy, &task, &profile).unwrap();
        assert_eq!(first.manifest_digest, second.manifest_digest);
        assert_eq!(first.unavailable_reason, None);
        assert_eq!(first.steps.len(), 1);
        assert_eq!(first.steps[0].step_id, "test");
        assert!(!first.steps[0].cross);
        assert!(first.steps[0].linked);
        assert_eq!(first.steps[0].target, LINUX_HOST_TARGET);
    }

    #[test]
    fn project_configured_cross_step_is_marked_cross_and_non_blocking() {
        let policy = JsonValue::Object(BTreeMap::from([
            (
                "required_checks".into(),
                JsonValue::Array(vec![
                    JsonValue::String("test".into()),
                    JsonValue::String("wasm-clippy".into()),
                ]),
            ),
            (
                "sandbox_checks".into(),
                JsonValue::Object(BTreeMap::from([
                    (
                        "test".into(),
                        JsonValue::Object(BTreeMap::from([(
                            "argv".into(),
                            JsonValue::Array(vec![
                                JsonValue::String("cargo".into()),
                                JsonValue::String("test".into()),
                                JsonValue::String("--offline".into()),
                                JsonValue::String("--locked".into()),
                            ]),
                        )])),
                    ),
                    (
                        "wasm-clippy".into(),
                        JsonValue::Object(BTreeMap::from([(
                            "argv".into(),
                            JsonValue::Array(vec![
                                JsonValue::String("cargo".into()),
                                JsonValue::String("clippy".into()),
                                JsonValue::String("--target".into()),
                                JsonValue::String("wasm32-unknown-unknown".into()),
                                JsonValue::String("--offline".into()),
                                JsonValue::String("--locked".into()),
                            ]),
                        )])),
                    ),
                ])),
            ),
        ]));
        let mut profile = linux_rust_profile();
        profile.has_clippy = false;
        profile.profile_digest = compute_profile_digest(&profile);
        let manifest = resolve_manifest(&policy, &test_task(), &profile).unwrap();
        assert_eq!(manifest.unavailable_reason, None);
        assert_eq!(manifest.steps.len(), 2);
        let cross = manifest
            .steps
            .iter()
            .find(|step| step.step_id == "wasm-clippy")
            .expect("project cross step present");
        assert!(cross.cross);
        assert!(!cross.linked);
        assert_eq!(cross.target, "wasm32-unknown-unknown");
        assert_eq!(cross.kind, "lint");
        // The backend checks the target before reporting a missing component.
        assert!(cross.unavailable_reason.is_none());
    }

    #[test]
    fn check_plan_cargo_xtask_keeps_its_structural_kind_and_rank() {
        let argv = ["cargo", "xtask", "check"].map(str::to_owned);
        let kind = check_kind_for("workspace", &argv);
        assert_eq!(kind, "structural");
        assert_eq!(failure_mapping_for(&kind), "structural");
        assert_eq!(step_order_rank(&kind), 2);
    }

    #[test]
    fn check_plan_target_parser_only_reads_cargo_flags_before_separator() {
        for (argv, target) in [
            (
                ["cargo", "check", "--target", "wasm32", "--"],
                Some("wasm32"),
            ),
            (
                ["cargo", "check", "--target=wasm32", "--", "other"],
                Some("wasm32"),
            ),
            (["cargo", "check", "--", "--target", "wasm32"], None),
            (["pip", "install", "--target", "dist", "."], None),
        ] {
            assert_eq!(cargo_target_arg(&argv.map(str::to_owned)), target);
        }
    }

    #[test]
    fn retired_builtin_step_stays_readable_and_never_blocks() {
        let legacy = JsonValue::Object(BTreeMap::from([
            ("stepId".into(), JsonValue::String("old-step".into())),
            ("kind".into(), JsonValue::String("cross_lint".into())),
            ("cross".into(), JsonValue::Bool(true)),
            ("status".into(), JsonValue::String("failed".into())),
            (
                "failureMapping".into(),
                JsonValue::String("cross_lint".into()),
            ),
        ]));
        let normalized = normalize_stored_step_json(&legacy);
        let map = as_object(&normalized).expect("object");
        assert_eq!(map.get("stepId").and_then(as_str), Some("old-step"));
        assert_eq!(map.get("status").and_then(as_str), Some("retired"));
        assert_eq!(map.get("blocks"), Some(&JsonValue::Bool(false)));
        assert_eq!(
            map.get("unavailableReason").and_then(as_str),
            Some(RETIRED_STEP_TEXT)
        );
        assert!(
            map.get("unavailableReason")
                .and_then(as_str)
                .unwrap()
                .contains("已移除此檢查步驟")
        );
        assert!(!stored_manifest_step_blocks(&legacy));
        assert!(!stored_manifest_step_blocks(&normalized));

        let project_fail = JsonValue::Object(BTreeMap::from([
            ("stepId".into(), JsonValue::String("test".into())),
            ("kind".into(), JsonValue::String("test".into())),
            ("status".into(), JsonValue::String("failed".into())),
        ]));
        assert_eq!(normalize_stored_step_json(&project_fail), project_fail);
        assert!(stored_manifest_step_blocks(&project_fail));
    }

    #[test]
    fn rejects_escape_flags_in_cargo_step() {
        let policy = JsonValue::Object(BTreeMap::from([
            (
                "required_checks".into(),
                JsonValue::Array(vec![JsonValue::String("bad".into())]),
            ),
            (
                "sandbox_checks".into(),
                JsonValue::Object(BTreeMap::from([(
                    "bad".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "argv".into(),
                        JsonValue::Array(vec![
                            JsonValue::String("cargo".into()),
                            JsonValue::String("test".into()),
                            JsonValue::String("--manifest-path".into()),
                            JsonValue::String("/etc/Cargo.toml".into()),
                        ]),
                    )])),
                )])),
            ),
        ]));
        let err = resolve_manifest(&policy, &test_task(), &linux_rust_profile()).unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden);
    }
}
