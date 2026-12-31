use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::platform_policy_records::{
    EffectivePolicy, PolicyDecisionResult, PolicyDecisionStatus,
};
use wefton_contracts::platform_records::{BackendProbeRequest, BackendProbeStatus};
use wefton_contracts::platform_tree_records::{TreeLivenessRequest, TreeLivenessStatus};
use wefton_feature_ports::isolation::LaunchAuthorization;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::filesystem::{AcquisitionRequest, OwnedEntry};

const HOSTS_DIR: &str = "sandbox-hosts";

pub fn host_heartbeat_ms() -> u64 {
    5_000
}

pub fn host_stale_ms() -> u64 {
    30_000
}

fn hash8(text: &str) -> String {
    sha256::digest(text.as_bytes())[..8].to_string()
}

fn invalid_prefix_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "prefix must be wefton-agent-<8 hex>-".to_string(),
        details: BTreeMap::new(),
    }
}

fn staged_unavailable(function: &str) -> WeftonError {
    let held = held_value_registry();
    wefton_foundation::core_error::wefton_error(
        ErrorCode::Unsupported,
        &format!("{function} not available in this build"),
        &BTreeMap::new(),
        &held,
    )
}

fn is_agent_prefix(prefix: &str) -> bool {
    let head = "wefton-agent-";
    if !prefix.starts_with(head) || !prefix.ends_with('-') {
        return false;
    }
    let hex = &prefix[head.len()..prefix.len() - 1];
    hex.len() == 8 && hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

fn is_eight_hex_lower(s: &str) -> bool {
    s.len() == 8 && s.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

fn millis_since_epoch(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis() as u64
}

fn format_iso8601_utc(t: SystemTime) -> String {
    let ms = millis_since_epoch(t);
    let secs = ms / 1000;
    let rem_ms = ms % 1000;
    let days = secs / 86_400;
    let day_secs = secs % 86_400;
    let hours = day_secs / 3600;
    let minutes = (day_secs % 3600) / 60;
    let seconds = day_secs % 60;
    let (y, m, d) = civil_from_days(days as i64);
    format!("{y:04}-{m:02}-{d:02}T{hours:02}:{minutes:02}:{seconds:02}.{rem_ms:03}Z")
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i32 + era as i32 * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

fn parse_iso8601_utc(s: &str) -> Option<u64> {
    if s.len() < 20 || !s.ends_with('Z') {
        return None;
    }
    let (date, rest) = s.split_once('T')?;
    let (time, _) = rest.split_once('.')?;
    let y: i32 = date.get(0..4)?.parse().ok()?;
    let m: u32 = date.get(5..7)?.parse().ok()?;
    let d: u32 = date.get(8..10)?.parse().ok()?;
    let h: u32 = time.get(0..2)?.parse().ok()?;
    let min: u32 = time.get(3..5)?.parse().ok()?;
    let sec: u32 = time.get(6..8)?.parse().ok()?;
    let frac = rest
        .split_once('.')
        .map(|(_, f)| f.trim_end_matches('Z'))
        .unwrap_or("0");
    let ms: u64 = if frac.is_empty() {
        0
    } else {
        let padded = format!("{frac:0<3.3}");
        padded.get(..3)?.parse().ok()?
    };
    let days = days_from_civil(y, m, d);
    let secs = days as u64 * 86_400 + u64::from(h) * 3600 + u64::from(min) * 60 + u64::from(sec);
    Some(secs * 1000 + ms)
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64;
    let m = m as i64;
    let d = d as i64;
    let y = y - (if m <= 2 { 1 } else { 0 });
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn host_record_json(host_hash: &str, pid: u32, started_at: &str, heartbeat_at: &str) -> String {
    format!(
        "{{\"hostHash\":\"{host_hash}\",\"pid\":{pid},\"startedAt\":\"{started_at}\",\"heartbeatAt\":\"{heartbeat_at}\"}}"
    )
}

fn json_string(input: &mut &str) -> Option<String> {
    *input = input.strip_prefix('"')?;
    let mut value = String::new();
    while let Some(ch) = input.chars().next() {
        *input = &input[ch.len_utf8()..];
        match ch {
            '"' => return Some(value),
            '\\' => {
                let escaped = input.chars().next()?;
                *input = &input[escaped.len_utf8()..];
                match escaped {
                    '"' | '\\' | '/' => value.push(escaped),
                    'b' => value.push('\u{8}'),
                    'f' => value.push('\u{c}'),
                    'n' => value.push('\n'),
                    'r' => value.push('\r'),
                    't' => value.push('\t'),
                    'u' => {
                        let digits = input.get(..4)?;
                        if !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
                            return None;
                        }
                        let first = u16::from_str_radix(digits, 16).ok()?;
                        *input = &input[4..];
                        let code = if (0xd800..=0xdbff).contains(&first) {
                            *input = input.strip_prefix("\\u")?;
                            let digits = input.get(..4)?;
                            if !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
                                return None;
                            }
                            let second = u16::from_str_radix(digits, 16).ok()?;
                            *input = &input[4..];
                            if !(0xdc00..=0xdfff).contains(&second) {
                                return None;
                            }
                            0x10000 + ((u32::from(first) - 0xd800) << 10) + u32::from(second)
                                - 0xdc00
                        } else {
                            u32::from(first)
                        };
                        value.push(char::from_u32(code)?);
                    }
                    _ => return None,
                }
            }
            '\u{0}'..='\u{1f}' => return None,
            _ => value.push(ch),
        }
    }
    None
}

fn json_whitespace(input: &str) -> &str {
    input.trim_start_matches([' ', '\n', '\r', '\t'])
}

fn parse_host_record_bytes(bytes: &[u8]) -> Option<(u32, String)> {
    let mut input = json_whitespace(std::str::from_utf8(bytes).ok()?);
    input = json_whitespace(input.strip_prefix('{')?);
    let mut pid = None;
    let mut heartbeat = None;
    loop {
        if let Some(rest) = input.strip_prefix('}') {
            return if json_whitespace(rest).is_empty() {
                Some((pid?, heartbeat?))
            } else {
                None
            };
        }
        let key = json_string(&mut input)?;
        input = json_whitespace(input);
        input = json_whitespace(input.strip_prefix(':')?);
        if input.starts_with('"') {
            let value = json_string(&mut input)?;
            if key == "pid" {
                pid = None;
            } else if key == "heartbeatAt" {
                heartbeat = Some(value);
            }
        } else {
            let end = input
                .find(|c: char| !c.is_ascii_digit() && c != '-')
                .unwrap_or(input.len());
            let number = &input[..end];
            let digits = number.strip_prefix('-').unwrap_or(number);
            if digits.is_empty()
                || !digits.bytes().all(|c| c.is_ascii_digit())
                || (digits.len() > 1 && digits.starts_with('0'))
            {
                return None;
            }
            if key == "pid" {
                pid = number.parse().ok();
            } else if key == "heartbeatAt" {
                heartbeat = None;
            }
            input = &input[end..];
        }
        input = json_whitespace(input);
        if let Some(rest) = input.strip_prefix(',') {
            input = json_whitespace(rest);
            if input.starts_with('}') {
                return None;
            }
        } else if !input.starts_with('}') {
            return None;
        }
    }
}

fn liveness_tree(pid: u32) -> wefton_contracts::platform_tree_records::ProcessTreeIdentity {
    wefton_contracts::platform_tree_records::ProcessTreeIdentity {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: String::new(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: String::new(),
        tree_id: String::new(),
        work_identity_ref: String::new(),
        owner_epoch: 0,
        boot_identity: String::new(),
        root_pid: pid,
        root_start_identity: String::new(),
        supervision_ref: String::new(),
        supervision_mechanism: wefton_contracts::platform_tree_records::SupervisionMechanism::Job,
        assignment_status: wefton_contracts::platform_tree_records::AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: String::new(),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

fn policy_authorized(policy: &EffectivePolicy) -> PolicyDecisionResult {
    PolicyDecisionResult {
        interface_revision: policy.interface_revision.clone(),
        schema_version: policy.schema_version,
        request_id: policy.request_id.clone(),
        scope: policy.scope.clone(),
        reason_code: policy.reason_code.clone(),
        status: PolicyDecisionStatus::Authorized,
        effective_policy_revision: policy.policy_revision,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRecord {
    pub host_hash: String,
    pub pid: u32,
    pub started_at: String,
    pub heartbeat_at: String,
}

pub trait HostLease {
    fn path(&self) -> std::path::PathBuf;
    fn heartbeat(
        &mut self,
        _now: std::time::SystemTime,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn release(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

struct ConcreteHostLease {
    path: PathBuf,
    host_hash: String,
    pid: u32,
    started_at: String,
    entry: Box<dyn OwnedEntry>,
}

impl crate::launch::HostLease for ConcreteHostLease {
    fn path(&self) -> PathBuf {
        self.path.clone()
    }

    fn heartbeat(&mut self, now: SystemTime) -> Result<(), WeftonError> {
        let heartbeat_at = format_iso8601_utc(now);
        let record = host_record_json(&self.host_hash, self.pid, &self.started_at, &heartbeat_at);
        self.entry.write(record.as_bytes(), 0o600)
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        self.entry.remove()
    }
}

pub fn start_host_lease(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir: &std::path::Path,
    host_id: &str,
    _pid: u32,
    _clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<Box<dyn crate::launch::HostLease>, wefton_foundation::core_error::WeftonError> {
    let host_hash = hash8(host_id);
    let fs = state.filesystem();
    let pinned = fs.checked_path(data_dir, false)?;
    let identity = pinned.identity().ok_or_else(|| WeftonError {
        code: ErrorCode::NotFound,
        message: "lease directory identity unavailable".to_string(),
        details: BTreeMap::new(),
    })?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: data_dir.to_path_buf(),
        authorized_identity: identity,
    })?;
    let hosts = Path::new(HOSTS_DIR);
    if boundary.stat(hosts)?.is_none() {
        boundary.create_private_directory(hosts)?;
    }
    let now = format_iso8601_utc(_clock.now());
    let record = host_record_json(&host_hash, _pid, &now, &now);
    let file_rel = hosts.join(format!("{host_hash}.json"));
    let owned = boundary.create_file(&file_rel, record.as_bytes(), 0o600)?;
    let path = data_dir.join(HOSTS_DIR).join(format!("{host_hash}.json"));
    Ok(Box::new(ConcreteHostLease {
        path,
        host_hash,
        pid: _pid,
        started_at: now,
        entry: owned,
    }))
}

pub fn is_host_live(
    state: &dyn wefton_state_ports::store::StatePorts,
    process: &dyn wefton_execution_ports::process::ProcessPort,
    data_dir: &std::path::Path,
    host_hash: &str,
    now: std::time::SystemTime,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    if !is_eight_hex_lower(host_hash) {
        return Ok(false);
    }
    let fs = state.filesystem();
    let pinned = match fs.checked_path(data_dir, false) {
        Ok(p) => p,
        Err(_) => return Ok(false),
    };
    let identity = match pinned.identity() {
        Some(id) => id,
        None => return Ok(false),
    };
    let boundary = match fs.acquire(&AcquisitionRequest {
        registered_source: data_dir.to_path_buf(),
        authorized_identity: identity,
    }) {
        Ok(b) => b,
        Err(_) => return Ok(false),
    };
    let rel = Path::new(HOSTS_DIR).join(format!("{host_hash}.json"));
    let bytes = match boundary.read(&rel) {
        Ok(b) => b,
        Err(_) => return Ok(false),
    };
    let (pid, heartbeat_at) = match parse_host_record_bytes(&bytes) {
        Some(v) => v,
        None => return Ok(false),
    };
    let hb_ms = match parse_iso8601_utc(&heartbeat_at) {
        Some(v) => v,
        None => return Ok(false),
    };
    let alive = match process.check_fresh_identity(&TreeLivenessRequest {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: String::new(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: String::new(),
        tree: liveness_tree(pid),
        fresh: true,
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: String::new(),
            phase: String::new(),
            remaining_ms: 0,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Verified,
        },
    }) {
        Ok(result) => result.status == TreeLivenessStatus::AliveMatch,
        Err(_) => false,
    };
    if !alive {
        return Ok(false);
    }
    let age = millis_since_epoch(now).saturating_sub(hb_ms);
    Ok(age <= host_stale_ms())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanRemoval {
    pub removed: Vec<String>,
    pub failed: Vec<String>,
    pub kept: Vec<String>,
}

pub fn remove_orphans(
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    prefix: &str,
    _keep_names: &[String],
    _own_host_hash: Option<&str>,
    _is_live: &dyn Fn(&str) -> bool,
) -> Result<crate::launch::OrphanRemoval, wefton_foundation::core_error::WeftonError> {
    if !is_agent_prefix(prefix) {
        return Err(invalid_prefix_error());
    }
    Err(staged_unavailable("remove_orphans"))
}

pub fn resolve_secret_references(
    _signin: &dyn wefton_feature_ports::signin::SigninService,
    credentials: &dyn wefton_state_ports::credentials::CredentialPort,
    context: &wefton_contracts::usage_records::UsageLaunchContext,
    secret_ref_names: &[String],
) -> Result<
    Vec<Box<dyn wefton_state_ports::credentials::CredentialLease>>,
    wefton_foundation::core_error::WeftonError,
> {
    if secret_ref_names.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(secret_ref_names.len());
    for name in secret_ref_names {
        let reference = wefton_state_ports::credentials::credential_reference(name)?;
        let lease = credentials.acquire(&reference, context)?;
        out.push(lease);
    }
    Ok(out)
}

pub fn launch_lease(
    updates: &dyn wefton_feature_ports::updates::UpdateService,
    request: &wefton_contracts::platform_policy_records::LeaseRequest,
) -> Result<
    wefton_contracts::platform_policy_records::LeaseResult,
    wefton_foundation::core_error::WeftonError,
> {
    updates.lease(request)
}

#[derive(Clone)]
pub struct IsolationCoordinator {
    current_policy: Option<Arc<dyn crate::current_policy::CurrentPolicy>>,
    _engine: Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _state: Arc<dyn wefton_state_ports::store::StatePorts>,
    _signin: Arc<dyn wefton_feature_ports::signin::SigninService>,
    _policy: Arc<dyn wefton_feature_ports::policy::PolicyService>,
    _projects: Arc<dyn wefton_feature_ports::projects::ProjectService>,
    _updates: Arc<dyn wefton_feature_ports::updates::UpdateService>,
    _lifecycle: Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
}

pub fn configure_connector_mcp(
    _connector_config: &wefton_foundation::core_error::JsonValue,
    _cli_config: &std::path::Path,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "connector MCP configuration is unavailable".to_string(),
        details: BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(
                "connector_mcp_unavailable".to_string(),
            ),
        )]),
    })
}

pub fn isolation_coordinator(
    engine: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    signin: std::sync::Arc<dyn wefton_feature_ports::signin::SigninService>,
    policy: std::sync::Arc<dyn wefton_feature_ports::policy::PolicyService>,
    projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
    updates: std::sync::Arc<dyn wefton_feature_ports::updates::UpdateService>,
    lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
) -> crate::launch::IsolationCoordinator {
    IsolationCoordinator {
        current_policy: None,
        _engine: engine,
        _state: state,
        _signin: signin,
        _policy: policy,
        _projects: projects,
        _updates: updates,
        _lifecycle: lifecycle,
    }
}

impl IsolationCoordinator {
    pub fn with_current_policy(
        mut self,
        owner: Arc<dyn crate::current_policy::CurrentPolicy>,
    ) -> Self {
        self.current_policy = Some(owner);
        self
    }
}

impl wefton_feature_ports::isolation::IsolationService for IsolationCoordinator {
    fn authorize_launch(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<
        wefton_feature_ports::isolation::AuthorizedLaunch,
        wefton_foundation::core_error::WeftonError,
    > {
        let probe_req = BackendProbeRequest {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            required_capabilities: Vec::new(),
            integration_identity: wefton_contracts::platform_records::BackendIntegrationIdentity {
                backend_id: String::new(),
                sdk_or_helper_version: String::new(),
                policy_contract_version: String::new(),
            },
            deadline: request.deadline.clone(),
            cancel_ref: request.cancel_ref.clone(),
        };
        let probe = self._engine.probe(&probe_req)?;
        match probe.status {
            BackendProbeStatus::Supported => LaunchAuthorization::authorize(self, &request.policy),
            BackendProbeStatus::Unsupported | BackendProbeStatus::Unconfirmed => Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "isolated launch refused: backend probe unsupported".to_string(),
                details: BTreeMap::new(),
            }),
        }
    }

    fn authorize_launch_retained(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
    ) -> Result<wefton_feature_ports::isolation::AuthorizedLaunch, WeftonError> {
        use wefton_execution_ports::transport::{LaunchScope, RuntimeWriteAccess};
        let refuse = |field: &str| WeftonError {
            code: ErrorCode::Unsupported,
            message: "retained launch binding unconfirmed".into(),
            details: [
                (
                    "reason".into(),
                    JsonValue::String("retained_binding_unconfirmed".into()),
                ),
                ("field".into(), JsonValue::String(field.into())),
            ]
            .into(),
        };
        for (matches, field) in [
            (owner.work() == &request.work, "owner.work"),
            (owner.lease_id() == request.lease.lease_id, "owner.lease_id"),
            (request.scope == request.work.scope, "work.scope"),
            (request.scope == request.policy.scope, "policy.scope"),
            (request.scope == request.lease.scope, "lease.scope"),
            (request.scope == request.version.scope, "version.scope"),
            (
                request.runtime_id == request.work.runtime_id,
                "work.runtime_id",
            ),
            (
                request.runtime_id == request.lease.runtime_id,
                "lease.runtime_id",
            ),
            (
                request.runtime_id == request.version.runtime_id,
                "version.runtime_id",
            ),
            (
                request.version.install_id == request.lease.install_id,
                "lease.install_id",
            ),
        ] {
            if !matches {
                return Err(refuse(field));
            }
        }
        let launch = LaunchScope {
            project_id: request.work.project_id.clone(),
            agent_id: request.work.agent_id.clone(),
            session_id: request.work.session_id.clone(),
            mode: match request.policy.work_access.as_str() {
                "rw" => RuntimeWriteAccess::Write,
                "ro" => RuntimeWriteAccess::Read,
                _ => return Err(refuse("policy.work_access")),
            },
        };
        let resolver = self
            .current_policy
            .as_ref()
            .ok_or_else(|| refuse("current_policy"))?;
        resolver.verify_retained_version(
            &request.scope,
            &launch,
            owner,
            &request.deadline,
            &request.version,
            &request.lease,
        )?;
        let probe = BackendProbeRequest {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            required_capabilities: Vec::new(),
            integration_identity: wefton_contracts::platform_records::BackendIntegrationIdentity {
                backend_id: String::new(),
                sdk_or_helper_version: String::new(),
                policy_contract_version: String::new(),
            },
            deadline: request.deadline.clone(),
            cancel_ref: request.cancel_ref.clone(),
        };
        let isolated_network = request.policy.network.mode
            != wefton_contracts::platform_policy_records::NetworkMode::Full;
        self._engine.preflight_retained(&probe, isolated_network)?;
        let decision =
            self.authorize_retained(&request.policy, &launch, owner, &request.deadline)?;
        resolver.verify_retained_version(
            &request.scope,
            &launch,
            owner,
            &request.deadline,
            &request.version,
            &request.lease,
        )?;
        Ok(decision)
    }

    fn prepare_mount(
        &self,
        _plan: &wefton_feature_ports::isolation::MountPlan,
    ) -> Result<
        wefton_feature_ports::isolation::MountPlan,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(staged_unavailable("prepare_mount"))
    }

    fn credential_context(
        &self,
        project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    > {
        if self.current_policy.is_none() {
            return Err(staged_unavailable("credential_context"));
        }
        self.build_usage_launch_context(project_id, "credential_context")
    }

    fn egress_plan(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_feature_ports::isolation::EgressPlan,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(staged_unavailable("egress_plan"))
    }

    fn launch_context(
        &self,
        project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    > {
        if self.current_policy.is_none() {
            return Err(staged_unavailable("launch_context"));
        }
        self.build_usage_launch_context(project_id, "launch_context")
    }
}

impl IsolationCoordinator {
    fn build_usage_launch_context(
        &self,
        project_id: &str,
        stage: &str,
    ) -> Result<wefton_contracts::usage_records::UsageLaunchContext, WeftonError> {
        if project_id.is_empty()
            || project_id.contains('\0')
            || !project_id.chars().all(|c| !c.is_control())
        {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: format!("{stage}: project id is invalid / 專案識別碼無效"),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("usage_source_context_invalid".into()),
                )]),
            });
        }
        let _ = self._state.project_store(project_id)?;
        let _ = self._projects.effective_project_limits(project_id)?;
        let effective_os_identity = self
            ._state
            .filesystem()
            .current_host_scope()
            .ok()
            .map(|scope| scope.user_identity)
            .filter(|value| !value.is_empty() && !value.contains('\0'))
            .unwrap_or_else(|| "local-user".to_string());
        Ok(wefton_contracts::usage_records::UsageLaunchContext {
            effective_os_identity,
            launch_context_ref: format!("wefton-usage-launch:{project_id}"),
            credential_reference: None,
            access_requirements: vec!["isolated-usage-query".into()],
        })
    }
}

