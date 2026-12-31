#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsernsMode {
    KeepId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelinuxLabel {
    LowerZ,
    UpperZ,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkAccess {
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxKind {
    Container,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoleLimits {
    pub memory: String,
    pub cpus: f64,
    pub pids_limit: u64,
    pub timeout_ms: u64,
    pub timeout_ms_explicit: Option<u64>,
    pub idle_ms: Option<u64>,
    pub tool_max_ms: Option<u64>,
    pub total_ms: Option<u64>,
    pub first_event_ms: Option<u64>,
    pub work_access: crate::iso_policy::WorkAccess,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoleOverrides {
    pub memory: Option<String>,
    pub cpus: Option<f64>,
    pub pids_limit: Option<u64>,
    pub timeout_ms: Option<u64>,
    pub idle_ms: Option<u64>,
    pub tool_max_ms: Option<u64>,
    pub total_ms: Option<u64>,
    pub first_event_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressPolicy {
    pub allow: Vec<String>,
    pub per_runtime: std::collections::BTreeMap<String, Vec<String>>,
    pub ports: Vec<u16>,
    pub proxy_port: u16,
    pub dns: Vec<String>,
    pub max_labels: u32,
    pub log_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataMount {
    pub name: String,
    pub host: String,
    pub agents: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSetupByRuntime {
    pub python_requirements: Vec<String>,
    pub python_packages: Vec<String>,
    pub commands: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSetup {
    pub python_requirements: Vec<String>,
    pub python_packages: Vec<String>,
    pub commands: Vec<String>,
    pub env_dir: String,
    pub build_timeout_minutes: Option<u32>,
    pub allow_base_fallback: Option<bool>,
    pub python: Option<String>,
    pub by_runtime:
        Option<std::collections::BTreeMap<String, crate::iso_policy::ProjectSetupByRuntime>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SandboxPolicy {
    pub kind: crate::iso_policy::SandboxKind,
    pub runtime: String,
    pub executable: String,
    pub image: String,
    pub network: wefton_contracts::platform_policy_records::NetworkMode,
    pub memory: Option<String>,
    pub cpus: Option<f64>,
    pub pids_limit: Option<u64>,
    pub roles: std::collections::BTreeMap<String, crate::iso_policy::RoleOverrides>,
    pub state_dirs: std::collections::BTreeMap<String, String>,
    pub login_dirs: std::collections::BTreeMap<String, String>,
    pub worktree_roots: Vec<String>,
    pub data_mounts: Vec<crate::iso_policy::DataMount>,
    pub userns: Option<crate::iso_policy::UsernsMode>,
    pub selinux_label: Option<crate::iso_policy::SelinuxLabel>,
    pub egress: Option<crate::iso_policy::EgressPolicy>,
    pub project_setup: Option<crate::iso_policy::ProjectSetup>,
    pub env_forward: Vec<String>,
    pub project_mcp: Option<String>,
}

pub fn normalize_sandbox(
    input: &wefton_foundation::core_error::JsonValue,
) -> Result<Option<crate::iso_policy::SandboxPolicy>, wefton_foundation::core_error::WeftonError> {
    let raw = match input {
        JsonValue::Null => return Ok(None),
        JsonValue::Object(map) => map,
        _ => return Err(bad("sandbox must be an object")),
    };
    keys_ok(raw, TOP_LEVEL_KEYS, "sandbox", false)?;
    if let Some(kind) = raw.get("kind").filter(|k| str_of(k) != Some("container")) {
        return Err(bad_with("sandbox.kind must be \"container\"", "kind", kind));
    }
    if let Some(backend) = raw
        .get("backend")
        .filter(|v| !matches!(str_of(v), Some("bubblewrap")))
    {
        return Err(bad_with(
            "sandbox.backend must be bubblewrap",
            "backend",
            backend,
        ));
    }
    if let Some(runtime) = raw
        .get("runtime")
        .filter(|r| !matches!(str_of(r), Some("bubblewrap")))
    {
        return Err(bad_with(
            "sandbox.runtime must be bubblewrap",
            "runtime",
            runtime,
        ));
    }
    let runtime = raw
        .get("runtime")
        .and_then(str_of)
        .unwrap_or_else(|| raw.get("backend").and_then(str_of).unwrap_or("bubblewrap"));
    if raw
        .get("backend")
        .and_then(str_of)
        .is_some_and(|backend| backend != runtime)
    {
        return Err(bad("sandbox backend and runtime must match"));
    }
    let executable = check_executable(raw.get("executable"))?;
    let image = check_image(raw.get("image"))?;
    let network = match raw.get("network").and_then(str_of) {
        Some("full") => NetworkMode::Full,
        Some("none") => NetworkMode::None,
        Some("allowlist") => NetworkMode::Allowlist,
        _ => {
            let m = "sandbox.network must be full, none or allowlist";
            return Err(bad_with(
                m,
                "network",
                raw.get("network").unwrap_or(&JsonValue::Null),
            ));
        }
    };
    not_null(raw, "memory cpus pidsLimit", "sandbox")?;
    check_image_name(&image)?;
    let (memory, cpus, pids_limit) = check_limits(raw)?;
    let mcp = |v: &JsonValue| host_mount_source(Some(v), "sandbox.project_mcp", cfg!(windows));
    let allowlist = matches!(network, NetworkMode::Allowlist);
    let egress = |v: Option<&JsonValue>| v.or(allowlist.then_some(&EMPTY)).map(normalize_egress);
    check_gpus_ignored(raw.get("gpus"))?;
    let roles = roles_of(raw.get("roles"))?;
    let state_dirs = folder_map(raw.get("state_dirs"), "state_dirs")?;
    let login_dirs = folder_map(raw.get("login_dirs"), "login_dirs")?;
    validate_plugin_images(raw.get("plugin_images"))?;
    let policy = SandboxPolicy {
        kind: SandboxKind::Container,
        runtime: runtime.to_string(),
        executable,
        image,
        network,
        memory,
        cpus,
        pids_limit,
        roles,
        state_dirs,
        login_dirs,
        project_setup: opt(raw, "project_setup", project_setup_of)?,
        worktree_roots: worktree_roots_of(raw.get("worktree_roots"))?,
        data_mounts: data_mounts_of(raw.get("data_mounts"))?,
        userns: closed(raw, "userns", &["keep-id"], "null or keep-id")?.map(|_| UsernsMode::KeepId),
        selinux_label: closed(raw, "selinuxLabel", &["z", "Z"], "null, z or Z")?.map(selinux),
        env_forward: opt(raw, "env_forward", env_forward_of)?.unwrap_or_default(),
        project_mcp: opt(raw, "project_mcp", mcp)?,
        egress: egress(raw.get("egress")).transpose()?,
    };
    Ok(Some(policy))
}

fn check_gpus_ignored(value: Option<&JsonValue>) -> Res<()> {
    match value {
        None => Ok(()),
        Some(JsonValue::Array(items)) if items.is_empty() => Ok(()),
        _ => Err(fail(
            ErrorCode::Unsupported,
            "not supported in this release",
            vec![
                ("reason", text("sandbox_gpus_not_in_first_release")),
                ("message_zh_tw", text("此版本不支援圖形處理器")),
            ],
        )),
    }
}

pub fn role_limits(
    policy: Option<&crate::iso_policy::SandboxPolicy>,
    role: &str,
    host_memory_bytes: u64,
    max_concurrent: u32,
) -> Result<crate::iso_policy::RoleLimits, wefton_foundation::core_error::WeftonError> {
    let base = role_table(role)?;
    let override_role = match role {
        "engineer" | "researcher" => "worker",
        "dispatcher" | "integrator" => "reviewer",
        _ => role,
    };
    let over = policy.and_then(|p| p.roles.get(override_role));
    let pick = |f: fn(&RoleOverrides) -> Option<u64>| over.and_then(f);
    let share_mib = match max_concurrent {
        0 => u128::MAX,
        n => u128::from(host_memory_bytes) / (2 * u128::from(n) * 1_048_576),
    };
    let top = |f: fn(&SandboxPolicy) -> Option<u64>| policy.and_then(f);
    let operator_memory = over.and_then(|o| o.memory.clone());
    let operator_memory = operator_memory.or_else(|| policy.and_then(|p| p.memory.clone()));
    if policy.is_some() && operator_memory.is_none() && share_mib < 1 {
        return Err(bad(
            "host memory share is below 1 MiB; reduce limits.runner.maxConcurrent",
        ));
    }
    let memory = operator_memory.unwrap_or_else(|| match policy {
        Some(_) if share_mib < base.mib => format!("{share_mib}m"),
        _ => base.memory.to_string(),
    });
    let cpus = over
        .and_then(|o| o.cpus)
        .or_else(|| policy.and_then(|p| p.cpus));
    let timeout_ms_explicit = pick(|o| o.timeout_ms);
    Ok(RoleLimits {
        memory,
        cpus: cpus.unwrap_or_else(|| {
            if cfg!(target_os = "linux") && shares_seat_resources(role) {
                crate::space_budget::cpu_machine_pool_cores(host_logical_cpus())
            } else {
                base.cpus
            }
        }),
        pids_limit: pick(|o| o.pids_limit)
            .or(top(|p| p.pids_limit))
            .unwrap_or_else(|| default_task_limit(role, host_logical_cpus())),
        timeout_ms: timeout_ms_explicit.unwrap_or(LAUNCH_TIMEOUT_MS),
        timeout_ms_explicit,
        idle_ms: pick(|o| o.idle_ms),
        tool_max_ms: pick(|o| o.tool_max_ms),
        total_ms: pick(|o| o.total_ms),
        first_event_ms: pick(|o| o.first_event_ms),
        work_access: base.access,
    })
}

pub fn validate_env_names(
    names: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if names.len() > MAX_ENV_NAMES {
        return Err(bad("envNames must be an array of at most 32 names"));
    }
    for name in names {
        let b = name.as_bytes();
        let upper = |c: &u8| c.is_ascii_uppercase() || *c == b'_';
        let shape =
            b.first().is_some_and(upper) && b.iter().all(|c| upper(c) || c.is_ascii_digit());
        let refusal = match name.as_str() {
            _ if !shape => {
                "an environment name must be an upper-case identifier (letters, digits, underscores)"
            }
            n if n.starts_with("WEFTON_") => "WEFTON_ variables never reach an agent",
            "HOME" => "HOME is set by the sandbox",
            _ => continue,
        };
        return Err(bad_with(refusal, "name", &text(name)));
    }
    let distinct: std::collections::BTreeSet<&String> = names.iter().collect();
    if distinct.len() != names.len() {
        return Err(bad("envNames must be distinct"));
    }
    Ok(())
}

pub fn validate_egress_keys(
    egress: &crate::iso_policy::EgressPolicy,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    crate::egress_rules::check_egress(egress)
}

pub fn max_allow_domains() -> usize {
    64
}

pub fn max_egress_ports() -> usize {
    16
}

pub fn max_dns_servers() -> usize {
    4
}

pub fn max_env_names() -> usize {
    MAX_ENV_NAMES
}

pub fn launch_timeout_default_ms() -> u64 {
    LAUNCH_TIMEOUT_MS
}

use crate::egress_rules::{normalize_egress, project_setup_of, roles_of};
use crate::launch_plan::{
    data_mounts_of, env_forward_of, folder_map, host_mount_source, validate_plugin_images,
    worktree_roots_of,
};
use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};

pub(crate) type Obj = BTreeMap<String, JsonValue>;
pub(crate) type Res<T> = Result<T, WeftonError>;

const LAUNCH_TIMEOUT_MS: u64 = 6 * 60 * 60_000;
const MAX_ENV_NAMES: usize = 32;
const MIN_SEAT_TASKS: u64 = 1024;
const MAX_SANDBOX_TASKS: u64 = 8192;
static EMPTY: JsonValue = JsonValue::Object(BTreeMap::new());
const TOP_LEVEL_KEYS: &str = "kind backend runtime executable image network memory cpus pidsLimit roles \
    state_dirs login_dirs plugin_images worktree_roots data_mounts userns selinuxLabel egress \
    project_setup gpus env_forward project_mcp write read_only";

pub(crate) struct RoleBase {
    memory: &'static str,
    mib: u128,
    pub(crate) cpus: f64,
    access: WorkAccess,
}

pub(crate) fn fail(code: ErrorCode, message: &str, details: Vec<(&str, JsonValue)>) -> WeftonError {
    let map: Obj = details
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    wefton_error(
        code,
        message,
        &map,
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(crate) fn bad(message: &str) -> WeftonError {
    fail(ErrorCode::InvalidInput, message, vec![])
}

pub(crate) fn bad_with(message: &str, key: &str, value: &JsonValue) -> WeftonError {
    fail(ErrorCode::InvalidInput, message, vec![(key, value.clone())])
}

pub(crate) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

pub(crate) fn str_of(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(s) => Some(s),
        _ => None,
    }
}

pub(crate) fn opt<T>(obj: &Obj, key: &str, f: impl FnOnce(&JsonValue) -> Res<T>) -> Res<Option<T>> {
    obj.get(key).map(f).transpose()
}

pub(crate) fn int_in<T: TryFrom<i128>>(value: &JsonValue, min: i128, max: i128) -> Option<T> {
    let n = match value {
        JsonValue::Number(JsonNumber::Signed(n)) => i128::from(*n),
        JsonValue::Number(JsonNumber::Unsigned(n)) => i128::from(*n),
        JsonValue::Number(JsonNumber::Float(f)) if f.fract() == 0.0 && f.abs() < 1e30 => *f as i128,
        _ => return None,
    };
    (min..=max)
        .contains(&n)
        .then(|| T::try_from(n).ok())
        .flatten()
}

pub(crate) fn json_text(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(b) => b.to_string(),
        JsonValue::Number(JsonNumber::Signed(n)) => n.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(n)) => n.to_string(),
        JsonValue::Number(JsonNumber::Float(f)) => f.to_string(),
        JsonValue::Array(_) => "[array]".to_string(),
        JsonValue::Object(_) => "{object}".to_string(),
        JsonValue::String(s) => {
            let escaped: String = s.chars().map(json_char).collect();
            format!("\"{escaped}\"")
        }
    }
}

fn json_char(c: char) -> String {
    match c {
        '"' | '\\' => format!("\\{c}"),
        '\n' => "\\n".to_string(),
        '\r' => "\\r".to_string(),
        '\t' => "\\t".to_string(),
        c if (c as u32) < 0x20 => format!("\\u{:04x}", c as u32),
        c => c.to_string(),
    }
}

pub(crate) fn keys_ok(obj: &Obj, allowed: &str, at: &str, egress: bool) -> Res<()> {
    let Some(key) = obj
        .keys()
        .find(|k| !allowed.split_whitespace().any(|a| a == *k))
    else {
        return Ok(());
    };
    let mut details = vec![("key", text(key))];
    if egress {
        details.insert(0, ("reason", text("egress_invalid")));
    }
    let message = format!("{at} has unknown key {key}");
    Err(fail(ErrorCode::InvalidInput, &message, details))
}

pub(crate) fn not_null(obj: &Obj, keys: &str, at: &str) -> Res<()> {
    let null = |k: &&str| matches!(obj.get(*k), Some(JsonValue::Null));
    match keys.split_whitespace().find(null) {
        None => Ok(()),
        Some(key) => Err(bad_with(
            &format!("{at}.{key} must not be null"),
            "key",
            &text(key),
        )),
    }
}

pub(crate) fn is_plugin_id(id: &str) -> bool {
    let b = id.as_bytes();
    let rest_ok = b
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c));
    (1..=128).contains(&b.len()) && b[0].is_ascii_alphanumeric() && rest_ok
}

fn closed(raw: &Obj, key: &str, set: &[&str], shape: &str) -> Res<Option<usize>> {
    let value = match raw.get(key) {
        None | Some(JsonValue::Null) => return Ok(None),
        Some(v) => v,
    };
    let found = set.iter().position(|name| str_of(value) == Some(name));
    let message = format!("sandbox.{key} must be {shape}");
    found
        .map(Some)
        .ok_or_else(|| bad_with(&message, key, value))
}

fn selinux(index: usize) -> SelinuxLabel {
    match index {
        0 => SelinuxLabel::LowerZ,
        _ => SelinuxLabel::UpperZ,
    }
}

fn is_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    let drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b"/\\".contains(&b[2]);
    path.starts_with('/') || (cfg!(windows) && (path.starts_with('\\') || drive))
}

fn check_executable(value: Option<&JsonValue>) -> Res<String> {
    let Some(path) = value.and_then(str_of).filter(|p| is_absolute(p)) else {
        return Err(bad(
            "sandbox.executable must be an absolute path to the bubblewrap binary",
        ));
    };
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".cmd") || lower.ends_with(".bat") {
        let m = "sandbox.executable must not be a batch shim; give the native bwrap binary";
        return Err(bad_with(m, "executable", &text(path)));
    }
    Ok(path.to_string())
}

pub(crate) fn check_image(value: Option<&JsonValue>) -> Res<String> {
    let Some(image) = value.and_then(str_of).filter(|s| !s.is_empty()) else {
        return Err(bad(
            "sandbox.image must be a pinned image: name:tag or name@sha256:<digest>",
        ));
    };
    let refuse = |m: &str| Err(bad_with(m, "image", &text(image)));
    let (body, digest) = image
        .split_once('@')
        .map_or((image, None), |(b, d)| (b, Some(d)));
    let hex = digest.map(|d| d.strip_prefix("sha256:").unwrap_or(""));
    let hex_ok =
        |h: &str| h.len() == 64 && h.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
    if hex.is_some_and(|h| !hex_ok(h)) {
        return refuse("sandbox.image digest must be @sha256: followed by 64 hex digits");
    }
    let colon = body
        .rfind(':')
        .filter(|c| body.rfind('/').is_none_or(|slash| *c > slash));
    let tag = colon.map(|c| &body[c + 1..]);
    match tag {
        None if digest.is_none() => refuse(
            "sandbox.image needs an explicit tag or a sha256 digest; an untagged image means latest",
        ),
        Some("latest") => refuse("sandbox.image must not use the latest tag"),
        Some(t) if !tag_ok(t) => refuse("sandbox.image tag is not valid"),
        _ => Ok(image.to_string()),
    }
}

fn tag_ok(tag: &str) -> bool {
    let b = tag.as_bytes();
    let rest_ok = b
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(c));
    (1..=128).contains(&b.len()) && (b[0].is_ascii_alphanumeric() || b[0] == b'_') && rest_ok
}

fn check_image_name(image: &str) -> Res<()> {
    let b = image.as_bytes();
    let chars_ok = b
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || b"._/:@-".contains(c));
    if (1..=200).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && chars_ok
        && !image.contains("..")
    {
        return Ok(());
    }
    let m = "sandbox.image must be a local image name such as node:24-alpine";
    Err(bad_with(m, "image", &text(image)))
}

type Limits = (Option<String>, Option<f64>, Option<u64>);

pub(crate) fn check_limits(obj: &Obj) -> Res<Limits> {
    let memory = |v: &JsonValue| match str_of(v).filter(|m| memory_ok(m)) {
        Some(m) => Ok(m.to_string()),
        None => Err(bad_with(
            "sandbox.memory must look like 512m or 2g",
            "memory",
            v,
        )),
    };
    let pids = |v: &JsonValue| {
        let m = "sandbox.pidsLimit must be an integer from 16 to 8192";
        int_in::<u64>(v, 16, i128::from(MAX_SANDBOX_TASKS))
            .ok_or_else(|| bad_with(m, "pidsLimit", v))
    };
    let cpus = |v: &JsonValue| {
        let n = match v {
            JsonValue::Number(JsonNumber::Signed(n)) => *n as f64,
            JsonValue::Number(JsonNumber::Unsigned(n)) => *n as f64,
            JsonValue::Number(JsonNumber::Float(f)) => *f,
            _ => f64::NAN,
        };
        let m = "sandbox.cpus must be a number from 0.1 to 64";
        Some(n)
            .filter(|c| (0.1..=64.0).contains(c))
            .ok_or_else(|| bad_with(m, "cpus", v))
    };
    let memory = opt(obj, "memory", memory)?;
    let pids = opt(obj, "pidsLimit", pids)?;
    Ok((memory, opt(obj, "cpus", cpus)?, pids))
}

fn memory_ok(m: &str) -> bool {
    let digits = m
        .strip_suffix(|c: char| "bkmgBKMG".contains(c))
        .unwrap_or(m);
    let b = digits.as_bytes();
    (1..=5).contains(&b.len()) && b[0] != b'0' && b.iter().all(u8::is_ascii_digit)
}

pub fn permits_worktree_write(role: &str) -> bool {
    role_table(&role.to_ascii_lowercase()).is_ok_and(|base| base.access == WorkAccess::ReadWrite)
}

/// Stable reason when a role is identity-only: the seat belongs to the
/// user's own agent, which wefton never runs.
pub const IDENTITY_ONLY_REASON: &str = "leader_identity_only";

/// The one rule for roles wefton never runs. Both launch-refusal sites
/// (`role_table`, `mount_plan::check_grant`) and the runner's wake
/// selection decide through this function, so the three can never drift
/// apart into separate role-name lists.
pub fn role_never_runs(role: &str) -> bool {
    role == "leader"
}

pub(crate) fn shares_seat_resources(role: &str) -> bool {
    matches!(role, "worker" | "engineer" | "researcher" | "reviewer")
}

#[cfg(all(test, target_os = "linux"))]
use wefton_foundation::fs_probe::count_online_cpus;
pub(crate) use wefton_foundation::fs_probe::host_logical_cpus;

/// Linux counts threads as tasks. Size the fork-bomb guard for builds that
/// can use the machine's CPUs. Support roles keep their smaller limit.
pub fn default_task_limit(role: &str, logical_cpus: u32) -> u64 {
    if shares_seat_resources(role) {
        (64 * u64::from(logical_cpus)).clamp(MIN_SEAT_TASKS, MAX_SANDBOX_TASKS)
    } else {
        128
    }
}

pub(crate) fn role_table(role: &str) -> Res<RoleBase> {
    if role_never_runs(role) {
        let m = "The leader is your own agent and is not run by wefton; use it to send work to workers and reviewers.";
        let details = vec![
            ("reason", text(IDENTITY_ONLY_REASON)),
            ("agentId", JsonValue::Null),
        ];
        return Err(fail(ErrorCode::Forbidden, m, details));
    }
    let (memory, mib, cpus, access) = match role {
        "worker" | "engineer" => ("2g", 2048, 2.0, WorkAccess::ReadWrite),
        "researcher" => ("2g", 2048, 2.0, WorkAccess::ReadOnly),
        "dispatcher" | "integrator" | "reviewer" => ("1g", 1024, 1.0, WorkAccess::ReadOnly),
        _ => {
            return Err(bad_with(
                "role must be worker or reviewer",
                "role",
                &text(role),
            ));
        }
    };
    Ok(RoleBase {
        memory,
        mib,
        cpus,
        access,
    })
}

#[cfg(test)]
mod role_access_tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn online_cpu_list_counts_machine_cpus_independent_of_affinity() {
        assert_eq!(count_online_cpus("0-15\n"), Some(16));
        assert_eq!(count_online_cpus("0-7,12,24-31\n"), Some(17));
        assert_eq!(count_online_cpus("13"), Some(1));
        for bad in ["", "9-2", "0-4294967295", "5,"] {
            assert_eq!(count_online_cpus(bad), None, "{bad}");
        }
    }

    #[test]
    #[rustfmt::skip]
    fn role_table_researcher_read_only() {
        let researcher = role_table("researcher").unwrap();
        assert_eq!((researcher.memory, researcher.mib, researcher.cpus), ("2g", 2048, 2.0));
        assert!(matches!(researcher.access, WorkAccess::ReadOnly));
        for role in ["worker", "engineer"] {
            assert!(matches!(role_table(role).unwrap().access, WorkAccess::ReadWrite));
        }
        for role in ["reviewer", "dispatcher", "integrator"] {
            let entry = role_table(role).unwrap();
            assert_eq!((entry.memory, entry.mib, entry.cpus), ("1g", 1024, 1.0));
            assert_eq!(default_task_limit(role, 32), if role == "reviewer" { 2048 } else { 128 });
            assert!(matches!(entry.access, WorkAccess::ReadOnly));
        }
    }
}
