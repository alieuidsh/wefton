use std::collections::BTreeMap;
use std::sync::Arc;

use wefton_feature_ports::required_checks::{self, acceptance as brief};

pub mod acceptance;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StoredRecord};

#[path = "verify_checks_store.rs"]
pub(crate) mod verify_checks_store;

/// One check's own limits, as the person wrote them. `None` takes the
/// project budget; a value above the budget is clamped down to it where the
/// check runs, and the enforced value is recorded with the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckLimitsSpec {
    pub wall_s: u64,
    pub cpu_s: u64,
    /// Size texts such as `2g`, or `None` for the budget value.
    pub memory: Option<String>,
    pub processes: Option<u64>,
    /// Size text such as `2g`, or `None` for the budget value.
    pub write: Option<String>,
    /// How long the trial run took, in milliseconds, when one ran.
    pub measured_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckDefinition {
    pub name: String,
    pub argv: Vec<String>,
    pub sandbox: bool,
    pub timeout_s: u64,
    pub limits: CheckLimitsSpec,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckMismatch {
    pub name: String,
    pub claimed: i64,
    pub exit_code: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimComparison {
    pub mismatches: Vec<crate::verify_checks::CheckMismatch>,
    pub failed: Vec<String>,
    pub unclaimed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckStepOutcome {
    Stale,
    NoChecks,
    Failed,
    Skipped,
    NotRunHere,
    Unavailable,
    Passed,
    LimitReached,
    /// A required check could not finish: it hit a limit. Never a failure,
    /// and never sent back to the worker.
    Unfinished,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckStepResult {
    pub outcome: crate::verify_checks::CheckStepOutcome,
    pub evidence: Vec<crate::verify_exec::CheckRunEvidence>,
}

#[derive(Clone)]
pub struct CheckVerifier {
    _state: Arc<dyn StatePorts>,
    _executor: Arc<crate::verify_exec::CheckExecutor>,
    git: Option<Arc<dyn wefton_execution_ports::process::GitRunPort>>,
}

const MAX_TASK_CHECKS: usize = 20;

fn check_name_valid(name: &str) -> bool {
    if name.is_empty() || name.len() > 40 {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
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

fn json_u64(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Signed(n)) if *n >= 0 => Some(*n as u64),
        _ => None,
    }
}

fn field_str(record: &StoredRecord, key: &str) -> Option<String> {
    record
        .fields
        .get(key)
        .and_then(|v| as_str(v).map(str::to_owned))
}

fn judged_evidence(project: &str, entry: &crate::verify_exec::CheckRunEvidence) -> bool {
    matches!(
        crate::verify_exec::check_outcome(project, entry),
        crate::verify_exec::CheckOutcome::Passed | crate::verify_exec::CheckOutcome::Failed { .. }
    )
}

/// A check's own wall clock when the person sets none: a build takes
/// minutes, so the default covers a cold one.
pub fn check_wall_default_s() -> u64 {
    1800
}

/// The widest wall or processor time a check definition may ask for. The
/// project budget clamps it further where the check runs.
const MAX_CHECK_SECONDS: u64 = 86_400;
const MAX_CHECK_PROCESSES: u64 = 1_000_000;
const MAX_CHECK_BYTES: u64 = 1024 * 1024 * 1024 * 1024;

fn check_size_bytes(text: &str) -> Option<u64> {
    wefton_policy_rules::policy_limits::parse_memory_bytes(text)
        .filter(|bytes| (1..=MAX_CHECK_BYTES).contains(bytes))
}

fn unknown_check_field(entry: &BTreeMap<String, JsonValue>) -> Option<&str> {
    const FIELDS: &[&str] = &[
        "argv",
        "cwd",
        "wall_s",
        "cpu_s",
        "memory",
        "processes",
        "write",
        "measured_ms",
        "timeout_s",
    ];
    entry
        .keys()
        .find(|key| !FIELDS.contains(&key.as_str()))
        .map(String::as_str)
}

pub(crate) fn limits_issue(entry: &BTreeMap<String, JsonValue>, sandbox: bool) -> Option<String> {
    // The old wall-clock name reads no more: a policy that still carries
    // it fails here, loudly, instead of running under a silent default.
    if entry.contains_key("timeout_s") {
        return Some("timeout_s is no longer supported, use wall_s".into());
    }
    if let Some(key) = unknown_check_field(entry) {
        let name: String = key.chars().take(100).collect();
        return Some(format!(
            "unknown check field {name:?} / 未知的檢查欄位 {name:?}"
        ));
    }
    let wall = entry.get("wall_s").and_then(json_u64);
    if let Some(wall) = wall
        && !(1..=MAX_CHECK_SECONDS).contains(&wall)
    {
        return Some("wall_s must be 1 to 86400 seconds".into());
    }
    if let Some(cpu) = entry.get("cpu_s").and_then(json_u64)
        && !(1..=MAX_CHECK_SECONDS).contains(&cpu)
    {
        return Some("cpu_s must be 1 to 86400 seconds".into());
    }
    for key in ["memory", "write"] {
        if let Some(text) = entry.get(key).and_then(as_str)
            && check_size_bytes(text).is_none()
        {
            return Some(format!("{key} must be a size like 512m or 2g"));
        }
    }
    if let Some(processes) = entry.get("processes").and_then(json_u64)
        && !(1..=MAX_CHECK_PROCESSES).contains(&processes)
    {
        return Some("processes must be 1 to 1000000".into());
    }
    for key in ["wall_s", "cpu_s", "processes", "measured_ms"] {
        if let Some(value) = entry.get(key)
            && json_u64(value).is_none()
        {
            return Some(format!("{key} must be a positive integer"));
        }
    }
    for key in ["memory", "write"] {
        if let Some(value) = entry.get(key)
            && as_str(value).is_none()
        {
            return Some(format!("{key} must be a size like 512m or 2g"));
        }
    }
    let _ = sandbox;
    None
}

fn limits_from_entry(entry: &BTreeMap<String, JsonValue>, sandbox: bool) -> CheckLimitsSpec {
    let wall_s = entry.get("wall_s").and_then(json_u64).unwrap_or_else(|| {
        if sandbox {
            check_wall_default_s()
        } else {
            host_check_timeout_s()
        }
    });
    // Processor time past the wall clock could never be reached: the wall
    // clock ends the check first. The default follows the wall clock.
    let cpu_s = entry
        .get("cpu_s")
        .and_then(json_u64)
        .unwrap_or(wall_s)
        .min(wall_s);
    CheckLimitsSpec {
        wall_s,
        cpu_s,
        memory: entry.get("memory").and_then(as_str).map(str::to_owned),
        processes: entry.get("processes").and_then(json_u64),
        write: entry.get("write").and_then(as_str).map(str::to_owned),
        measured_ms: entry.get("measured_ms").and_then(json_u64),
    }
}

fn definition_from_entry(
    name: &str,
    entry: &BTreeMap<String, JsonValue>,
    sandbox: bool,
) -> Option<CheckDefinition> {
    let argv_val = entry.get("argv")?;
    let argv = as_array(argv_val)?
        .iter()
        .map(|item| as_str(item).map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    if limits_issue(entry, sandbox).is_some() {
        return None;
    }
    let limits = limits_from_entry(entry, sandbox);
    let timeout_s = limits.wall_s;
    Some(CheckDefinition {
        name: name.to_string(),
        argv,
        sandbox,
        timeout_s,
        limits,
    })
}

/// Why the stored definition of `name` cannot be used, when it cannot: a
/// missing command, or which limit is malformed. Every reason names the
/// check, like the missing-command reason does.
pub fn definition_issue(policy: &JsonValue, name: &str) -> Option<String> {
    if !check_name_valid(name) {
        return Some(format!("check name is invalid: '{name}'"));
    }
    let policy = as_object(policy)?;
    for key in ["checks", "sandbox_checks"] {
        let entry = policy
            .get(key)
            .and_then(as_object)
            .and_then(|map| map.get(name))
            .and_then(as_object);
        if let Some(entry) = entry {
            return limits_issue(entry, key == "sandbox_checks")
                .map(|detail| format!("check limits invalid for '{name}': {detail}"));
        }
    }
    None
}

/// A stored wall clock (under either name) that does not fit in
/// milliseconds: the runner refuses it before anything launches.
fn stored_wall_overflows_ms(policy: &JsonValue, name: &str) -> bool {
    let Some(policy) = as_object(policy) else {
        return false;
    };
    ["checks", "sandbox_checks"].iter().any(|key| {
        policy
            .get(*key)
            .and_then(as_object)
            .and_then(|map| map.get(name))
            .and_then(as_object)
            .and_then(|entry| entry.get("wall_s").and_then(json_u64))
            .is_some_and(|wall| wall.checked_mul(1000).is_none())
    })
}

fn check_names_for_task(_policy: &JsonValue, task: &JsonValue) -> Vec<String> {
    let mut names = Vec::new();
    let meta = as_object(task)
        .and_then(|t| t.get("meta"))
        .and_then(as_object);
    let extra = meta
        .and_then(|m| m.get("checks"))
        .and_then(|c| as_array(c).map(|s| s.to_vec()))
        .unwrap_or_default();
    for item in extra {
        let Some(name) = as_str(&item) else {
            continue;
        };
        if !check_name_valid(name) {
            continue;
        }
        if names.iter().any(|n| n == name) {
            continue;
        }
        names.push(name.to_string());
        if names.len() >= MAX_TASK_CHECKS {
            break;
        }
    }
    names
}

pub fn check_verifier(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    executor: std::sync::Arc<crate::verify_exec::CheckExecutor>,
) -> crate::verify_checks::CheckVerifier {
    CheckVerifier {
        _state: state,
        _executor: executor,
        git: None,
    }
}

impl CheckVerifier {
    pub fn with_git(mut self, git: Arc<dyn wefton_execution_ports::process::GitRunPort>) -> Self {
        self.git = Some(git);
        self
    }
}

pub fn check_definition_of(
    policy: &wefton_foundation::core_error::JsonValue,
    name: &str,
) -> Option<crate::verify_checks::CheckDefinition> {
    if !check_name_valid(name) {
        return None;
    }
    let policy = as_object(policy)?;
    if let Some(host) = policy.get("checks").and_then(as_object)
        && let Some(entry) = host.get(name).and_then(as_object)
    {
        if unknown_check_field(entry).is_some() {
            return None;
        }
        if let Some(definition) = definition_from_entry(name, entry, false) {
            return Some(definition);
        }
    }
    if let Some(sandbox) = policy.get("sandbox_checks").and_then(as_object)
        && let Some(entry) = sandbox.get(name).and_then(as_object)
    {
        return definition_from_entry(name, entry, true);
    }
    None
}

pub fn checks_of_task(
    policy: &wefton_foundation::core_error::JsonValue,
    task: &wefton_foundation::core_error::JsonValue,
) -> Vec<crate::verify_checks::CheckDefinition> {
    check_names_for_task(policy, task)
        .into_iter()
        .filter_map(|name| check_definition_of(policy, &name))
        .collect()
}

pub fn compare_claims(
    claims: &[wefton_review_rules::review_directives::CheckLine],
    evidence: &[crate::verify_exec::CheckRunEvidence],
    project: &str,
) -> crate::verify_checks::ClaimComparison {
    use crate::verify_exec::{CheckOutcome, check_outcome};
    let claimed: BTreeMap<String, i64> = claims
        .iter()
        .map(|line| (line.name.clone(), line.exit_code))
        .collect();
    let mut mismatches = Vec::new();
    let mut failed = Vec::new();
    let mut unclaimed = Vec::new();
    for entry in evidence {
        match check_outcome(project, entry) {
            CheckOutcome::Passed => {
                if !claimed.contains_key(&entry.name) {
                    unclaimed.push(entry.name.clone());
                }
            }
            CheckOutcome::Failed { code } => {
                if !claimed.contains_key(&entry.name) {
                    unclaimed.push(entry.name.clone());
                }
                failed.push(entry.name.clone());
                if claimed.get(&entry.name) == Some(&0) {
                    mismatches.push(CheckMismatch {
                        name: entry.name.clone(),
                        claimed: 0,
                        exit_code: Some(i64::from(code)),
                    });
                }
            }
            CheckOutcome::Unfinished { .. } => {}
            CheckOutcome::CouldNotRun { .. } => {}
        }
    }
    ClaimComparison {
        mismatches,
        failed,
        unclaimed,
    }
}

fn task_reported(task: &StoredRecord) -> bool {
    field_str(task, "state")
        .map(|s| s == "REPORTED")
        .unwrap_or(false)
}

fn report_revision_of(task: &StoredRecord) -> Option<u64> {
    task.fields
        .get("reportRevision")
        .and_then(json_u64)
        .or_else(|| task.fields.get("report_revision").and_then(json_u64))
}

pub fn required_check_definitions(policy: &JsonValue) -> Result<Vec<CheckDefinition>, WeftonError> {
    let invalid = || WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Invalid required check definitions / 必要檢查定義無效".into(),
        details: [(
            "reason".into(),
            JsonValue::String("required_checks_invalid".into()),
        )]
        .into(),
    };
    let fields = as_object(policy).ok_or_else(invalid)?;
    if let Some(value) = fields
        .get("requiredChecks")
        .or_else(|| fields.get("required_checks"))
    {
        let values = as_array(value).ok_or_else(invalid)?;
        validate_name_count(values.len())?;
        if values
            .iter()
            .any(|v| !as_str(v).is_some_and(check_name_valid))
        {
            return Err(invalid());
        }
    }
    let mut definitions = Vec::new();
    for name in required_checks::configured(policy) {
        if definitions
            .iter()
            .any(|check: &CheckDefinition| check.name == name)
        {
            continue;
        }
        definitions.push(check_definition_of(policy, name).ok_or_else(invalid)?);
    }
    Ok(definitions)
}

/// A host tool a check can start: the guest sees the same system folders
/// as a seat, so a tool the host provides there runs in checks too. Tests
/// prepend fixture folders through `WEFTON_TEST_CHECK_TOOLS`.
pub fn host_check_tool_available(tool: &str) -> bool {
    #[cfg(unix)]
    {
        let mut dirs: Vec<std::path::PathBuf> = Vec::new();
        #[cfg(any(test, feature = "test-runtime"))]
        dirs.extend(wefton_foundation::fs_probe::split_paths_var(
            "WEFTON_TEST_CHECK_TOOLS",
        ));
        dirs.extend([
            std::path::PathBuf::from("/usr/bin"),
            std::path::PathBuf::from("/bin"),
        ]);
        wefton_foundation::fs_probe::executable_in_dirs(tool, &dirs)
            || dirs.iter().any(|dir| {
                // Distribution packages often provide a symlink (python3,
                // npm, Maven). Only resolve it into a guest system bind.
                !tool.contains('/')
                    && dir.join(tool).canonicalize().is_ok_and(|target| {
                        let Some(name) = target.file_name().and_then(|n| n.to_str()) else {
                            return false;
                        };
                        target.starts_with("/usr")
                            && target.parent().is_some_and(|parent| {
                                wefton_foundation::fs_probe::executable_in_dirs(
                                    name,
                                    &[parent.to_path_buf()],
                                )
                            })
                    })
            })
    }
    #[cfg(not(unix))]
    {
        let _ = tool;
        false
    }
}

/// Every host tool a check may ever name; anything else is unsupported, not missing.
pub const CHECK_SYSTEM_TOOLS: &[&str] = &[
    "npm", "go", "python3", "pytest", "tox", "mvn", "gradle", "make", "just", "ctest", "dotnet",
    "composer", "bundle", "rspec", "deno", "pnpm", "yarn", "bun",
];

pub fn sandbox_check_executables() -> Vec<String> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let mut allowed = vec!["sh".into()];
        for &tool in CHECK_SYSTEM_TOOLS {
            if host_check_tool_available(tool) {
                allowed.push(tool.into());
            }
        }
        allowed
    }
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    {
        vec!["sh".into()]
    }
}

/// Store definitions validated against the executables the caller probed.
/// Detection and `checks set` pass the same list, so one rule decides what is
/// proposed and what is accepted.
pub fn apply_required_checks(
    policy: &mut JsonValue,
    definitions: &JsonValue,
    allowed: &[String],
) -> Result<(), WeftonError> {
    apply_checks(policy, definitions, allowed)
}

pub fn cargo_check_argv(locked: bool) -> &'static [&'static str] {
    if locked {
        &["cargo", "test", "--offline", "--locked"]
    } else {
        &["cargo", "test", "--offline"]
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub fn apply_detected_cargo_check(policy: &mut JsonValue, locked: bool) -> Result<(), WeftonError> {
    let argv = cargo_check_argv(locked)
        .iter()
        .map(|arg| JsonValue::String((*arg).into()))
        .collect();
    let definition = JsonValue::Object([("argv".into(), JsonValue::Array(argv))].into());
    let definitions = JsonValue::Object([("test".into(), definition)].into());
    apply_checks(policy, &definitions, &["cargo".into()])
}

/// Detection may mix Cargo with other projects. Only its two literal
/// offline argv forms have the privileged toolchain projection. The caller
/// passes the same probed list as `checks set`, so one rule decides both.
pub fn apply_detected_checks(
    policy: &mut JsonValue,
    definitions: &JsonValue,
    allowed: &[String],
) -> Result<(), WeftonError> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64"))
        && let Some(entries) = as_object(definitions)
    {
        for entry in entries.values() {
            let Some(argv) = as_object(entry)
                .and_then(|e| e.get("argv"))
                .and_then(as_array)
            else {
                continue;
            };
            if argv.first().and_then(as_str) == Some("cargo")
                && ![false, true].into_iter().any(|lock| {
                    argv.iter()
                        .filter_map(as_str)
                        .eq(cargo_check_argv(lock).iter().copied())
                })
            {
                return Err(WeftonError {
                    code: ErrorCode::Forbidden,
                    message: "Unrecognized Cargo test command".into(),
                    details: BTreeMap::new(),
                });
            }
        }
    }
    apply_checks(policy, definitions, allowed)
}

fn apply_checks(
    policy: &mut JsonValue,
    definitions: &JsonValue,
    allowed: &[String],
) -> Result<(), WeftonError> {
    let JsonValue::Object(policy) = policy else {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "project policy must be an object".to_string(),
            details: BTreeMap::new(),
        });
    };
    let names = crate::verify_exec::validate_check_definitions(definitions, allowed)?;
    policy.insert("sandbox_checks".into(), definitions.clone());
    policy.insert(
        "required_checks".into(),
        JsonValue::Array(names.into_keys().map(JsonValue::String).collect()),
    );
    Ok(())
}

