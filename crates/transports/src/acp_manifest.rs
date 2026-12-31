//! ACP runtime manifests (schema version 1).
//!
//! One JSON manifest describes one ACP CLI family: how to launch it, how
//! login works, and which capabilities it has. This module parses manifests
//! strictly (unknown or missing keys are rejected) and enforces the row 1
//! validation rules, each with a fixed `(reason, field)` pair. Validated
//! manifests convert into the legacy [`Profile`](crate::acp_profiles::Profile)
//! shape in `acp_profiles`, so existing callers keep working unchanged.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::{Map, Value};

use crate::acp_driver::acp_protocol_version;
use crate::acp_profiles::{
    Effort, LoginMode, Mcp, ModelSwitch, Profile, SecondPrompt, planning_mode,
};
use wefton_execution_ports::transport::EffortSwitch;
use wefton_foundation::redact::{held_value_registry, scrub_secrets};

/// Stable machine-readable validation failure naming the offending field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestError {
    pub reason: &'static str,
    pub field: String,
}

impl ManifestError {
    fn new(reason: &'static str, field: &str) -> Self {
        Self {
            reason,
            field: field.to_owned(),
        }
    }
}

fn describe(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "bad_schema" => ("schema version must be 1", "架構版本必須是 1。"),
        "bad_id" => ("runtime id has a bad shape", "識別碼格式錯誤。"),
        "bad_tier" => (
            "tier must be verified or community",
            "層級必須是 verified 或 community。",
        ),
        "tier_source_mismatch" => (
            "tier does not match the manifest source",
            "層級與來源不一致。",
        ),
        "duplicate_id" => ("id is already used", "識別碼重複。"),
        "planning_mode" => (
            "args must not select a planning mode",
            "參數不得使用規劃模式。",
        ),
        "bad_placeholder" => (
            "placeholder is not in the closed list",
            "佔位字不在封閉清單裡。",
        ),
        "secret_in_env" => ("env value looks like a secret", "環境變數值疑似秘密。"),
        "bad_version_req" => (
            "version.supported is not a valid semver requirement",
            "版本需求不是合法的 semver。",
        ),
        "version_pattern_too_long" => (
            "version.pattern is longer than 128 chars",
            "版本樣式超過 128 字。",
        ),
        "protocol_version_mismatch" => ("no shared ACP protocol version", "協定版本沒有交集。"),
        "capability_conflict" => (
            "capabilities conflict with another field",
            "能力與其他欄位矛盾。",
        ),
        "community_violation" => (
            "community manifest breaks a community limit",
            "違反社群級限制。",
        ),
        "missing_terms" => ("verified manifest needs terms", "缺少 terms。"),
        "unexpected_terms" => (
            "community manifest must not carry terms",
            "社群級不得有 terms。",
        ),
        "missing_protocol_id" => ("verified manifest needs protocol_id", "缺少 protocol_id。"),
        "unexpected_protocol_id" => (
            "community manifest must not carry protocol_id",
            "社群級不得有 protocol_id。",
        ),
        "unexpected_verified" => ("verified must be null", "verified 必須是 null。"),
        "unknown_field" => ("unknown field", "未知欄位。"),
        "missing_field" => ("missing required field", "缺少必填欄位。"),
        "bad_type" => ("value has a bad type", "型別錯誤。"),
        "bad_json" => ("text is not valid JSON", "不是合法 JSON。"),
        "bad_login" => ("login mode is unknown", "登入模式錯誤。"),
        "invalid_effort" => ("effort value is not supported", "effort 值不支援。"),
        "community_accept_required" => (
            "--accept-unverified is required to add a community runtime",
            "加入社群 runtime 必須帶 --accept-unverified。",
        ),
        "community_pin_mismatch" => (
            "pinned sha256 does not match the executable",
            "pin 的 sha256 與執行檔不符。",
        ),
        "community_reserved_runtime" => (
            "runtime id or hash is reserved by a verified runtime; use normal setup",
            "此 id 或 hash 已被已驗證 runtime 使用；請改走一般 setup。",
        ),
        "community_capability_mismatch" => (
            "probed capabilities do not match the manifest",
            "探測到的能力與 manifest 不符。",
        ),
        "community_excluded_runtime" => (
            "this runtime is excluded from community admission in this release",
            "此 runtime 在本版不接受社群加入。",
        ),
        "acp_manifest_placeholder_unresolved" => (
            "launch value still has an unresolved placeholder",
            "啟動值仍有未解析的佔位字。",
        ),
        "runtime_version_unsupported" => (
            "runtime version is outside the supported range",
            "runtime 版本不在支援範圍內。",
        ),
        "login_dir_not_canonical" => (
            "use a home-relative login directory with no empty, dot or invalid components",
            "登入資料夾請使用 ~/ 開頭的路徑，不得包含空白區段、點路徑或無效字元。",
        ),
        "login_dir_overlap" => (
            "login dir overlaps another manifest login dir",
            "登入資料夾與其他 manifest 重疊。",
        ),
        "community_login_reserved" => (
            "community login dir overlaps a reserved login dir",
            "社群級登入資料夾不得與保留登入資料夾重疊。",
        ),
        "bad_pinned_file" => (
            "pinned file path must be a clean relative path",
            "釘選檔案路徑必須是乾淨的相對路徑。",
        ),
        "community_admission_missing" => (
            "community admission record is missing",
            "缺少社群加入紀錄。",
        ),
        "community_hands_on_host" => (
            "community manifest must not use hands_on_host login",
            "社群級不得使用 hands_on_host 登入。",
        ),
        "extra_write_outside_state" => (
            "extra_write must start with {state_dir}",
            "extra_write 必須以 {state_dir} 開頭。",
        ),
        "bad_network_kind" => (
            "network kind must be default or allowlist",
            "網路 kind 必須是 default 或 allowlist。",
        ),
        "bad_network_host" => (
            "network host is not a DNS hostname",
            "網路 host 不是合法 DNS 主機名。",
        ),
        "bad_nested_sandbox" => (
            "nested_sandbox must be disabled-for-run or kept",
            "nested_sandbox 必須是 disabled-for-run 或 kept。",
        ),
        "bad_session" => ("session section is invalid", "工作階段設定錯誤。"),
        "bad_models" => ("models section is invalid", "模型設定錯誤。"),
        "bad_effort" => ("effort section is invalid", "effort 設定錯誤。"),
        "bad_capabilities" => ("capabilities section is invalid", "能力設定錯誤。"),
        _ => ("manifest is invalid", "manifest 無效。"),
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (en, zh) = describe(self.reason);
        if self.field.is_empty() {
            write!(f, "{} [{}] / {}", en, self.reason, zh)
        } else {
            write!(
                f,
                "{} [{}] at {} / {}",
                en,
                self.reason,
                scrub_secrets(&self.field, &held_value_registry()),
                zh
            )
        }
    }
}

