use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::sync::Mutex;

use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_contracts::platform_records::{PlatformDeadline, PlatformScope};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

pub const MAX_TUNNELS: usize = 16;
pub const RESOLVER_SLOTS: usize = 2;
pub const MAX_HEAD_BYTES: usize = 8 * 1024;
pub const MAX_ANSWERS: usize = 16;
pub const MAX_METADATA_RECORDS: usize = 128;
pub const PRE_READY_MS: u64 = 10_000;
pub const IDLE_MS: u64 = 90_000;
pub const APPROVED_PORT: u16 = 443;
pub const MAX_BYTES_PER_DIRECTION: u64 = 64 * 1024;
const LOCAL_PIPE_WINDOW: u32 = 32 * 1024;
pub const RESOLVE_BUDGET_MS: u64 = 5_000;
pub const DIAL_TIMEOUT_MS: u64 = 10_000;
pub const HEAD_TIMEOUT_MS: u64 = 10_000;
pub const STOP_JOIN_MS: u64 = 5_000;
pub const PIPE_NAMESPACE_PREFIX: &str = r"\\.\pipe\wefton-egress-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedEndpoint {
    pub host: String,
    pub port: u16,
}

/// The relay endpoint reference for an admitted runtime. A signed row names
/// its hosts; a runtime admitted on the vendor's own signature carries the
/// hosts of its reviewed trust policy. A runtime the user confirmed without
/// vendor evidence never gets relay endpoints.
pub fn signed_endpoint_reference(
    admitted: &wefton_contracts::runtime_list::resolve::ResolvedIdentity,
) -> Result<Option<String>, WeftonError> {
    use wefton_contracts::runtime_list::resolve::AdmissionKind;
    if !matches!(
        admitted.admission,
        AdmissionKind::Signed | AdmissionKind::LocalVerified
    ) || admitted.egress_hosts.is_empty()
    {
        return Ok(None);
    }
    let binding = serde_json::to_vec(&(
        &admitted.runtime_id,
        &admitted.version,
        &admitted.executable_sha256,
        APPROVED_PORT,
        &admitted.egress_hosts,
    ))
    .map_err(|_| signed_egress_unconfirmed())?;
    Ok(Some(format!(
        "windows-egress:{}",
        wefton_foundation::sha256_hex(&binding)
    )))
}

pub fn authenticated_endpoints(
    admitted: &wefton_contracts::runtime_list::resolve::ResolvedIdentity,
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
) -> Result<Vec<ApprovedEndpoint>, WeftonError> {
    let evidence = request.policy.version_evidence.as_ref();
    let reference = signed_endpoint_reference(admitted)?;
    if admitted.runtime_id != request.runtime_id
        || admitted.version != request.version.selected_version
        || evidence.is_none_or(|e| e.binary_hash != admitted.executable_sha256)
        || reference.is_none()
        || reference != request.policy.network.domain_policy_ref
    {
        return Err(signed_egress_unconfirmed());
    }
    Ok(admitted
        .egress_hosts
        .iter()
        .map(|host| ApprovedEndpoint {
            host: host.clone(),
            port: APPROVED_PORT,
        })
        .collect())
}