impl wefton_feature_ports::isolation::LaunchAuthorization for IsolationCoordinator {
    fn authorize(
        &self,
        policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        let mut decision = policy_authorized(policy);
        decision.status = PolicyDecisionStatus::Unconfirmed;
        Ok(decision)
    }

    #[cfg(test)]
    fn authorize_scoped(
        &self,
        policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
        launch: &wefton_execution_ports::transport::LaunchScope,
    ) -> Result<wefton_contracts::platform_policy_records::PolicyDecisionResult, WeftonError> {
        let mut decision = policy_authorized(policy);
        decision.status = match &self.current_policy {
            Some(owner) => match owner.current(&policy.scope, launch) {
                Ok(mut current) => {
                    decision.effective_policy_revision = current.policy_revision;
                    current.interface_revision = policy.interface_revision.clone();
                    current.schema_version = policy.schema_version;
                    current.request_id = policy.request_id.clone();
                    current.reason_code = policy.reason_code.clone();
                    if current == *policy {
                        PolicyDecisionStatus::Authorized
                    } else {
                        PolicyDecisionStatus::ChangedRequiresReconcile
                    }
                }
                Err(_) => PolicyDecisionStatus::Unconfirmed,
            },
            None => PolicyDecisionStatus::Unconfirmed,
        };
        Ok(decision)
    }