impl std::error::Error for ManifestError {}

/// Which tier a manifest claims.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Verified,
    Community,
}

/// Where a manifest was loaded from. Embedded manifests ship with the
/// binary and are always verified; data-dir manifests are always community.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestSource {
    Embedded,
    DataDir,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionProbe {
    pub args: Vec<String>,
    pub pattern: String,
    pub supported: String,
    /// Strict rules: the version line must match `pattern` or
    /// admission refuses with the line shown. Non-strict runtimes keep the
    /// legacy last-word token until their manifests carry strict patterns.
    pub strict: bool,
}

/// Extra argv tokens merged only when the turn runs in our Linux sandbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxedLaunchArgs {
    pub insert_at: usize,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub command: String,
    pub args: Vec<String>,
    pub sandboxed_args: Option<SandboxedLaunchArgs>,
    pub env: BTreeMap<String, String>,
    pub secret_env: Vec<String>,
    pub pinned_files: Vec<String>,
    pub version: VersionProbe,
    pub acp_protocol_versions: Vec<u32>,
    pub protocol_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginCheck {
    pub command: String,
    pub args: Vec<String>,
    /// Declared check kind (`command` when empty): file_exists,
    /// env_present or acp_auth.
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    pub linux: String,
    pub windows: String,
    pub linux_dir: Option<String>,
    pub windows_dir: Option<String>,
    pub linux_env: BTreeMap<String, String>,
    pub windows_env: BTreeMap<String, String>,
    pub check: LoginCheck,
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub second_prompt: String,
    pub steer: String,
    pub resume: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSpec {
    pub parser: Option<String>,
    pub parser_args: Vec<String>,
    pub discover: String,
    pub ids: Vec<String>,
    pub kind: String,
    pub key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortApply {
    pub kind: String,
    pub key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortSpec {
    pub mapping: BTreeMap<String, String>,
    pub apply: EffortApply,
    pub levels: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Usage {
    pub turn: Vec<String>,
    pub quota: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Isolation {
    pub mode: String,
    pub extra_write: Vec<String>,
    pub network_kind: String,
    pub network_hosts: Vec<String>,
    pub nested_sandbox: Option<String>,
}

#[path = "acp_launch.rs"]
mod launch;
pub(crate) use launch::legacy_effort;
pub use launch::{
    LOGIN_DIR, LaunchValues, ResolvedLaunch, STATE_DIR, check_choice, check_choice_live,
    discovery_env, effective_effort_levels, launch_for, launch_for_live, live_manifest_shape,
    no_effort_offered, offered_efforts, sandbox_launch_argv,
};
include!("acp_manifest_policy.rs");

fn is_dns_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn validate_login_dir(dir: &str, tier: Tier, field: &str) -> Result<(), ManifestError> {
    let relative = dir
        .strip_prefix("~/")
        .filter(|path| {
            !path.contains(['\\', ':', ',', '\0', '\r', '\n', '\t'])
                && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
        })
        .ok_or_else(|| err("login_dir_not_canonical", field))?;
    if tier == Tier::Community {
        let relative = std::path::Path::new(relative);
        if wefton_contracts::acp_manifest_facts::reserved_login_paths()
            .any(|r| relative.starts_with(r) || std::path::Path::new(r).starts_with(relative))
        {
            return Err(err("community_login_reserved", field));
        }
        if dir
            .split('/')
            .any(|c| matches!(c, "auth" | "credentials" | ".ssh"))
        {
            return Err(err("community_login_reserved", field));
        }
    }
    Ok(())
}

type LoginOs = (String, Option<String>, BTreeMap<String, String>);

fn parse_login_os(value: &Value, field: &str, tier: Tier) -> Result<LoginOs, ManifestError> {
    if let Some(mode) = value.as_str() {
        if !matches!(mode, "in_place" | "env_key" | "hands_on_host") {
            return Err(err("bad_login", field));
        }
        if tier == Tier::Community && mode == "hands_on_host" {
            return Err(err("community_hands_on_host", field));
        }
        // Community in_place needs a declared dir; the string form has none.
        if tier == Tier::Community && mode == "in_place" {
            return Err(err("missing_field", &format!("{field}.dir")));
        }
        return Ok((mode.to_owned(), None, BTreeMap::new()));
    }
    let map = value.as_object().ok_or_else(|| err("bad_type", field))?;
    for k in map.keys() {
        if !["mode", "dir", "env"].contains(&k.as_str()) {
            return Err(err("unknown_field", &format!("{field}.{k}")));
        }
    }
    let mode = text(req(map, "mode", field)?, &format!("{field}.mode"))?;
    if !matches!(mode.as_str(), "in_place" | "env_key" | "hands_on_host") {
        return Err(err("bad_login", &format!("{field}.mode")));
    }
    if tier == Tier::Community && mode == "hands_on_host" {
        return Err(err("community_hands_on_host", field));
    }
    let dir = match map.get("dir") {
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| err("bad_type", &format!("{field}.dir")))?
                .to_owned(),
        ),
        None => None,
    };
    if mode == "in_place" && dir.is_none() {
        return Err(err("missing_field", &format!("{field}.dir")));
    }
    if let Some(d) = &dir {
        validate_login_dir(d, tier, &format!("{field}.dir"))?;
    }
    let mut env = BTreeMap::new();
    if let Some(ev) = map.get("env") {
        let em = ev
            .as_object()
            .ok_or_else(|| err("bad_type", &format!("{field}.env")))?;
        for (k, v) in em {
            env.insert(k.clone(), text(v, &format!("{field}.env"))?);
        }
    }
    Ok((mode, dir, env))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub mcp: String,
    pub resume: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub allow_network: bool,
    pub allow_host_exec: bool,
}

/// A validated ACP runtime manifest (schema 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpManifest {
    pub instructions_files: Vec<String>,
    pub instructions_space_file: Option<String>,
    pub schema: u32,
    pub id: String,
    pub tier: Tier,
    pub display_name: String,
    pub vendor: String,
    pub legacy_ids: Vec<String>,
    pub agent_names: Vec<String>,
    pub launch: Launch,
    pub login: Login,
    pub session: Session,
    pub models: ModelSpec,
    pub effort: EffortSpec,
    pub usage: Usage,
    pub isolation: Isolation,
    pub instructions: String,
    pub capabilities: Capabilities,
    pub limits: Limits,
    pub terms: Option<String>,
    pub verified: Option<String>,
}

const PUBLIC_PLACEHOLDERS: &[&str] = &["login_dir", "state_dir", "effort", "model", "session_id"];
const EMBEDDED_ONLY_PLACEHOLDERS: &[&str] =
    &["codex_path", "pi_wrapper", "provider_key_env", "uid"];

/// New-syntax placeholders mapped back to the legacy `<...>` spelling that
/// [`Profile`] still carries, so existing callers see no change.
const LEGACY_SPELLING: &[(&str, &str)] = &[
    ("{codex_path}", "<installed codex path>"),
    ("{effort}", "<tier>"),
    ("{uid}", "<uid>"),
    ("{login_dir}", "<login dir>"),
    ("{pi_wrapper}", "<our pi wrapper>"),
    ("{provider_key_env}", "<provider_key_env>"),
];

fn legacy_text(text: &str) -> String {
    let mut out = text.to_owned();
    for (new, old) in LEGACY_SPELLING {
        out = out.replace(new, old);
    }
    out
}

fn err(reason: &'static str, field: &str) -> ManifestError {
    ManifestError::new(reason, field)
}

fn key_path(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        key.to_owned()
    } else {
        format!("{parent}.{key}")
    }
}

fn obj<'a>(
    value: &'a Value,
    keys: &[&str],
    path: &str,
) -> Result<&'a Map<String, Value>, ManifestError> {
    let map = value.as_object().ok_or_else(|| err("bad_type", path))?;
    if map.len() == keys.len() && map.keys().all(|k| keys.contains(&k.as_str())) {
        return Ok(map);
    }
    if let Some(unknown) = map.keys().find(|k| !keys.contains(&k.as_str())) {
        return Err(err("unknown_field", &key_path(path, unknown)));
    }
    let missing = keys
        .iter()
        .find(|k| !map.contains_key(**k))
        .copied()
        .unwrap_or("");
    Err(err("missing_field", &key_path(path, missing)))
}