fn signed_egress_unconfirmed() -> WeftonError {
    egress_error(
        "signed_endpoints_unconfirmed",
        "Signed Windows relay endpoints could not be verified / 無法驗證已簽署的 Windows 轉送端點",
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostAuthority {
    sealed: (),
}

impl HostAuthority {
    pub fn host_side() -> Self {
        HostAuthority { sealed: () }
    }
}

#[derive(Debug, Clone)]
pub struct EgressSpec {
    pub request_id: String,
    pub scope: PlatformScope,
    pub reason_code: String,
    pub attempt_id: String,
    pub endpoints: Vec<ApprovedEndpoint>,
    pub appcontainer_sid: Vec<u8>,
    pub deadline: PlatformDeadline,
    pub network_mode: NetworkMode,
    pub authority: HostAuthority,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EgressCounters {
    pub tunnels_opened: u64,
    pub tunnels_denied: u64,
    pub tunnels_closed_idle: u64,
    pub tunnels_capped: u64,
    pub bytes_client_to_upstream: u64,
    pub bytes_upstream_to_client: u64,
    pub peak_buffered_client_to_upstream: u64,
    pub peak_buffered_upstream_to_client: u64,
    pub resolutions: u64,
    pub resolution_denied: u64,
    pub interface_refreshes: u64,
    pub interface_refresh_failed: u64,
    pub metadata_overflow: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataRecord {
    pub seq: u64,
    pub kind: String,
    pub attempt_id: String,
    pub host: String,
    pub port: u16,
    pub verdict: String,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepTimings {
    pub validate_ms: u64,
    pub random_name_ms: u64,
    pub snapshot_ms: u64,
    pub listen_ready_ms: u64,
    pub total_ms: u64,
}

fn egress_error(reason: &str, message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        ErrorCode::Forbidden,
        message,
        &details,
        &held_value_registry(),
    )
}

fn invalid_input(reason: &str, message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &details,
        &held_value_registry(),
    )
}

pub fn is_local_pipe_name(name: &str) -> bool {
    if !name.starts_with(PIPE_NAMESPACE_PREFIX) {
        return false;
    }
    let tail = &name[PIPE_NAMESPACE_PREFIX.len()..];
    tail.len() == 32 && tail.chars().all(|c| c.is_ascii_hexdigit())
}

pub(crate) fn appcontainer_sid_len(sid_bytes: &[u8]) -> Option<usize> {
    if sid_bytes.len() < 8 || sid_bytes[0] != 1 {
        return None;
    }
    if sid_bytes[2..8] != [0, 0, 0, 0, 0, 15] {
        return None;
    }
    let count = sid_bytes[1] as usize;
    if count != 8 && count != 12 {
        return None;
    }
    let need = 8 + 4 * count;
    if sid_bytes.len() != need {
        return None;
    }
    let first = u32::from_le_bytes([sid_bytes[8], sid_bytes[9], sid_bytes[10], sid_bytes[11]]);
    if first != 2 {
        return None;
    }
    Some(need)
}

pub fn random_pipe_name() -> Result<String, WeftonError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| {
        invalid_input(
            "egress_entropy_failed",
            "per-attempt pipe entropy unavailable",
        )
    })?;
    let mut name = String::with_capacity(PIPE_NAMESPACE_PREFIX.len() + 32);
    name.push_str(PIPE_NAMESPACE_PREFIX);
    for b in bytes {
        name.push_str(&format!("{b:02x}"));
    }
    debug_assert!(is_local_pipe_name(&name));
    Ok(name)
}

fn live_pipe_names() -> &'static Mutex<HashSet<String>> {
    static NAMES: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| Mutex::new(HashSet::new()))
}

#[cfg(test)]
pub(crate) fn live_contains(name: &str) -> bool {
    live_pipe_names()
        .lock()
        .map(|names| names.contains(name))
        .unwrap_or(false)
}

pub(crate) fn reserve_pipe_name(name: &str) -> Result<(), WeftonError> {
    let mut names = live_pipe_names()
        .lock()
        .map_err(|_| invalid_input("egress_registry_poisoned", "pipe name registry unavailable"))?;
    if !names.insert(name.to_string()) {
        return Err(egress_error(
            "egress_name_reuse",
            "pipe name already live for this attempt boundary",
        ));
    }
    Ok(())
}

pub(crate) fn release_pipe_name(name: &str) {
    if let Ok(mut names) = live_pipe_names().lock() {
        names.remove(name);
    }
}

pub fn parse_connect_head(head: &[u8]) -> Result<(String, u16, usize), WeftonError> {
    let end = head
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| {
            invalid_input("egress_head_unterminated", "CONNECT head has no terminator")
        })?;
    if end + 4 > MAX_HEAD_BYTES {
        return Err(egress_error(
            "egress_head_too_large",
            "CONNECT head exceeds its bound",
        ));
    }
    let header = std::str::from_utf8(&head[..end])
        .map_err(|_| invalid_input("egress_head_not_ascii", "CONNECT head is not ASCII"))?;
    if !header.is_ascii() {
        return Err(invalid_input(
            "egress_head_not_ascii",
            "CONNECT head is not ASCII",
        ));
    }
    let mut lines = header.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| invalid_input("egress_head_empty", "CONNECT head has no request line"))?;
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("");
    let authority = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    if method != "CONNECT" || parts.next().is_some() {
        return Err(egress_error(
            "egress_method_denied",
            "only strict HTTP CONNECT is proxied",
        ));
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(egress_error(
            "egress_version_denied",
            "CONNECT version is not proxied",
        ));
    }
    for line in lines {
        let (_, value) = line.split_once(':').ok_or_else(|| {
            egress_error("egress_header_denied", "CONNECT header field has no name")
        })?;
        let name = &line[..line.len() - value.len() - 1];
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        {
            return Err(egress_error(
                "egress_header_denied",
                "CONNECT header field name is not a token",
            ));
        }
        if !value
            .bytes()
            .all(|b| b == b'\t' || (0x20..0x7f).contains(&b))
        {
            return Err(egress_error(
                "egress_header_denied",
                "CONNECT header field value is not valid",
            ));
        }
    }
    if authority.is_empty() || authority.contains('@') || authority.contains('/') {
        return Err(egress_error(
            "egress_authority_denied",
            "CONNECT authority shape is not proxied",
        ));
    }
    let (host_part, port_part) = authority
        .rsplit_once(':')
        .ok_or_else(|| egress_error("egress_authority_denied", "CONNECT authority has no port"))?;
    if host_part.is_empty() || host_part.starts_with('[') || port_part.is_empty() {
        return Err(egress_error(
            "egress_authority_denied",
            "CONNECT authority shape is not proxied",
        ));
    }
    let port: u16 = if !port_part.is_empty()
        && port_part.len() <= 5
        && port_part.bytes().all(|b| b.is_ascii_digit())
        && (port_part.len() == 1 || !port_part.starts_with('0'))
    {
        port_part.parse().map_err(|_| {
            egress_error(
                "egress_authority_denied",
                "CONNECT authority port is not numeric",
            )
        })?
    } else {
        return Err(egress_error(
            "egress_authority_denied",
            "CONNECT authority port is not numeric",
        ));
    };
    let host = host_part.to_ascii_lowercase();
    Ok((host, port, end + 4))
}