pub fn has_runner_checks(policy: &JsonValue, task: &StoredRecord) -> bool {
    task_reported(task) && !merge_check_names(policy, task).is_empty()
}

fn merge_check_names(policy: &JsonValue, task: &StoredRecord) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in required_checks::names(policy, &task.fields) {
        if !names.iter().any(|item| item == name) {
            names.push(name.to_owned());
        }
    }
    for name in check_names_for_task(policy, &task_as_json(task)) {
        if !names.iter().any(|n| n == &name) {
            names.push(name);
        }
    }
    names
}

// A successful host precheck already ran the project steps for this report.
// Keep their receipts while the brief's independent commands are pending.
fn project_prechecked(task: &StoredRecord) -> bool {
    brief::has_commands(&task.fields)
        && task
            .fields
            .get("runnerEvidence")
            .and_then(as_object)
            .is_some_and(|e| {
                e.get("precheckVerified") == Some(&JsonValue::Bool(true))
                    && !e.contains_key(brief::COMMIT)
                    && e.get("reportRevision").and_then(json_u64) == report_revision_of(task)
            })
}

fn validate_name_count(count: usize) -> Result<(), WeftonError> {
    if count > MAX_TASK_CHECKS {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "at most 20 distinct check names are allowed".to_string(),
            details: BTreeMap::new(),
        });
    }
    Ok(())
}