fn req<'a>(map: &'a Map<String, Value>, key: &str, path: &str) -> Result<&'a Value, ManifestError> {
    map.get(key)
        .ok_or_else(|| err("missing_field", &key_path(path, key)))
}

fn text(value: &Value, path: &str) -> Result<String, ManifestError> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| err("bad_type", path))
}

fn maybe_text(value: &Value, path: &str) -> Result<Option<String>, ManifestError> {
    if value.is_null() {
        return Ok(None);
    }
    text(value, path).map(Some)
}

fn str_list(value: &Value, path: &str) -> Result<Vec<String>, ManifestError> {
    value
        .as_array()
        .ok_or_else(|| err("bad_type", path))?
        .iter()
        .map(|item| text(item, path))
        .collect()
}

fn flag(value: &Value, path: &str) -> Result<bool, ManifestError> {
    value.as_bool().ok_or_else(|| err("bad_type", path))
}

fn small_num(value: &Value, path: &str) -> Result<u32, ManifestError> {
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| err("bad_type", path))
}

fn valid_verified_id(id: &str) -> bool {
    let Some((head, tail)) = id.split_once('.') else {
        return false;
    };
    !head.is_empty()
        && head
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && !tail.is_empty()
        && !tail.contains('.')
        && tail
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn valid_community_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("unverified.") else {
        return false;
    };
    (1..=32).contains(&rest.len())
        && rest
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn check_placeholders(content: &str, embedded: bool, field: &str) -> Result<(), ManifestError> {
    let mut i = 0;
    while i < content.len() {
        let rest = &content[i..];
        if let Some(tail) = rest.strip_prefix('<') {
            match tail.find('>') {
                Some(end) => {
                    let inner = &tail[..end];
                    if !inner.is_empty() && !inner.contains('<') && !inner.contains('\n') {
                        return Err(err("bad_placeholder", field));
                    }
                    i += 1 + end + 1;
                }
                None => i += 1,
            }
        } else if let Some(tail) = rest.strip_prefix('{') {
            match tail.find('}') {
                Some(end) => {
                    let inner = &tail[..end];
                    if !inner.is_empty()
                        && inner
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        && !PUBLIC_PLACEHOLDERS.contains(&inner)
                        && !(embedded && EMBEDDED_ONLY_PLACEHOLDERS.contains(&inner))
                    {
                        return Err(err("bad_placeholder", field));
                    }
                    i += 1 + end + 1;
                }
                None => i += 1,
            }
        } else {
            i += rest.chars().next().map_or(1, |c| c.len_utf8());
        }
    }
    Ok(())
}

fn looks_like_secret(value: &str) -> bool {
    scrub_secrets(value, &held_value_registry()) != value
}

#[derive(Default)]
struct SeenIds {
    taken: BTreeSet<String>,
}

impl SeenIds {
    fn claim(&mut self, value: &str, field: &str) -> Result<(), ManifestError> {
        if self.taken.insert(value.to_owned()) {
            Ok(())
        } else {
            Err(err("duplicate_id", field))
        }
    }
}

fn parse_tier(value: &Value) -> Result<Tier, ManifestError> {
    match value.as_str() {
        Some("verified") => Ok(Tier::Verified),
        Some("community") => Ok(Tier::Community),
        Some(_) => Err(err("bad_tier", "tier")),
        None => Err(err("bad_type", "tier")),
    }
}

include!("acp_manifest_parse.rs");

/// Parse one manifest object.
pub fn parse_manifest(text: &str, source: ManifestSource) -> Result<AcpManifest, ManifestError> {
    let value: Value = serde_json::from_str(text).map_err(|_| err("bad_json", ""))?;
    parse_one(&value, source, &mut SeenIds::default())
}

/// Parse an array of manifests, rejecting identifiers that repeat.
pub fn parse_manifests(
    text: &str,
    source: ManifestSource,
) -> Result<Vec<AcpManifest>, ManifestError> {
    let value: Value = serde_json::from_str(text).map_err(|_| err("bad_json", ""))?;
    let items = value.as_array().ok_or_else(|| err("bad_type", ""))?;
    let mut seen = SeenIds::default();
    let parsed: Result<Vec<AcpManifest>, ManifestError> = items
        .iter()
        .map(|item| parse_one(item, source, &mut seen))
        .collect();
    let parsed = parsed?;
    let mut dirs: Vec<String> = Vec::new();
    for m in &parsed {
        for d in manifest_login_dirs(m) {
            for prev in &dirs {
                if d == *prev
                    || d.starts_with(&format!("{prev}/"))
                    || prev.starts_with(&format!("{d}/"))
                {
                    return Err(err("login_dir_overlap", "login.linux.dir"));
                }
            }
            dirs.push(d);
        }
    }
    Ok(parsed)
}

/// Load the embedded manifests. Embedded data ships with the binary and is
/// always valid; a failure here is a programming error.
pub fn embedded_manifests() -> Vec<AcpManifest> {
    let profiles = wefton_contracts::runtime_start::acp_profiles();
    let text = serde_json::Value::from(profiles).to_string();
    parse_manifests(&text, ManifestSource::Embedded).expect("embedded ACP manifests must be valid")
}

/// Reason a resume (`session/load`) must be refused for this runtime, if any.
/// Enforces the declared `capabilities.resume` for embedded and data-dir
/// manifests alike.
pub fn resume_refusal(runtime_id: &str, resume: Option<&str>) -> Option<&'static str> {
    resume?;
    let manifest = manifest_for(runtime_id)?;
    if manifest.capabilities.resume {
        None
    } else {
        Some("acp_resume_unsupported")
    }
}