pub use wefton_contracts::runtime_list::document::is_dns_hostname;

pub(crate) fn canonical_ip(addr: &IpAddr) -> IpAddr {
    match addr {
        IpAddr::V4(_) => *addr,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(mapped) => IpAddr::V4(mapped),
            None => *addr,
        },
    }
}

pub fn is_global_ip(addr: &IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            if v4.is_unspecified() || v4.is_loopback() || v4.is_link_local() || v4.is_multicast() {
                return false;
            }
            if o[0] == 192 && o[1] == 0 && o[2] == 0 {
                return false;
            }
            if o[0] == 192 && o[1] == 31 && o[2] == 196 {
                return false;
            }
            if o[0] == 192 && o[1] == 52 && o[2] == 193 {
                return false;
            }
            if o[0] == 192 && o[1] == 88 && o[2] == 99 {
                return false;
            }
            if o[0] == 192 && o[1] == 175 && o[2] == 48 {
                return false;
            }
            if o[0] == 10 {
                return false;
            }
            if o[0] == 172 && (16..32).contains(&o[1]) {
                return false;
            }
            if o[0] == 192 && o[1] == 168 {
                return false;
            }
            if o[0] == 100 && (64..128).contains(&o[1]) {
                return false;
            }
            if o[0] == 198 && (18..20).contains(&o[1]) {
                return false;
            }
            if (o[0] == 192 && o[1] == 0 && o[2] == 2)
                || (o[0] == 198 && o[1] == 51 && o[2] == 100)
                || (o[0] == 203 && o[1] == 0 && o[2] == 113)
            {
                return false;
            }
            if o[0] >= 240 {
                return false;
            }
            if o[0] == 0 {
                return false;
            }
            true
        }
        IpAddr::V6(v6) => {
            if v6.is_unspecified() || v6.is_loopback() || v6.is_multicast() {
                return false;
            }
            if let Some(inner) = v6.to_ipv4_mapped() {
                return is_global_ip(&IpAddr::V4(inner));
            }
            if v6.to_ipv4().is_some() {
                return false;
            }
            let seg = v6.segments();
            if (seg[0] & 0xfe00) == 0xfc00 {
                return false;
            }
            if (seg[0] & 0xffc0) == 0xfe80 {
                return false;
            }
            if seg[0] == 0x2001 && seg[1] == 0x0db8 {
                return false;
            }
            if seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 {
                return false;
            }
            if seg[0] == 0x2001 && seg[1] == 0 {
                return false;
            }
            if seg[0] == 0x2001 && seg[1] == 0x0001 {
                return false;
            }
            if seg[0] == 0x2001 && seg[1] == 0x0002 && seg[2] == 0 {
                return false;
            }
            if seg[0] == 0x2001 && seg[1] == 0x0003 {
                return false;
            }
            if seg[0] == 0x2001 && seg[1] == 4 && seg[2] == 0x0112 {
                return false;
            }
            if seg[0] == 0x2001 && (seg[1] & 0xfff0) == 0x0010 {
                return false;
            }
            if seg[0] == 0x2001 && (seg[1] & 0xfff0) == 0x0020 {
                return false;
            }
            if seg[0] == 0x2001 && (seg[1] & 0xfff0) == 0x0030 {
                return false;
            }
            if seg[0] == 0x2002 {
                return false;
            }
            if seg[0] == 0x0064 && seg[1] == 0xff9b {
                return false;
            }
            if seg[0] == 0x2620 && seg[1] == 0x004f && seg[2] == 0x8000 {
                return false;
            }
            if seg[0] == 0x3fff && (seg[1] & 0xf000) == 0x0000 {
                return false;
            }
            if seg[0] == 0x5f00 {
                return false;
            }
            if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0xffff {
                return false;
            }
            true
        }
    }
}

#[path = "win_egress_engine.rs"]
mod engine;
#[path = "win_egress_owner.rs"]
mod owner;
#[path = "win_egress_pipe.rs"]
mod pipe;
pub use engine::*;
pub use owner::*;
pub use pipe::*;

#[cfg(test)]
#[path = "win_egress_tests.rs"]
mod tests;

pub mod relay;
