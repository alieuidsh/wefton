#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainSource {
    Verified,
    BuiltIn,
    Configured,
    NoKnownDomains,
    Guess,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDomainRecord {
    pub verified_on: String,
    pub domains: Vec<String>,
    pub optional: Vec<String>,
    pub how: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDomainEntry {
    pub verified_on: String,
    pub domains: Vec<String>,
    pub optional: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveAllowlist {
    pub domains: Vec<String>,
    pub sources: std::collections::BTreeMap<String, Vec<String>>,
    pub missing: Vec<String>,
    pub unverified: std::collections::BTreeMap<String, Vec<String>>,
    pub verified: std::collections::BTreeMap<String, crate::egress_rules::VerifiedDomainEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyPolicyData {
    pub allow: Vec<String>,
    pub ports: Vec<u16>,
    pub listen_host: String,
    pub listen_port: u16,
    pub dns: Vec<String>,
    pub max_labels: u32,
    pub log_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyConfigResult {
    pub config: crate::egress_rules::ProxyPolicyData,
    pub effective: crate::egress_rules::EffectiveAllowlist,
}

pub fn normalize_allow_domain(
    domain: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    domain_of(domain)
        .ok_or_else(|| egress_invalid(&invalid_entry("sandbox.egress.allow", domain), None))
}

pub fn effective_allowlist(
    egress: &crate::iso_policy::EgressPolicy,
    runtime_plugin_ids: &[String],
    verified_table: &std::collections::BTreeMap<String, crate::egress_rules::VerifiedDomainRecord>,
    api_route_hosts: &[String],
) -> Result<crate::egress_rules::EffectiveAllowlist, wefton_foundation::core_error::WeftonError> {
    let mut sources: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut note = |domain: &str, source: String| {
        let origins = sources.entry(domain.to_string()).or_default();
        if !origins.contains(&source) {
            origins.push(source);
        }
    };
    let mut ids: Vec<&String> = Vec::new();
    runtime_plugin_ids.iter().for_each(|id| {
        if !ids.contains(&id) {
            ids.push(id)
        }
    });
    let (mut missing, mut verified) = (Vec::new(), BTreeMap::new());
    for id in ids.iter().copied() {
        let entry = verified_table.get(id).map(verified_entry).transpose()?;
        let extra = egress
            .per_runtime
            .get(id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for domain in entry.iter().flat_map(|e| e.domains.iter()) {
            note(domain, format!("verified:{id}"));
        }
        for domain in extra {
            note(domain, format!("per_runtime:{id}"));
        }
        match entry {
            Some(entry) => {
                verified.insert(id.clone(), entry);
            }
            None if extra.is_empty() => missing.push(id.clone()),
            None => {}
        }
    }
    for domain in &egress.allow {
        note(domain, "allow".to_string());
    }
    for host in api_route_hosts {
        note(&normalize_allow_domain(host)?, "api-route".to_string());
    }
    for id in ids.iter().filter(|id| id.starts_with("api.")) {
        if api_route_hosts.is_empty() && !missing.contains(*id) {
            missing.push((*id).clone());
        } else if !api_route_hosts.is_empty() {
            missing.retain(|m| m != *id);
        }
    }
    missing.sort();
    let domains = sources.keys().cloned().collect();
    let unverified = BTreeMap::new();
    Ok(EffectiveAllowlist {
        domains,
        sources,
        missing,
        unverified,
        verified,
    })
}

pub fn effective_mode(
    configured: Option<wefton_contracts::platform_policy_records::NetworkMode>,
) -> wefton_contracts::platform_policy_records::NetworkMode {
    configured.unwrap_or(NetworkMode::Full)
}

pub fn build_proxy_config(
    sandbox: &crate::iso_policy::SandboxPolicy,
    runtime_plugin_ids: &[String],
    upstream_dns: &[String],
    api_route_hosts: &[String],
) -> Result<crate::egress_rules::ProxyConfigResult, wefton_foundation::core_error::WeftonError> {
    let Some(egress) = sandbox.egress.as_ref() else {
        return Err(egress_invalid(
            "buildProxyConfig needs a sandbox with network allowlist",
            None,
        ));
    };
    check_egress(egress)?;
    let effective = effective_allowlist(
        egress,
        runtime_plugin_ids,
        &BTreeMap::new(),
        api_route_hosts,
    )?;
    if effective.missing.iter().any(|id| id.starts_with("api.")) {
        let fix = "wefton api-route set --provider <provider-id> --model <model-id> --host <domain> --actor human:<name>";
        let m = format!("API route has no host configured; run: {fix}");
        let details = vec![
            ("reason", text("api_route_host_not_configured")),
            ("fix", text(fix)),
        ];
        return Err(fail(ErrorCode::Forbidden, &m, details));
    }
    let dns = if egress.dns.is_empty() {
        upstream_dns
    } else {
        &egress.dns
    };
    let config = ProxyPolicyData {
        allow: effective.domains.clone(),
        ports: egress.ports.clone(),
        listen_host: "0.0.0.0".to_string(),
        listen_port: egress.proxy_port,
        dns: dns.to_vec(),
        max_labels: egress.max_labels,
        log_only: egress.log_only,
    };
    proxy_config_ok(&config)?;
    Ok(ProxyConfigResult { config, effective })
}

pub fn egress_change(
    egress: &crate::iso_policy::EgressPolicy,
    domain: &str,
    allow: bool,
) -> Result<crate::iso_policy::EgressPolicy, wefton_foundation::core_error::WeftonError> {
    let domain = normalize_allow_domain(domain)?;
    let present = egress.allow.contains(&domain);
    let allow_list = match (allow, present) {
        (true, true) => egress.allow.clone(),
        (true, false) => egress.allow.iter().chain([&domain]).cloned().collect(),
        (false, true) => egress
            .allow
            .iter()
            .filter(|d| **d != domain)
            .cloned()
            .collect(),
        (false, false) => {
            let m = format!("{domain} is not in sandbox.egress.allow");
            let details = vec![
                ("reason", text("domain_not_in_allow")),
                ("domain", text(&domain)),
            ];
            return Err(fail(ErrorCode::InvalidInput, &m, details));
        }
    };
    let changed = EgressPolicy {
        allow: allow_list,
        per_runtime: egress.per_runtime.clone(),
        ports: egress.ports.clone(),
        proxy_port: egress.proxy_port,
        dns: egress.dns.clone(),
        max_labels: egress.max_labels,
        log_only: egress.log_only,
    };
    check_egress(&changed)?;
    Ok(changed)
}

use crate::iso_policy::{
    EgressPolicy, Obj, ProjectSetup, ProjectSetupByRuntime, Res, RoleOverrides, bad, bad_with,
    check_limits, fail, int_in, is_plugin_id, json_text, keys_ok, not_null, opt, str_of, text,
};
use crate::launch_plan::{package_ok, package_reason};
use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const MAX_DOMAINS: usize = 64;
const ROLE_KEYS: &str = "memory cpus pidsLimit timeoutMs idleMs toolMaxMs totalMs firstEventMs";
const SETUP_KEYS: &str = "python_requirements python_packages commands env_dir python by_runtime \
    build_timeout_minutes allow_base_fallback";
const ENTRY_KEYS: &str = "python_requirements python_packages commands";

fn egress_invalid(message: &str, field: Option<&str>) -> WeftonError {
    let mut details = vec![("reason", text("egress_invalid"))];
    details.extend(field.map(|f| ("field", text(f))));
    fail(ErrorCode::InvalidInput, message, details)
}

fn invalid_entry(label: &str, shown: &str) -> String {
    format!(
        "{label} has an invalid entry: {shown} (an IP literal, a wildcard-only value or an empty value is not allowed)"
    )
}

fn domain_of(entry: &str) -> Option<String> {
    let lower = entry.to_lowercase();
    let domain = lower.strip_prefix("*.").unwrap_or(&lower);
    let labels: Vec<&str> = domain.split('.').collect();
    let label_ok = |l: &&str| {
        let (b, inner) = (l.as_bytes(), |c: &u8| {
            c.is_ascii_lowercase() || c.is_ascii_digit()
        });
        let edges = b.first().is_some_and(inner) && b.last().is_some_and(inner);
        b.len() <= 63 && edges && b.iter().all(|c| inner(c) || *c == b'-')
    };
    let numeric_tld = labels
        .last()
        .is_some_and(|l| l.bytes().all(|c| c.is_ascii_digit()));
    let ip = ipv4_ok(domain) || ipv6_ok(domain);
    let ok = !entry.is_empty() && !ip && labels.len() >= 2 && domain.len() <= 253;
    (ok && labels.iter().all(label_ok) && !numeric_tld).then(|| domain.to_string())
}

fn dns_ok(entry: &str) -> bool {
    let (ip, port) = entry
        .split_once(':')
        .map_or((entry, None), |(ip, p)| (ip, Some(p)));
    let port_ok = |p: &str| {
        p.len() <= 5
            && p.bytes().all(|c| c.is_ascii_digit())
            && p.parse::<u16>().is_ok_and(|n| n >= 1)
    };
    ipv6_ok(entry) || (ipv4_ok(ip) && port.is_none_or(port_ok))
}

fn ipv4_ok(text: &str) -> bool {
    let octet = |p: &str| {
        let digits = (1..=3).contains(&p.len()) && p.bytes().all(|c| c.is_ascii_digit());
        digits && (p == "0" || !p.starts_with('0')) && p.parse::<u16>().is_ok_and(|n| n <= 255)
    };
    text.split('.').count() == 4 && text.split('.').all(octet)
}

fn ipv6_ok(text: &str) -> bool {
    let groups = |part: &str, last: bool| -> Option<usize> {
        if part.is_empty() {
            return Some(0);
        }
        let pieces: Vec<&str> = part.split(':').collect();
        let mut count = 0;
        for (i, piece) in pieces.iter().enumerate() {
            if last && i + 1 == pieces.len() && piece.contains('.') {
                count += 2;
                ipv4_ok(piece).then_some(())?;
                continue;
            }
            let hex =
                (1..=4).contains(&piece.len()) && piece.bytes().all(|c| c.is_ascii_hexdigit());
            hex.then_some(())?;
            count += 1;
        }
        Some(count)
    };
    match text.split_once("::") {
        None => groups(text, true) == Some(8),
        Some((_, tail)) if tail.contains("::") => false,
        Some((head, tail)) => match (groups(head, false), groups(tail, true)) {
            (Some(a), Some(b)) => a + b <= 7,
            _ => false,
        },
    }
}

fn domain_list(items: &[Option<&str>], shown: &[String], label: &str) -> Res<Vec<String>> {
    if items.len() > MAX_DOMAINS {
        let m = format!("{label} must be an array of at most {MAX_DOMAINS} domains");
        return Err(egress_invalid(&m, Some(label)));
    }
    let mut out: Vec<String> = Vec::new();
    for (item, shown) in items.iter().zip(shown) {
        let Some(domain) = item.and_then(domain_of) else {
            return Err(egress_invalid(&invalid_entry(label, shown), Some(label)));
        };
        if !out.contains(&domain) {
            out.push(domain);
        }
    }
    Ok(out)
}

fn json_domains(value: &JsonValue, label: &str) -> Res<Vec<String>> {
    let JsonValue::Array(items) = value else {
        let m = format!("{label} must be an array of at most {MAX_DOMAINS} domains");
        return Err(egress_invalid(&m, Some(label)));
    };
    let strs: Vec<Option<&str>> = items.iter().map(str_of).collect();
    domain_list(
        &strs,
        &items.iter().map(json_text).collect::<Vec<_>>(),
        label,
    )
}

fn typed_domains(items: &[String], label: &str) -> Res<Vec<String>> {
    let strs: Vec<Option<&str>> = items.iter().map(|s| Some(s.as_str())).collect();
    domain_list(
        &strs,
        &items
            .iter()
            .map(|s| json_text(&text(s)))
            .collect::<Vec<_>>(),
        label,
    )
}

fn ports_error() -> WeftonError {
    let m = "sandbox.egress.ports must be an array of 1 to 16 integers from 1 to 65535";
    egress_invalid(m, Some("ports"))
}

fn dns_error() -> WeftonError {
    egress_invalid(
        "sandbox.egress.dns must be at most 4 entries, each \"ip\" or \"ip:port\"",
        Some("dns"),
    )
}

fn range_error(field: &str, min: u32, max: u32) -> WeftonError {
    let m = format!("sandbox.egress.{field} must be an integer from {min} to {max}");
    egress_invalid(&m, Some(field))
}

pub(crate) fn normalize_egress(raw: &JsonValue) -> Res<EgressPolicy> {
    let JsonValue::Object(raw) = raw else {
        return Err(egress_invalid("sandbox.egress must be an object", None));
    };
    keys_ok(
        raw,
        "allow per_runtime ports proxy_port dns max_labels log_only",
        "sandbox.egress",
        true,
    )?;
    let allow = opt(raw, "allow", |v| json_domains(v, "sandbox.egress.allow"))?.unwrap_or_default();
    let empty = Obj::new();
    let per_runtime_raw = match raw.get("per_runtime") {
        None => &empty,
        Some(JsonValue::Object(map)) => map,
        Some(_) => {
            let m = "sandbox.egress.per_runtime must be an object keyed by runtime plugin id";
            return Err(egress_invalid(m, Some("per_runtime")));
        }
    };
    let mut per_runtime = BTreeMap::new();
    for (id, list) in per_runtime_raw {
        plugin_key(id)?;
        per_runtime.insert(
            id.clone(),
            json_domains(list, &format!("sandbox.egress.per_runtime.{id}"))?,
        );
    }
    let ports = |v: &JsonValue| match v {
        JsonValue::Array(items) if (1..=16).contains(&items.len()) => items
            .iter()
            .map(|p| int_in::<u16>(p, 1, 65535))
            .collect::<Option<Vec<u16>>>()
            .ok_or_else(ports_error),
        _ => Err(ports_error()),
    };
    let dns = |v: &JsonValue| match v {
        JsonValue::Array(items) if items.len() <= 4 => {
            let entry = |d: &JsonValue| str_of(d).filter(|s| dns_ok(s)).map(str::to_string);
            items
                .iter()
                .map(entry)
                .collect::<Option<Vec<String>>>()
                .ok_or_else(dns_error)
        }
        _ => Err(dns_error()),
    };
    let log_only = |v: &JsonValue| match v {
        JsonValue::Bool(b) => Ok(*b),
        _ => Err(egress_invalid(
            "sandbox.egress.log_only must be true or false",
            Some("log_only"),
        )),
    };
    let ports = opt(raw, "ports", ports)?.unwrap_or_else(|| vec![443]);
    let dns = opt(raw, "dns", dns)?.unwrap_or_default();
    let log_only = opt(raw, "log_only", log_only)?.unwrap_or(false);
    let proxy = |v: &JsonValue| {
        int_in::<u16>(v, 1024, 65535).ok_or_else(|| range_error("proxy_port", 1024, 65535))
    };
    let labels =
        |v: &JsonValue| int_in::<u32>(v, 1, 20).ok_or_else(|| range_error("max_labels", 1, 20));
    let proxy_port = opt(raw, "proxy_port", proxy)?.unwrap_or(3128);
    let max_labels = opt(raw, "max_labels", labels)?.unwrap_or(6);
    Ok(EgressPolicy {
        allow,
        per_runtime,
        ports,
        proxy_port,
        dns,
        max_labels,
        log_only,
    })
}

fn plugin_key(id: &str) -> Res<()> {
    if is_plugin_id(id) {
        return Ok(());
    }
    let m = "sandbox.egress.per_runtime keys must be runtime plugin ids";
    let details = vec![("reason", text("egress_invalid")), ("pluginId", text(id))];
    Err(fail(ErrorCode::InvalidInput, m, details))
}

pub(crate) fn check_egress(egress: &EgressPolicy) -> Res<()> {
    typed_domains(&egress.allow, "sandbox.egress.allow")?;
    for (id, list) in &egress.per_runtime {
        plugin_key(id)?;
        typed_domains(list, &format!("sandbox.egress.per_runtime.{id}"))?;
    }
    if !(1..=16).contains(&egress.ports.len()) || egress.ports.contains(&0) {
        Err(ports_error())
    } else if egress.proxy_port < 1024 {
        Err(range_error("proxy_port", 1024, 65535))
    } else if egress.dns.len() > 4 || !egress.dns.iter().all(|d| dns_ok(d)) {
        Err(dns_error())
    } else if !(1..=20).contains(&egress.max_labels) {
        Err(range_error("max_labels", 1, 20))
    } else {
        Ok(())
    }
}

fn proxy_config_ok(config: &ProxyPolicyData) -> Res<()> {
    let refuse = |what: String| Err(egress_invalid(&format!("egress config: {what}"), None));
    if config.allow.len() > MAX_DOMAINS {
        return refuse(format!("allow has more than {MAX_DOMAINS} entries"));
    }
    if let Some(entry) = config.allow.iter().find(|d| domain_of(d).is_none()) {
        return refuse(format!("invalid allow entry: {entry}"));
    }
    if config.ports.is_empty() || config.ports.contains(&0) {
        refuse("ports must be a non-empty array of integers 1..65535".to_string())
    } else if !config.dns.iter().all(|d| dns_ok(d)) {
        refuse("dns entries must be \"ip\" or \"ip:port\"".to_string())
    } else if !(1..=20).contains(&config.max_labels) {
        refuse("max_labels must be an integer from 1 to 20".to_string())
    } else {
        Ok(())
    }
}

fn verified_entry(record: &VerifiedDomainRecord) -> Res<VerifiedDomainEntry> {
    let dedup = |list: &[String]| -> Res<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for d in list.iter().map(|d| normalize_allow_domain(d)) {
            let d = d?;
            if !out.contains(&d) {
                out.push(d);
            }
        }
        Ok(out)
    };
    let (domains, optional) = (dedup(&record.domains)?, dedup(&record.optional)?);
    Ok(VerifiedDomainEntry {
        verified_on: record.verified_on.clone(),
        domains,
        optional,
    })
}

pub(crate) fn project_setup_of(value: &JsonValue) -> Res<ProjectSetup> {
    let JsonValue::Object(setup) = value else {
        return Err(bad("sandbox.project_setup must be an object"));
    };
    keys_ok(setup, SETUP_KEYS, "sandbox.project_setup", false)?;
    let fallback = |v: &JsonValue| match v {
        JsonValue::Bool(b) => Ok(*b),
        _ => Err(bad(
            "sandbox.project_setup.allow_base_fallback must be boolean",
        )),
    };
    let minutes = |v: &JsonValue| {
        let m = "sandbox.project_setup.build_timeout_minutes must be an integer from 1 to 360";
        int_in::<u32>(v, 1, 360)
            .ok_or_else(|| bad_with(m, "reason", &text("project_env_build_timeout_invalid")))
    };
    let python = |v: &JsonValue| match str_of(v).filter(|p| python_ok(p)) {
        Some(p) => Ok(p.to_string()),
        None => Err(bad(
            "sandbox.project_setup.python must be in the supported range 3.8\u{2013}3.15 (optionally with a patch version)",
        )),
    };
    let allow_base_fallback = opt(setup, "allow_base_fallback", fallback)?;
    let build_timeout_minutes = opt(setup, "build_timeout_minutes", minutes)?;
    let python = opt(setup, "python", python)?;
    let (python_requirements, python_packages, commands) = setup_lists(setup)?;
    let env_dir = match setup.get("env_dir") {
        None | Some(JsonValue::Null) => "/opt/project-env".to_string(),
        Some(JsonValue::String(d)) if env_dir_ok(d) => d.clone(),
        Some(_) => {
            return Err(bad(
                "sandbox.project_setup.env_dir must be an absolute container path",
            ));
        }
    };
    let by_runtime = opt(setup, "by_runtime", by_runtime_of)?;
    Ok(ProjectSetup {
        python_requirements,
        python_packages,
        commands,
        env_dir,
        build_timeout_minutes,
        allow_base_fallback,
        python,
        by_runtime,
    })
}

fn by_runtime_of(value: &JsonValue) -> Res<BTreeMap<String, ProjectSetupByRuntime>> {
    let JsonValue::Object(map) = value else {
        return Err(bad(
            "sandbox.project_setup.by_runtime must be an object keyed by runtime plugin id",
        ));
    };
    let mut out = BTreeMap::new();
    for (id, entry) in map {
        if !is_plugin_id(id) {
            let m = "sandbox.project_setup.by_runtime keys must be runtime plugin ids";
            return Err(bad_with(m, "pluginId", &text(id)));
        }
        let at = format!("sandbox.project_setup.by_runtime.{id}");
        let JsonValue::Object(entry) = entry else {
            return Err(bad(&format!("{at} must be an object")));
        };
        keys_ok(entry, ENTRY_KEYS, &at, false)?;
        let (python_requirements, python_packages, commands) = setup_lists(entry)?;
        out.insert(
            id.clone(),
            ProjectSetupByRuntime {
                python_requirements,
                python_packages,
                commands,
            },
        );
    }
    Ok(out)
}

fn python_ok(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    let num = |p: &str| {
        (!p.is_empty() && p.bytes().all(|c| c.is_ascii_digit())).then(|| p.parse::<u64>().ok())
    };
    let all_digits = parts.iter().all(|p| num(p).is_some());
    let minor_ok = parts
        .get(1)
        .and_then(|m| num(m).flatten())
        .is_some_and(|m| (8..=15).contains(&m));
    (2..=3).contains(&parts.len()) && all_digits && num(parts[0]) == Some(Some(3)) && minor_ok
}

fn env_dir_ok(d: &str) -> bool {
    let chars = d
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"._/-".contains(&c));
    d.len() > 1 && d.starts_with('/') && chars && !d.split('/').any(|p| p == "." || p == "..")
}

type SetupLists = (Vec<String>, Vec<String>, Vec<String>);

fn setup_lists(setup: &Obj) -> Res<SetupLists> {
    let strings = |key: &str, ok: fn(&str) -> bool, message: &str| -> Res<Vec<String>> {
        let items = match setup.get(key) {
            None | Some(JsonValue::Null) => return Ok(Vec::new()),
            Some(JsonValue::Array(items)) => items,
            Some(_) => return Err(bad(message)),
        };
        let item = |v: &JsonValue| str_of(v).filter(|s| ok(s)).map(str::to_string);
        items
            .iter()
            .map(item)
            .collect::<Option<Vec<String>>>()
            .ok_or_else(|| bad(message))
    };
    let m = "sandbox.project_setup.python_requirements must contain safe relative paths";
    let requirements = strings("python_requirements", requirement_ok, m)?;
    let packages = package_list(setup.get("python_packages"))?;
    let m = "sandbox.project_setup.commands must contain single-line non-empty strings";
    let commands = strings(
        "commands",
        |c| !c.trim().is_empty() && !c.contains(['\0', '\n', '\r']),
        m,
    )?;
    Ok((requirements, packages, commands))
}

fn requirement_ok(p: &str) -> bool {
    let chars = p
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"._/-".contains(&c));
    let segment = |s: &str| !s.is_empty() && s != "." && s != ".." && !s.starts_with('-');
    !p.is_empty() && chars && !p.starts_with('/') && p.split('/').all(segment)
}

fn package_list(value: Option<&JsonValue>) -> Res<Vec<String>> {
    let refuse = |m: &str, entry: &JsonValue, detail: Option<&str>| {
        let mut details = vec![
            ("reason", text("project_env_package_invalid")),
            ("entry", entry.clone()),
        ];
        details.extend(detail.map(|d| ("detail", text(d))));
        Err(fail(ErrorCode::InvalidInput, m, details))
    };
    let items = match value {
        None | Some(JsonValue::Null) => return Ok(Vec::new()),
        Some(JsonValue::Array(items)) => items,
        Some(other) => {
            return refuse(
                "sandbox.project_setup.python_packages must be a list",
                other,
                None,
            );
        }
    };
    if let Some(extra) = items.get(64) {
        return refuse(
            "sandbox.project_setup.python_packages exceeds 64 entries",
            extra,
            None,
        );
    }
    let mut out = Vec::new();
    for entry in items {
        let why = match str_of(entry) {
            Some(s) if s.chars().count() <= 200 && package_ok(s) => {
                out.push(s.to_string());
                continue;
            }
            Some(s) => package_reason(s),
            None => "must be a string",
        };
        let m = format!("invalid project Python package {}: {why}", json_text(entry));
        return refuse(&m, entry, Some(why));
    }
    Ok(out)
}

pub(crate) fn roles_of(value: Option<&JsonValue>) -> Res<BTreeMap<String, RoleOverrides>> {
    let roles = match value {
        None => return Ok(BTreeMap::new()),
        Some(JsonValue::Object(roles)) => roles,
        Some(_) => return Err(bad("sandbox.roles must be an object keyed by role name")),
    };
    let mut out = BTreeMap::new();
    for (role, over) in roles {
        let named = &text(role);
        if role != "worker" && role != "reviewer" {
            return Err(bad_with(
                "sandbox.roles names an unknown role",
                "role",
                named,
            ));
        }
        let at = format!("sandbox.roles.{role}");
        let JsonValue::Object(over) = over else {
            return Err(bad_with(&format!("{at} must be an object"), "role", named));
        };
        keys_ok(over, ROLE_KEYS, &at, false)?;
        not_null(over, ROLE_KEYS, &at)?;
        let (memory, cpus, pids_limit) = check_limits(over)?;
        let ms = |key: &str, min: i128, max: i128| {
            let m = format!("{at}.{key} must be an integer from {min} to {max}");
            opt(over, key, |v| {
                int_in::<u64>(v, min, max).ok_or_else(|| bad_with(&m, "role", named))
            })
        };
        let (lo, hi) = (1000, 86_400_000);
        let entry = RoleOverrides {
            memory,
            cpus,
            pids_limit,
            timeout_ms: ms("timeoutMs", 60_000, 3_600_000)?,
            idle_ms: ms("idleMs", lo, hi)?,
            tool_max_ms: ms("toolMaxMs", lo, hi)?,
            total_ms: ms("totalMs", lo, hi)?,
            first_event_ms: ms("firstEventMs", lo, hi)?,
        };
        out.insert(role.clone(), entry);
    }
    Ok(out)
}

pub fn merge_connector_hosts(
    sandbox: &crate::iso_policy::SandboxPolicy,
    explicit_denies: &[String],
    proxy: &crate::egress_rules::ProxyConfigResult,
    connector_hosts: &[String],
) -> Result<crate::egress_rules::ProxyConfigResult, wefton_foundation::core_error::WeftonError> {
    if sandbox.network != NetworkMode::Allowlist {
        return Err(egress_invalid(
            "connector hosts require an allowlist network",
            None,
        ));
    }
    let denies: Vec<String> = explicit_denies
        .iter()
        .map(|d| normalize_allow_domain(d))
        .collect::<Result<_, _>>()?;
    let overlaps = |domain: &str| {
        denies.iter().any(|deny| {
            domain == deny
                || domain.ends_with(&format!(".{deny}"))
                || deny.ends_with(&format!(".{domain}"))
        })
    };
    let mut result = proxy.clone();
    result.config.allow.retain(|domain| !overlaps(domain));
    result.effective.domains.retain(|domain| !overlaps(domain));
    result
        .effective
        .sources
        .retain(|domain, _| !overlaps(domain));
    for host in connector_hosts {
        let host = normalize_allow_domain(host)?;
        if overlaps(&host) {
            continue;
        }
        if !result.config.allow.contains(&host) {
            result.config.allow.push(host.clone());
        }
        if !result.effective.domains.contains(&host) {
            result.effective.domains.push(host.clone());
        }
        let sources = result.effective.sources.entry(host).or_default();
        if !sources.iter().any(|s| s == "connector") {
            sources.push("connector".into());
        }
    }
    result.config.allow.sort();
    result.effective.domains.sort();
    proxy_config_ok(&result.config)?;
    Ok(result)
}