/// Resume refusal from an explicitly selected manifest (embedded
/// or data-dir), so an admitted community manifest is enforced in open.
pub fn resume_refusal_for_manifest(
    manifest: &AcpManifest,
    resume: Option<&str>,
) -> Option<&'static str> {
    resume?;
    if manifest.capabilities.resume {
        None
    } else {
        Some("acp_resume_unsupported")
    }
}

/// Whether a stored conversation survives an effort change TO `new_effort`
/// under this manifest. This is the one place that decides from what the
/// runtime really can: the caller asks before the old session is chosen, so
/// the answer is never discovered through a resume refusal at open.
///
/// `None` means back to "none given": only `restart_arg` keeps the session
/// (it respawns the same session id, and the open still requires an effort,
/// so the user is asked to select one and nothing is lost); a
/// `set_config_option`/`mode` server cannot reset to its default in the
/// session, so the change starts a new conversation instead.
pub fn effort_switch(manifest: &AcpManifest, new_effort: Option<&str>) -> EffortSwitch {
    if !manifest.capabilities.resume {
        return EffortSwitch::NoSwitch;
    }
    let effort = match profile_from_manifest(manifest) {
        Ok(profile) => profile.effort,
        Err(_) => return EffortSwitch::Unknown,
    };
    match effort {
        Effort::None => EffortSwitch::NoSwitch,
        Effort::RestartArg => EffortSwitch::SwitchInSession,
        Effort::SetConfigOption(_) | Effort::ModelSetting(_) | Effort::Mode
            if new_effort.is_none() =>
        {
            EffortSwitch::NoSwitch
        }
        Effort::SetConfigOption(_) | Effort::ModelSetting(_) | Effort::Mode => {
            EffortSwitch::SwitchInSession
        }
    }
}