    fn authorize_retained(
        &self,
        policy: &EffectivePolicy,
        launch: &wefton_execution_ports::transport::LaunchScope,
        owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<PolicyDecisionResult, WeftonError> {
        let mut decision = policy_authorized(policy);
        decision.status = match &self.current_policy {
            Some(resolver) => {
                let mut current =
                    resolver.current_retained(&policy.scope, launch, owner, deadline)?;
                decision.effective_policy_revision = current.policy_revision;
                current.interface_revision = policy.interface_revision.clone();
                current.schema_version = policy.schema_version;
                current.request_id = policy.request_id.clone();
                current.reason_code = policy.reason_code.clone();
                if current == *policy {
                    PolicyDecisionStatus::Authorized
                } else {
                    PolicyDecisionStatus::ChangedRequiresReconcile
                }
            }
            None => PolicyDecisionStatus::Unconfirmed,
        };
        Ok(decision)
    }

    fn authorize_recovery(
        &self,
        request: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        let authorized = request.saved_policy_revision == request.policy.policy_revision
            && request.saved_authorization_revision == request.policy.authorization_revision;
        let status = if authorized {
            PolicyDecisionStatus::Authorized
        } else {
            PolicyDecisionStatus::ChangedRequiresReconcile
        };
        Ok(PolicyDecisionResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status,
            effective_policy_revision: request.policy.policy_revision,
        })
    }
}