fn task_as_json(record: &StoredRecord) -> JsonValue {
    let mut map = record.fields.clone();
    map.insert("id".to_string(), JsonValue::String(record.id.clone()));
    JsonValue::Object(map)
}

/// The outcome of a failed check: rework, or the limit is reached. The
/// round carries the budget from the stored task and loop, like a FAIL does.
pub fn step_outcome_from_comparison(
    comparison: &ClaimComparison,
    evidence: &[crate::verify_exec::CheckRunEvidence],
    task: &StoredRecord,
    policy: &JsonValue,
    round: &crate::review::rework_round::ReworkRound,
    project: &str,
) -> CheckStepOutcome {
    use crate::verify_exec::CheckOutcome;
    if !comparison.failed.is_empty() {
        if round.is_limited() {
            return CheckStepOutcome::LimitReached;
        }
        return CheckStepOutcome::Failed;
    }
    let required = required_checks::names(policy, &task.fields);
    let answer = |entry: &crate::verify_exec::CheckRunEvidence| {
        crate::verify_exec::check_outcome(project, entry)
    };
    if evidence.iter().any(|entry| {
        matches!(answer(entry), CheckOutcome::Unfinished { .. })
            && required.contains(&entry.name.as_str())
    }) {
        CheckStepOutcome::Unfinished
    } else if evidence
        .iter()
        .any(|entry| !judged_evidence(project, entry) && required.contains(&entry.name.as_str()))
    {
        CheckStepOutcome::Unavailable
    } else if evidence
        .iter()
        .any(|entry| !judged_evidence(project, entry))
    {
        CheckStepOutcome::Skipped
    } else {
        CheckStepOutcome::Passed
    }
}