/// Whether the models sync reads this runtime's lists through a live
/// ACP session (session/new) instead of one-shot or CLI discovery.
/// One place: the session probe and the levels display share it.
pub fn session_probed_runtime(runtime_id: &str) -> bool {
    matches!(runtime_id, "xai.grok" | "github.copilot")
}

/// Find an embedded manifest by full id or legacy id.
pub fn manifest_for(runtime_id: &str) -> Option<AcpManifest> {
    embedded_manifests().into_iter().find(|manifest| {
        manifest.id == runtime_id || manifest.legacy_ids.contains(&runtime_id.to_owned())
    })
}

fn login_mode(mode: &str) -> Result<LoginMode, ManifestError> {
    match mode {
        "in_place" => Ok(LoginMode::InPlace),
        "env_key" => Ok(LoginMode::EnvKey),
        "hands_on_host" => Ok(LoginMode::HandsOnHost),
        _ => Err(err("bad_login", "login")),
    }
}

/// Convert a validated manifest into the legacy [`Profile`] shape.
pub fn profile_from_manifest(manifest: &AcpManifest) -> Result<Profile, ManifestError> {
    let effort = match (
        manifest.effort.apply.kind.as_str(),
        manifest.effort.apply.key.clone(),
    ) {
        ("set_config_option", Some(key)) => Effort::SetConfigOption(key),
        ("restart_arg", None) => Effort::RestartArg,
        ("model_setting", Some(key)) => Effort::ModelSetting(key.clone()),
        ("mode", None) => Effort::Mode,
        ("none", None) => Effort::None,
        _ => return Err(err("bad_effort", "effort")),
    };
    let model_switch = match (manifest.models.kind.as_str(), manifest.models.key.clone()) {
        ("set_config_option", Some(key)) => ModelSwitch::SetConfigOption(key),
        ("set_model", None) => ModelSwitch::SetModel,
        ("none", None) => ModelSwitch::None,
        _ => return Err(err("bad_models", "models")),
    };
    let second_prompt = match manifest.session.second_prompt.as_str() {
        "queue" => SecondPrompt::Queue,
        "replace" => SecondPrompt::Replace,
        "merge" => SecondPrompt::Merge,
        _ => return Err(err("bad_session", "session")),
    };
    let mcp = match manifest.capabilities.mcp.as_str() {
        "stdio" => Mcp::Stdio,
        "http" => Mcp::Http,
        "none" => Mcp::None,
        _ => return Err(err("bad_capabilities", "capabilities")),
    };
    let mut usage_fields = manifest.usage.turn.clone();
    usage_fields.extend(manifest.usage.quota.iter().cloned());
    Ok(Profile {
        id: manifest
            .legacy_ids
            .first()
            .cloned()
            .unwrap_or_else(|| manifest.id.clone()),
        command: manifest.launch.command.clone(),
        args: manifest
            .launch
            .args
            .iter()
            .map(|arg| legacy_text(arg))
            .collect(),
        env: manifest
            .launch
            .env
            .iter()
            .map(|(key, item)| (key.clone(), legacy_text(item)))
            .collect(),
        login_linux: login_mode(&manifest.login.linux)?,
        login_windows: login_mode(&manifest.login.windows)?,
        second_prompt,
        steer: manifest.session.steer.clone(),
        effort,
        model_switch,
        mcp,
        usage_fields,
        notes: legacy_text(&manifest.instructions),
    })
}