pub fn construct(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let handles = services.as_ref();
    let coordinator = Arc::new(isolation_coordinator(
        Arc::clone(&execution.backend),
        Arc::clone(&state.state),
        services.clone(),
        services.clone(),
        services.clone(),
        services.clone(),
        services.clone(),
    ));
    wefton_feature_ports::compose::bind_service(
        handles,
        wefton_feature_ports::compose::BoundService::Isolation(coordinator.clone()),
    )?;
    wefton_feature_ports::compose::bind_service(
        handles,
        wefton_feature_ports::compose::BoundService::Authorization(coordinator),
    )?;
    Ok(())
}

mod sha256 {
    pub(crate) fn digest(data: &[u8]) -> String {
        let mut h = Hasher::new();
        h.update(data);
        h.finalize_hex()
    }

    struct Hasher {
        state: [u32; 8],
        buffer: [u8; 64],
        total_len: u64,
        buffer_len: usize,
    }

    impl Hasher {
        fn new() -> Self {
            Self {
                state: [
                    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                    0x1f83d9ab, 0x5be0cd19,
                ],
                buffer: [0; 64],
                total_len: 0,
                buffer_len: 0,
            }
        }

        fn update(&mut self, mut data: &[u8]) {
            self.total_len += data.len() as u64;
            while !data.is_empty() {
                let take = (64 - self.buffer_len).min(data.len());
                self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
                self.buffer_len += take;
                data = &data[take..];
                if self.buffer_len == 64 {
                    self.compress();
                    self.buffer_len = 0;
                }
            }
        }