pub fn verify_checks_step(
    verifier: &crate::verify_checks::CheckVerifier,
    task_id: &str,
    report_revision: Option<u64>,
) -> Result<crate::verify_checks::CheckStepResult, wefton_foundation::core_error::WeftonError> {
    let store = verifier._state.store();
    let Some(task) = store.get("tasks", task_id)? else {
        return Err(WeftonError {
            code: ErrorCode::NotFound,
            message: "task not found".to_string(),
            details: BTreeMap::new(),
        });
    };
    if !task_reported(&task) {
        return Ok(CheckStepResult {
            outcome: CheckStepOutcome::Stale,
            evidence: Vec::new(),
        });
    }
    let current_revision = report_revision_of(&task);
    if report_revision.is_some() && report_revision != current_revision {
        return Ok(CheckStepResult {
            outcome: CheckStepOutcome::Stale,
            evidence: Vec::new(),
        });
    }
    let project_id = field_str(&task, "projectId")
        .or_else(|| field_str(&task, "project_id"))
        .ok_or_else(|| WeftonError {
            code: ErrorCode::InvalidInput,
            message: "task missing projectId".to_string(),
            details: BTreeMap::new(),
        })?;
    let Some(project) = store.get("projects", &project_id)? else {
        return Err(WeftonError {
            code: ErrorCode::NotFound,
            message: "project not found".to_string(),
            details: BTreeMap::new(),
        });
    };
    let policy = project
        .fields
        .get("policy")
        .cloned()
        .unwrap_or(JsonValue::Object(BTreeMap::new()));
    let assignee_id = field_str(&task, "assignee");
    let worktree = if let Some(agent_id) = assignee_id.as_deref() {
        store.get("agents", agent_id)?.and_then(|agent| {
            field_str(&agent, "worktree").or_else(|| field_str(&agent, "worktreePath"))
        })
    } else {
        None
    };
    let Some(worktree) = worktree.filter(|w| !w.is_empty()) else {
        if !required_checks::names(&policy, &task.fields).is_empty() {
            let missing = missing_worktree_message(&task.id, assignee_id.as_deref());
            record_unavailable(verifier._state.as_ref(), &task, &policy, &missing)?;
            return Ok(CheckStepResult {
                outcome: CheckStepOutcome::Unavailable,
                evidence: Vec::new(),
            });
        }
        return Ok(CheckStepResult {
            outcome: CheckStepOutcome::NoChecks,
            evidence: Vec::new(),
        });
    };
    let mut names = merge_check_names(&policy, &task);
    let has_acceptance = brief::has_commands(&task.fields);
    if project_prechecked(&task) {
        names.clear();
    } else {
        names.retain(|name| brief::command(&task.fields, name).is_none());
    }
    let record_failure =
        |cause| verify_checks_store::store_refusal(verifier._state.as_ref(), &task, cause);
    if let Err(error) = validate_name_count(names.len()) {
        record_failure(verify_checks_store::fail_record(
            "process",
            "harness",
            concat!(file!(), ":", line!()),
            "runner check count exceeds the precheck limit",
        ));
        return Err(error);
    }
    if names.is_empty() && !has_acceptance {
        return Ok(CheckStepResult {
            outcome: CheckStepOutcome::NoChecks,
            evidence: Vec::new(),
        });
    }

    // A stored wall clock that does not fit in milliseconds refuses the
    // run before anything launches: the runner cannot wait that long. Any
    // other value past a day is not a definition, and the loop below
    // records it unavailable.
    for name in &names {
        if stored_wall_overflows_ms(&policy, name) {
            record_failure(verify_checks_store::fail_record(
                "process",
                "harness",
                concat!(file!(), ":", line!()),
                "runner precheck rejected the configured timeout",
            ));
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "wall_s is too large".to_string(),
                details: BTreeMap::new(),
            });
        }
    }
    if let Some(name) = names
        .iter()
        .find(|name| check_definition_of(&policy, name).is_some_and(|d| !d.sandbox))
    {
        record_failure(verify_checks_store::fail_record(
            "scope/authz",
            "harness",
            concat!(file!(), ":", line!()),
            "verification refused a host check",
        ));
        return Err(host_check_refused(name));
    }
    let mut before = None;
    let mut evidence = Vec::new();
    if has_acceptance {
        let repo = std::path::Path::new(&worktree);
        let space = assignee_id.as_deref().unwrap_or_default();
        let run = |oid: &str| acceptance::run(verifier, &task, repo, oid, space, false);
        let tip = required_checks::string(&task.fields, "tip").unwrap_or_default();
        evidence = run(tip)?;
        if let Some(base) = brief::base(&task.fields) {
            before = task
                .fields
                .get("acceptanceTrial")
                .and_then(as_object)
                .filter(|trial| required_checks::string(trial, "base") == Some(base))
                .and_then(|trial| trial.get("green"))
                .cloned()
                .or_else(|| {
                    if base == tip {
                        Some(acceptance::green_before(&project_id, &evidence))
                    } else {
                        run(base)
                            .ok()
                            .map(|rows| acceptance::green_before(&project_id, &rows))
                    }
                });
        }
    }
    let snapshot = wefton_feature_ports::review_freshness::repair_tip(&task.fields)
        .map(|tip| {
            let git = verifier.git.as_deref().ok_or_else(|| WeftonError {
                code: ErrorCode::Unsupported,
                message: "Git is unavailable for checks on the reviewer repair / 無法使用 Git 檢查審查者的修補".into(),
                details: BTreeMap::new(),
            })?;
            let fs = verifier._state.filesystem();
            crate::review_copy::archive_copy::check_snapshot(
                fs,
                git,
                &fs.bound_data_root()?,
                std::path::Path::new(&worktree),
                tip,
            )
        })
        .transpose()?;
    // Red-listed files the repair copy hides: the fact every row carries.
    let withheld: Vec<(String, bool)> = snapshot
        .as_ref()
        .map(|(_, withheld)| withheld.clone())
        .unwrap_or_default();
    let worktree = snapshot.as_ref().map_or(worktree, |(trust, _)| {
        trust.repo().dir().join("wt").to_string_lossy().into_owned()
    });
    let required = required_checks::names(&policy, &task.fields);
    let review = wefton_mods::task_review(&policy, task.fields.get("mod"));
    let rerun = review.rerun_failed_once;
    let mut unstable = Vec::new();
    let mut not_run_here = Vec::new();
    for name in names {
        let Some(definition) = check_definition_of(&policy, &name) else {
            let message = definition_issue(&policy, &name)
                .unwrap_or_else(|| format!("Check '{name}' has no command in the project policy / 專案政策未指定檢查「{name}」的指令"));
            evidence.push(unavailable_row(name, Vec::new(), message, None));
            continue;
        };
        let temp_parent = verifier._state.filesystem().bound_data_root()?.join("tmp");
        let allowed_executables = if cfg!(all(target_os = "linux", target_arch = "x86_64"))
            && definition.argv.first().map(String::as_str) == Some("cargo")
        {
            crate::check_plan::validate_step_argv(&definition.name, &definition.argv)?;
            crate::check_plan::allowed_executables_for(&definition.argv)
        } else {
            sandbox_check_executables()
        };
        let request = crate::verify_exec::RunChecksRequest {
            root: std::path::PathBuf::from(&worktree),
            temp_parent,
            cwd: crate::check_plan::check_workdir(std::path::Path::new(&worktree), &policy, &name)?,
            // Bounded at parse (at most a day), so this cannot overflow.
            timeout_ms: definition.timeout_s * 1000,
            commands: vec![definition],
            log_dir: std::path::PathBuf::from("verify"),
            allowed_executables,
            sandbox_work_read_write: true,
            data_dir: None,
            project_id: Some(project_id.clone()),
            space_id: assignee_id.clone().unwrap_or_default(),
            refs: Vec::new(),
            cancel_ref: Some(task_id.to_string()),
            cancel_phase: crate::verify_copy_holds::CheckTaskPhase::Reported,
            hidden: (!withheld.is_empty())
                .then(|| wefton_contracts::review_wait::HiddenFact::from_withheld(&withheld)),
        };
        match crate::verify_exec::run_checks(verifier._executor.as_ref(), &request) {
            Ok(rows) => {
                // A red check runs once more, alone; one that then passes is
                // unstable, not a reason to send the work back. Only a
                // judged failure re-runs: a limit stop is definitive, and
                // nothing unjudged can turn green.
                use crate::verify_exec::{CheckOutcome, check_outcome};
                let green = |row: &crate::verify_exec::CheckRunEvidence| {
                    matches!(check_outcome(&project_id, row), CheckOutcome::Passed)
                };
                let red = rows.iter().any(|row| {
                    matches!(check_outcome(&project_id, row), CheckOutcome::Failed { .. })
                });
                let again = (rerun && red)
                    .then(|| {
                        crate::verify_exec::run_checks(verifier._executor.as_ref(), &request).ok()
                    })
                    .flatten()
                    .filter(|again| !again.is_empty() && again.iter().all(green));
                match again {
                    Some(again) => {
                        unstable.push(name);
                        evidence.extend(again);
                    }
                    None => evidence.extend(rows),
                }
            }
            Err(error) if required_checks::cargo_target_unavailable(&error) => {
                not_run_here.push(verify_checks_store::missing_target_row(
                    name,
                    &request.commands[0].argv,
                    error.message,
                ));
            }
            Err(error)
                if (!evidence.is_empty() || !not_run_here.is_empty()) && !required.is_empty() =>
            {
                let argv = request
                    .commands
                    .into_iter()
                    .next()
                    .map_or_else(Vec::new, |check| check.argv);
                let message = match argv.first() {
                    Some(program) => {
                        format!("Command {program} / 指令 {program}：{}", error.message)
                    }
                    None => error.message,
                };
                evidence.push(unavailable_row(name, argv, message, None));
                break;
            }
            Err(error) => {
                if matches!(
                    error.code,
                    ErrorCode::Forbidden | ErrorCode::Unsupported | ErrorCode::ApprovalRequired
                ) {
                    record_failure(
                        verify_checks_store::first_failed_check(&project_id, &evidence)
                            .unwrap_or_else(|| {
                                verify_checks_store::fail_record(
                                    "scope/authz",
                                    "harness",
                                    concat!(file!(), ":", line!()),
                                    "check execution was refused",
                                )
                            }),
                    );
                }
                return Err(error);
            }
        }
    }
    let summary = field_str(&task, "summary").unwrap_or_default();
    let claims = wefton_review_rules::review_directives::review_checks_of(&summary);
    let comparison = compare_claims(&claims, &evidence, &project_id);
    let limit = review.max_rework_rounds;
    // The same round the check return decides with: what failed is the first
    // failing check at this report revision, so a passed loop reopens into a
    // new cycle here exactly as it does on the return path.
    let round = if let Some(first) = comparison.failed.first() {
        let revision = report_revision_of(&task).unwrap_or(0);
        let run_id = evidence
            .iter()
            .find(|entry| &entry.name == first)
            .map(|entry| entry.run_id.as_str())
            .filter(|run| !run.is_empty());
        crate::review::rework_round::ReworkRound::for_fail(
            store,
            task_id,
            crate::review::rework_round::Failure::Check {
                report_revision: revision,
                check_name: first,
                run_id,
            },
            limit,
        )?
    } else {
        crate::review::rework_round::ReworkRound::at_stored(0, 0, limit)
    };
    let mut outcome =
        step_outcome_from_comparison(&comparison, &evidence, &task, &policy, &round, &project_id);
    if !not_run_here.is_empty()
        && matches!(
            outcome,
            CheckStepOutcome::Passed | CheckStepOutcome::Skipped
        )
    {
        outcome = CheckStepOutcome::NotRunHere;
    }
    verify_checks_store::store_check_evidence(
        verifier._state.as_ref(),
        &task,
        &evidence,
        &outcome,
        &unstable,
        not_run_here,
        before,
    )?;
    Ok(CheckStepResult { outcome, evidence })
}