#[cfg(test)]
mod redact_error_tests {
    #[test]
    fn manifest_error_masks_a_secret_in_the_field() {
        let key = "sk-ant-api03-123456789012345678901234567890";
        let error = super::ManifestError {
            reason: "bad_type",
            field: key.into(),
        };
        assert!(!error.to_string().contains(key));
    }
}

#[cfg(test)]
mod effort_switch_tests {
    use super::*;

    /// The effort decision over every runtime of the first release: value
    /// to value, value to none, none to value, with resume and without.
    /// Only the target decides (the caller only asks on a mismatch), so
    /// value to value and none to value share a column; both are asserted
    /// so the row reads as the full transition table.
    #[test]
    fn effort_switch_table_over_the_first_release() {
        let rows = [
            // (runtime, effort form, value to value, value to none, none to value)
            (
                "openai.codex",
                "set_config_option",
                EffortSwitch::SwitchInSession,
                EffortSwitch::NoSwitch,
                EffortSwitch::SwitchInSession,
            ),
            (
                // restart_arg respawns the same session id, so even back to
                // "none given" keeps the session: the open then requires an
                // effort and says so (`effort_required`), losing nothing.
                "meta.muse",
                "restart_arg",
                EffortSwitch::SwitchInSession,
                EffortSwitch::SwitchInSession,
                EffortSwitch::SwitchInSession,
            ),
            (
                "github.copilot",
                "set_config_option",
                EffortSwitch::SwitchInSession,
                EffortSwitch::NoSwitch,
                EffortSwitch::SwitchInSession,
            ),
            (
                "google.agy",
                "set_config_option",
                EffortSwitch::SwitchInSession,
                EffortSwitch::NoSwitch,
                EffortSwitch::SwitchInSession,
            ),
            (
                // Detected: the levels are asked per model at discovery.
                "xai.grok",
                "model_setting",
                EffortSwitch::SwitchInSession,
                EffortSwitch::NoSwitch,
                EffortSwitch::SwitchInSession,
            ),
            (
                "pi.pi",
                "mode",
                EffortSwitch::SwitchInSession,
                EffortSwitch::NoSwitch,
                EffortSwitch::SwitchInSession,
            ),
        ];
        assert_eq!(
            embedded_manifests().len(),
            rows.len(),
            "the table covers every embedded runtime"
        );
        for (id, form, value_to_value, value_to_none, none_to_value) in rows {
            let manifest = manifest_for(id).unwrap_or_else(|| panic!("embedded {id}"));
            assert_eq!(
                manifest.effort.apply.kind, form,
                "{id} changed its effort form: update this row deliberately"
            );
            assert!(manifest.capabilities.resume, "{id} ships with resume");
            assert_eq!(
                effort_switch(&manifest, Some("high")),
                value_to_value,
                "{id} value to value"
            );
            assert_eq!(
                effort_switch(&manifest, None),
                value_to_none,
                "{id} value to none"
            );
            assert_eq!(
                effort_switch(&manifest, Some("low")),
                none_to_value,
                "{id} none to value"
            );
            // Without resume every change starts a new conversation.
            let mut no_resume = manifest.clone();
            no_resume.capabilities.resume = false;
            for new in [Some("high"), None, Some("low")] {
                assert_eq!(
                    effort_switch(&no_resume, new),
                    EffortSwitch::NoSwitch,
                    "{id} without resume to {new:?}"
                );
            }
        }
    }

    #[test]
    fn restart_arg_open_requires_an_effort() {
        // The value-to-none row for restart_arg keeps the session, so the
        // open must ask for an effort instead of running with none.
        let manifest = manifest_for("meta.muse").expect("embedded muse");
        let error = crate::acp_manifest::check_choice(&manifest, None, None)
            .expect_err("restart_arg without effort must refuse");
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "effort_required".into()
            ))
        );
    }
}