        fn finalize_hex(mut self) -> String {
            let bit_len = self.total_len * 8;
            self.buffer[self.buffer_len] = 0x80;
            self.buffer_len += 1;
            if self.buffer_len > 56 {
                self.buffer[self.buffer_len..].fill(0);
                self.compress();
                self.buffer_len = 0;
            }
            self.buffer[self.buffer_len..56].fill(0);
            self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
            self.compress();
            let mut out = String::with_capacity(64);
            for word in self.state {
                out.push_str(&format!("{word:08x}"));
            }
            out
        }

        fn compress(&mut self) {
            let mut w = [0u32; 64];
            for (i, chunk) in self.buffer.as_chunks::<4>().0.iter().take(16).enumerate() {
                w[i] = u32::from_be_bytes(*chunk);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let mut a = self.state[0];
            let mut b = self.state[1];
            let mut c = self.state[2];
            let mut d = self.state[3];
            let mut e = self.state[4];
            let mut f = self.state[5];
            let mut g = self.state[6];
            let mut h = self.state[7];
            const K: [u32; 64] = [
                0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
                0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
                0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
                0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
                0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
                0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
                0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
                0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
                0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
                0xc67178f2,
            ];
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let t1 = h
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let t2 = s0.wrapping_add(maj);
                h = g;
                g = f;
                f = e;
                e = d.wrapping_add(t1);
                d = c;
                c = b;
                b = a;
                a = t1.wrapping_add(t2);
            }
            self.state[0] = self.state[0].wrapping_add(a);
            self.state[1] = self.state[1].wrapping_add(b);
            self.state[2] = self.state[2].wrapping_add(c);
            self.state[3] = self.state[3].wrapping_add(d);
            self.state[4] = self.state[4].wrapping_add(e);
            self.state[5] = self.state[5].wrapping_add(f);
            self.state[6] = self.state[6].wrapping_add(g);
            self.state[7] = self.state[7].wrapping_add(h);
        }
    }
}