fn unavailable_row(
    name: String,
    argv: Vec<String>,
    message: String,
    hidden: Option<wefton_contracts::review_wait::HiddenFact>,
) -> crate::verify_exec::CheckRunEvidence {
    let held = wefton_foundation::redact::held_value_registry();
    let message = wefton_foundation::redact::scrub_secrets(&message, &held);
    crate::verify_exec::CheckRunEvidence {
        name,
        argv,
        hidden,
        exit_code: None,
        timed_out: false,
        duration_ms: 0,
        log_path: String::new(),
        log_sha256: String::new(),
        run_id: String::new(),
        spawn_error: Some(message.chars().take(1500).collect()),
        isolation: crate::verify_exec::CheckIsolation::Process,
        infra_error: true,
        stdout_tail: None,
        stderr_tail: None,
        output_truncated: false,
        source_hash: None,
        applied: None,
        limit: None,
    }
}

/// Record why the report could not be checked when the executor or its preflight refused it.
pub fn record_unavailable(
    state: &dyn StatePorts,
    task: &StoredRecord,
    policy: &JsonValue,
    message: &str,
) -> Result<(), WeftonError> {
    let evidence: Vec<_> = required_checks::names(policy, &task.fields)
        .into_iter()
        .filter(|name| !project_prechecked(task) || brief::command(&task.fields, name).is_some())
        .map(|name| {
            if let Some(argv) = brief::command(&task.fields, name) {
                return unavailable_row(
                    name.into(),
                    acceptance::string_list(argv),
                    message.into(),
                    None,
                );
            }
            let argv = check_definition_of(policy, name).map_or_else(Vec::new, |check| check.argv);
            if let Some(issue) = definition_issue(policy, name) {
                return unavailable_row(name.into(), argv, issue, None);
            }
            let detail = argv.first().map_or_else(
                || "No command / 未指定指令".into(),
                |program| format!("Command {program} / 指令 {program}"),
            );
            unavailable_row(name.into(), argv, format!("{detail}: {message}"), None)
        })
        .collect();
    verify_checks_store::store_check_evidence(
        state,
        task,
        &evidence,
        &CheckStepOutcome::Unavailable,
        &[],
        Vec::new(),
        None,
    )
}

fn missing_worktree_message(task_id: &str, assignee: Option<&str>) -> String {
    match assignee {
        Some(assignee) => {
            format!(
                "Worker worktree is missing for assignee {assignee} (task {task_id}) / 找不到任務 {task_id} 承辦者 {assignee} 的工作樹"
            )
        }
        None => format!(
            "Worker worktree is missing: task {task_id} has no assignee / 任務 {task_id} 尚未指派，沒有工作樹"
        ),
    }
}

fn host_check_refused(name: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "host check definitions are refused; verification runs sandboxed checks only"
            .to_string(),
        details: BTreeMap::from([
            (
                "reason".to_string(),
                JsonValue::String("host_check_refused".to_string()),
            ),
            ("check".to_string(), JsonValue::String(name.to_string())),
        ]),
    }
}

pub fn host_check_timeout_s() -> u64 {
    600
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_worktree_names_assignee_and_task() {
        assert_eq!(
            missing_worktree_message("task_1", Some("w1")),
            "Worker worktree is missing for assignee w1 (task task_1) / 找不到任務 task_1 承辦者 w1 的工作樹"
        );
        assert_eq!(
            missing_worktree_message("task_1", None),
            "Worker worktree is missing: task task_1 has no assignee / 任務 task_1 尚未指派，沒有工作樹"
        );
    }

    #[test]
    fn names_over_20() {
        assert_eq!(
            validate_name_count(21).err().map(|e| e.code),
            Some(ErrorCode::InvalidInput)
        );
        assert!(validate_name_count(20).is_ok());
    }

    #[test]
    fn rework_limit_reached() {
        let task = StoredRecord {
            id: "task".into(),
            version: 1,
            fields: BTreeMap::from([("reworkLimitReached".into(), JsonValue::Bool(true))]),
        };
        let comparison = ClaimComparison {
            mismatches: vec![],
            failed: vec!["lint".into()],
            unclaimed: vec![],
        };
        let spent = crate::review::rework_round::ReworkRound::at_stored(4, 0, 3);
        assert_eq!(
            step_outcome_from_comparison(&comparison, &[], &task, &JsonValue::Null, &spent, "p"),
            CheckStepOutcome::LimitReached
        );
        let open = crate::review::rework_round::ReworkRound::at_stored(2, 0, 3);
        assert_eq!(
            step_outcome_from_comparison(&comparison, &[], &task, &JsonValue::Null, &open, "p"),
            CheckStepOutcome::Failed
        );
    }

    fn entry(pairs: &[(&str, JsonValue)]) -> BTreeMap<String, JsonValue> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect()
    }

    #[test]
    fn check_limits_parse_with_defaults() {
        let argv = JsonValue::Array(vec![JsonValue::String("sh".into())]);
        let bare = definition_from_entry("check", &entry(&[("argv", argv.clone())]), true).unwrap();
        assert_eq!(bare.timeout_s, 1800);
        assert_eq!(bare.limits.wall_s, 1800);
        assert_eq!(bare.limits.cpu_s, 1800);
        assert_eq!(bare.limits.memory, None);
        assert_eq!(bare.limits.processes, None);
        assert_eq!(bare.limits.write, None);
        let host = definition_from_entry("check", &entry(&[("argv", argv)]), false).unwrap();
        assert_eq!(host.timeout_s, 600);
        // The old wall-clock name is refused, never read: no silent
        // default for a policy that still carries it.
        let old = entry(&[
            (
                "argv",
                JsonValue::Array(vec![JsonValue::String("sh".into())]),
            ),
            ("timeout_s", JsonValue::Number(JsonNumber::Signed(30))),
        ]);
        assert_eq!(
            limits_issue(&old, true).as_deref(),
            Some("timeout_s is no longer supported, use wall_s")
        );
        assert!(definition_from_entry("check", &old, true).is_none());
        // Processor time past the wall clock could never be reached.
        let capped = definition_from_entry(
            "check",
            &entry(&[
                (
                    "argv",
                    JsonValue::Array(vec![JsonValue::String("sh".into())]),
                ),
                ("wall_s", JsonValue::Number(JsonNumber::Signed(60))),
                ("cpu_s", JsonValue::Number(JsonNumber::Signed(600))),
            ]),
            true,
        )
        .unwrap();
        assert_eq!(capped.limits.cpu_s, 60);
    }

    #[test]
    fn check_limits_shapes_refused() {
        let argv = JsonValue::Array(vec![JsonValue::String("sh".into())]);
        for (key, value) in [
            ("wall_s", JsonValue::Number(JsonNumber::Signed(0))),
            ("wall_s", JsonValue::Number(JsonNumber::Signed(100_000))),
            ("cpu_s", JsonValue::Number(JsonNumber::Signed(-5))),
            ("memory", JsonValue::String("huge".into())),
            ("memory", JsonValue::Number(JsonNumber::Signed(8))),
            ("write", JsonValue::String("".into())),
            ("processes", JsonValue::Number(JsonNumber::Signed(0))),
        ] {
            let issue = limits_issue(&entry(&[("argv", argv.clone()), (key, value)]), true);
            assert!(issue.is_some(), "{key} shape accepted");
        }
        assert!(limits_issue(&entry(&[("argv", argv)]), true).is_none());
        let policy = JsonValue::Object(BTreeMap::from([(
            "sandbox_checks".to_string(),
            JsonValue::Object(BTreeMap::from([(
                "bad".to_string(),
                JsonValue::Object(entry(&[
                    (
                        "argv",
                        JsonValue::Array(vec![JsonValue::String("sh".into())]),
                    ),
                    ("memory", JsonValue::String("huge".into())),
                ])),
            )])),
        )]));
        assert!(check_definition_of(&policy, "bad").is_none());
        assert_eq!(
            definition_issue(&policy, "bad").as_deref(),
            Some("check limits invalid for 'bad': memory must be a size like 512m or 2g")
        );
        assert_eq!(definition_issue(&policy, "missing"), None);
    }

    #[test]
    fn limit_hits_are_never_judged_or_failed() {
        use crate::verify_exec::{AppliedCheckLimits, CheckLimitHit, CheckLimitKind};
        use wefton_execution_ports::isolation_backend::CheckLimitRaise;
        let own = |key| CheckLimitRaise { own: true, key };
        let hit = |name: &str| crate::verify_exec::CheckRunEvidence {
            name: name.into(),
            argv: vec!["sh".into()],
            hidden: None,
            exit_code: Some(137),
            timed_out: false,
            duration_ms: 1,
            log_path: String::new(),
            log_sha256: String::new(),
            run_id: String::new(),
            spawn_error: None,
            isolation: crate::verify_exec::CheckIsolation::Native,
            infra_error: false,
            stdout_tail: None,
            stderr_tail: None,
            output_truncated: false,
            source_hash: None,
            applied: Some(AppliedCheckLimits {
                wall_ms: 1_800_000,
                cpu_s: 1800,
                cores_bp: 60_000,
                memory_bytes: Some(1024),
                processes: 256,
                write_bytes: 1024,
                raise: wefton_execution_ports::isolation_backend::CheckLimitRaises {
                    wall: own("wall_s"),
                    cpu: own("cpu_s"),
                    memory: own("memory"),
                    processes: own("processes"),
                    write: own("write"),
                    cores: CheckLimitRaise {
                        own: false,
                        key: "cpu.total",
                    },
                },
                role: "worker".into(),
            }),
            limit: Some(CheckLimitHit {
                kind: CheckLimitKind::Memory,
                value: 1024,
                raise: wefton_execution_ports::isolation_backend::CheckLimitRaise {
                    own: true,
                    key: "memory",
                },
                role: "worker".into(),
            }),
        };
        let evidence = vec![hit("configured-check")];
        assert!(!judged_evidence("p", &evidence[0]));
        assert!(super::verify_checks_store::first_failed_check("p", &evidence).is_none());
        let task = StoredRecord {
            id: "task".into(),
            version: 1,
            fields: BTreeMap::new(),
        };
        let policy = JsonValue::Object(BTreeMap::from([(
            "required_checks".to_string(),
            JsonValue::Array(vec![JsonValue::String("configured-check".into())]),
        )]));
        let round = crate::review::rework_round::ReworkRound::at_stored(1, 0, 3);
        assert_eq!(
            step_outcome_from_comparison(
                &ClaimComparison {
                    mismatches: vec![],
                    failed: vec![],
                    unclaimed: vec![],
                },
                &evidence,
                &task,
                &policy,
                &round,
                "p",
            ),
            CheckStepOutcome::Unfinished
        );
    }
}
