use crate::error::{fault, Result};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::Entry;
use std::collections::HashMap;

#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretString(String);
impl SecretString {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}
impl std::fmt::Display for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}
impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    #[serde(default = "default_upstream_timeout")]
    pub upstream_timeout_secs: u64,
    #[serde(default = "default_bind_family")]
    pub bind_family: String,

    #[serde(default)]
    pub api_keys: Vec<SecretString>,

    #[serde(default = "default_session_affinity_header")]
    pub session_affinity_header: String,

    #[serde(default = "default_session_affinity_ttl_secs")]
    pub session_affinity_ttl_secs: u64,

    #[serde(default = "default_session_affinity_capacity")]
    pub session_affinity_capacity: usize,

    #[serde(default = "default_response_affinity_ttl_secs")]
    pub response_affinity_ttl_secs: u64,

    #[serde(default = "default_response_affinity_capacity")]
    pub response_affinity_capacity: usize,

    #[serde(default = "default_circuit_failure_threshold")]
    pub circuit_failure_threshold: u32,

    #[serde(default = "default_circuit_base_cooldown_secs")]
    pub circuit_base_cooldown_secs: u64,

    #[serde(default = "default_rate_limit_fallback_secs")]
    pub rate_limit_fallback_secs: u64,

    #[serde(default = "default_shutdown_timeout_secs")]
    pub shutdown_timeout_secs: u64,

    #[serde(default = "default_watch_config")]
    pub watch_config: bool,

    #[serde(default = "default_request_log_capacity")]
    pub request_log_capacity: usize,

    #[serde(default = "default_max_in_flight_requests")]
    pub max_in_flight_requests: usize,

    #[serde(default)]
    pub default_model: Option<String>,

    /// Provider names ("sources") this launch must never select, even as the
    /// last resort. The launcher fills this per launch: a
    /// reviewer launch excludes the author's vendor providers. Unknown names
    /// match nothing and are harmless.
    #[serde(default)]
    pub excluded_sources: Vec<String>,

    /// When false, failover stays within the first candidate's source: other
    /// sources are never contacted and the request fails once that source is
    /// exhausted. True (default) keeps the historical any-source failover.
    #[serde(default = "default_cross_source_failover")]
    pub cross_source_failover: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ApiFormat {
    #[default]
    Openai,

    Anthropic,
}

impl ApiFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            ApiFormat::Openai => "openai",
            ApiFormat::Anthropic => "anthropic",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub name: String,
    pub enabled: bool,
    pub base_url: String,
    pub api_key: SecretString,
    pub models: Vec<String>,

    #[serde(default)]
    pub upstream_timeout_secs: Option<u64>,

    #[serde(default)]
    pub cost_per_mtok: Option<f64>,

    #[serde(default)]
    pub api: ApiFormat,

    #[serde(default)]
    pub circuit_failure_threshold: Option<u32>,

    #[serde(default)]
    pub circuit_base_cooldown_secs: Option<u64>,

    #[serde(default)]
    pub first_byte_timeout_secs: Option<u64>,

    #[serde(default)]
    pub auth_header: Option<String>,

    /// Per-provider compat flags as data: what this upstream accepts.
    /// `None` (or a flag left `None`) keeps the historical behavior.
    #[serde(default)]
    pub compat: Option<CompatConfig>,
}

/// What one upstream accepts, as data rather than code.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompatConfig {
    /// Whether the request field `store` may be sent. `Some(false)`
    /// strips it before the attempt; anything else sends it as-is.
    #[serde(default)]
    pub supports_store: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VirtualModelTarget {
    #[serde(default)]
    pub provider: String,

    #[serde(default)]
    pub model: String,

    #[serde(rename = "virtual", default)]
    pub virtual_ref: Option<String>,

    #[serde(default)]
    pub priority: Option<u32>,

    #[serde(default)]
    pub weight: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PolicyConfig {
    #[default]
    Priority,

    Fastest,

    Cheapest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub providers: Vec<ProviderConfig>,
    pub virtual_models: HashMap<String, Vec<VirtualModelTarget>>,

    #[serde(default)]
    pub policies: HashMap<String, PolicyConfig>,

    #[serde(default)]
    pub aliases: HashMap<String, String>,
}

impl Config {
    /// The first fault of the configuration, with the field it is in and what is wrong there.
    pub fn validate(&self) -> Result<()> {
        let provider_map: HashMap<&str, &ProviderConfig> = self
            .providers
            .iter()
            .map(|p| (p.name.as_str(), p))
            .collect();

        if self.providers.is_empty() {
            return Err(fault("providers", "At least one provider must be defined"));
        }

        // One name must select one destination: two enabled providers
        // sharing a name but serving different base URLs would silently
        // route to the first, so conflicting definitions are rejected
        // before publication. Compatible repeats (same transport serving
        // different models) stay valid.
        {
            let mut bases: HashMap<&str, String> = HashMap::new();
            for p in self.providers.iter().filter(|p| p.enabled) {
                let mut base = p.base_url.clone();
                if !base.ends_with('/') {
                    base.push('/');
                }
                match bases.entry(p.name.as_str()) {
                    Entry::Occupied(found) if *found.get() != base => {
                        return Err(fault(
                            "providers.base_url",
                            format!(
                                "Provider '{}' has conflicting destinations; one provider name \
                             must select one base URL",
                                p.name
                            ),
                        ));
                    }
                    Entry::Vacant(slot) => {
                        slot.insert(base);
                    }
                    _ => {}
                }
            }
        }

        for (vm_name, targets) in &self.virtual_models {
            if targets.is_empty() {
                return Err(fault(
                    "virtual_models",
                    format!("Virtual model '{}' has no targets configured", vm_name),
                ));
            }

            for target in targets {
                if let Some(reference) = &target.virtual_ref {
                    if !target.provider.is_empty() || !target.model.is_empty() {
                        return Err(fault(
                            "virtual_models",
                            format!(
                                "Virtual model '{}' target references virtual model '{}' \
                             and also sets provider/model; use one or the other",
                                vm_name, reference
                            ),
                        ));
                    }
                    if target.weight.is_some() {
                        return Err(fault(
                            "virtual_models.weight",
                            format!(
                                "Virtual model '{}' target references virtual model '{}' \
                             with a weight; weights apply to provider targets, not groups",
                                vm_name, reference
                            ),
                        ));
                    }
                    continue;
                }
                if target.provider.is_empty() || target.model.is_empty() {
                    return Err(fault(
                        "virtual_models",
                        format!(
                            "Virtual model '{}' has a target without provider and model \
                         (or `virtual = \"<name>\"`)",
                            vm_name
                        ),
                    ));
                }
                match provider_map.get(target.provider.as_str()) {
                    Some(_) => {}
                    None => {
                        return Err(fault(
                            "virtual_models",
                            format!(
                                "Virtual model '{}' targets undefined provider '{}'",
                                vm_name, target.provider
                            ),
                        ));
                    }
                }
            }
        }

        self.check_virtual_model_references()?;

        for (alias, target) in &self.aliases {
            if !self.virtual_models.contains_key(target) {
                return Err(fault(
                    "aliases",
                    format!(
                        "Alias '{}' targets undefined virtual model '{}'",
                        alias, target
                    ),
                ));
            }
        }

        if let Some(default) = &self.server.default_model {
            if !self.virtual_models.contains_key(default) {
                return Err(fault(
                    "server.default_model",
                    format!("'{}' is not a defined virtual model", default),
                ));
            }
        }

        if self.server.circuit_failure_threshold == 0 {
            return Err(fault(
                "server.circuit_failure_threshold",
                "must be at least 1",
            ));
        }

        // The limit reaches Tokio's asserting semaphore constructor at
        // startup: reject what it cannot represent instead of panicking,
        // and keep a rejected reload serving the previous config.
        if self.server.max_in_flight_requests > tokio::sync::Semaphore::MAX_PERMITS {
            return Err(fault(
                "server.max_in_flight_requests",
                format!(
                    "{} exceeds the maximum supported concurrency {}",
                    self.server.max_in_flight_requests,
                    tokio::sync::Semaphore::MAX_PERMITS
                ),
            ));
        }

        for p in &self.providers {
            // Only loopback HTTP(S) upstreams are servable: a parseable but
            // unusable scheme (e.g. ftp) must not replace a working route,
            // and the previous route keeps serving after rejection.
            match Url::parse(&p.base_url) {
                Ok(url) if url.scheme() == "http" || url.scheme() == "https" => {}
                _ => {
                    return Err(fault("providers.base_url", format!(
                        "Provider '{}': base_url has an unsupported scheme; only http and https are served",
                        p.name
                    )));
                }
            }
            if p.circuit_failure_threshold == Some(0) {
                return Err(fault(
                    "providers.circuit_failure_threshold",
                    format!(
                        "Provider '{}': circuit_failure_threshold must be at least 1",
                        p.name
                    ),
                ));
            }
            if p.first_byte_timeout_secs == Some(0) {
                return Err(fault(
                    "providers.first_byte_timeout_secs",
                    format!(
                        "Provider '{}': first_byte_timeout_secs must be at least 1",
                        p.name
                    ),
                ));
            }
            if let Some(h) = &p.auth_header {
                if p.api != ApiFormat::Openai {
                    return Err(fault(
                        "providers.auth_header",
                        format!(
                            "Provider '{}': auth_header applies only to api = \"openai\"",
                            p.name
                        ),
                    ));
                }
                if reqwest::header::HeaderName::from_bytes(h.as_bytes()).is_err() {
                    return Err(fault(
                        "providers.auth_header",
                        format!(
                            "Provider '{}': auth_header is not a valid HTTP header name",
                            p.name
                        ),
                    ));
                }
            }
        }

        for (vm_name, targets) in &self.virtual_models {
            for target in targets {
                if target.weight == Some(0) {
                    return Err(fault(
                        "virtual_models.weight",
                        format!(
                            "Virtual model '{}' target for provider '{}' has weight 0; \
                         weights must be at least 1",
                            vm_name, target.provider
                        ),
                    ));
                }
            }
        }

        Ok(())
    }
}

pub const MAX_VIRTUAL_MODEL_DEPTH: usize = 16;

impl Config {
    pub fn check_virtual_model_references(&self) -> Result<()> {
        // Depth is a property of the reference graph, not of traversal
        // order: completed suffixes must not hide the chain above them, so
        // every node's depth is memoized as 1 + the deepest reference
        // Visit every node; shared suffixes and diamonds are
        // measured once from each dependent.
        let mut depths: HashMap<&str, usize> = HashMap::new();
        let mut names: Vec<&str> = self.virtual_models.keys().map(String::as_str).collect();
        names.sort_unstable();
        for name in names {
            let mut stack: Vec<&str> = Vec::new();
            self.virtual_model_depth(name, &mut depths, &mut stack)?;
        }
        Ok(())
    }

    fn virtual_model_depth<'a>(
        &'a self,
        name: &'a str,
        depths: &mut HashMap<&'a str, usize>,
        stack: &mut Vec<&'a str>,
    ) -> Result<usize> {
        if let Some(&depth) = depths.get(name) {
            return Ok(depth);
        }
        if stack.contains(&name) {
            let start = stack.iter().position(|n| *n == name).unwrap_or(0);
            let mut cycle: Vec<&str> = stack[start..].to_vec();
            cycle.push(name);
            return Err(fault(
                "virtual_models",
                format!(
                    "Virtual model references form a cycle: {}",
                    cycle.join(" -> ")
                ),
            ));
        }
        stack.push(name);
        let mut depth = 1usize;
        for target in self.virtual_models.get(name).into_iter().flatten() {
            if let Some(reference) = target.virtual_ref.as_deref() {
                if !self.virtual_models.contains_key(reference) {
                    return Err(fault(
                        "virtual_models",
                        format!(
                            "Virtual model '{}' references undefined virtual model '{}'",
                            name, reference
                        ),
                    ));
                }
                depth = depth.max(1 + self.virtual_model_depth(reference, depths, stack)?);
            }
        }
        stack.pop();
        if depth > MAX_VIRTUAL_MODEL_DEPTH {
            let mut chain: Vec<&str> = stack.clone();
            chain.push(name);
            return Err(fault(
                "virtual_models",
                format!(
                    "Virtual model references nest deeper than {} levels: {}",
                    MAX_VIRTUAL_MODEL_DEPTH,
                    chain.join(" -> ")
                ),
            ));
        }
        depths.insert(name, depth);
        Ok(depth)
    }

    pub fn flatten_virtual_models(&self) -> Result<HashMap<String, Vec<VirtualModelTarget>>> {
        self.check_virtual_model_references()?;
        let mut memo: HashMap<String, Vec<VirtualModelTarget>> = HashMap::new();
        let names: Vec<String> = self.virtual_models.keys().cloned().collect();
        for name in &names {
            self.flatten_one(name, &mut memo);
        }
        Ok(memo)
    }

    fn flatten_one(
        &self,
        name: &str,
        memo: &mut HashMap<String, Vec<VirtualModelTarget>>,
    ) -> Vec<VirtualModelTarget> {
        if let Some(done) = memo.get(name) {
            return done.clone();
        }
        let targets = self.virtual_models.get(name).cloned().unwrap_or_default();
        let has_reference = targets.iter().any(|t| t.virtual_ref.is_some());
        let mut out: Vec<VirtualModelTarget> = Vec::new();
        for target in targets {
            match target.virtual_ref.clone() {
                None => out.push(target),
                Some(reference) => {
                    let mut group = self.flatten_one(&reference, memo);

                    group.sort_by_key(|t| t.priority.unwrap_or(u32::MAX));
                    for mut leaf in group {
                        leaf.priority = target.priority;
                        leaf.weight = None;
                        out.push(leaf);
                    }
                }
            }
        }
        if has_reference {
            out.sort_by_key(|t| t.priority.unwrap_or(u32::MAX));
            let mut seen: std::collections::HashSet<(String, String)> =
                std::collections::HashSet::new();
            out.retain(|t| seen.insert((t.provider.clone(), t.model.clone())));
        }
        memo.insert(name.to_string(), out.clone());
        out
    }
}

fn default_session_affinity_header() -> String {
    "x-session-id".to_string()
}

fn default_session_affinity_ttl_secs() -> u64 {
    900
}

fn default_session_affinity_capacity() -> usize {
    1024
}

fn default_response_affinity_ttl_secs() -> u64 {
    30 * 24 * 3600
}

fn default_response_affinity_capacity() -> usize {
    4096
}

fn default_circuit_failure_threshold() -> u32 {
    3
}

fn default_circuit_base_cooldown_secs() -> u64 {
    60
}

fn default_rate_limit_fallback_secs() -> u64 {
    30
}

fn default_shutdown_timeout_secs() -> u64 {
    30
}

fn default_watch_config() -> bool {
    true
}

fn default_request_log_capacity() -> usize {
    256
}

fn default_max_in_flight_requests() -> usize {
    64
}

fn default_upstream_timeout() -> u64 {
    5
}

fn default_cross_source_failover() -> bool {
    true
}

fn default_bind_family() -> String {
    "ipv4".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_config() -> Config {
        toml::from_str(
            r#"
[server]
host = "127.0.0.1"
port = 8080

[[providers]]
name = "p"
enabled = true
base_url = "http://127.0.0.1:9/v1/"
api_key = "k"
models = ["m"]

[virtual_models]
vm = [{ provider = "p", model = "m" }]
"#,
        )
        .unwrap()
    }

    #[test]
    fn test_validate_rejects_dangling_alias() {
        let mut config = minimal_config();
        config
            .aliases
            .insert("gpt-4o".to_string(), "no-such-vm".to_string());
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("gpt-4o"), "got: {}", err);
        assert!(err.to_string().contains("no-such-vm"), "got: {}", err);
    }

    #[test]
    fn test_validate_rejects_unknown_default_model() {
        let mut config = minimal_config();
        config.server.default_model = Some("no-such-vm".to_string());
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("default_model"), "got: {}", err);
    }

    #[test]
    fn test_validate_rejects_zero_circuit_threshold() {
        let mut config = minimal_config();
        config.server.circuit_failure_threshold = 0;
        let err = config.validate().unwrap_err();
        assert!(
            err.to_string().contains("circuit_failure_threshold"),
            "got: {}",
            err
        );
    }

    #[test]
    fn test_validate_accepts_alias_and_default_model() {
        let mut config = minimal_config();
        config
            .aliases
            .insert("gpt-4o".to_string(), "vm".to_string());
        config.server.default_model = Some("vm".to_string());
        config.validate().unwrap();
    }

    #[test]
    fn test_validate_rejects_zero_weight() {
        let mut config = minimal_config();
        config.virtual_models.get_mut("vm").unwrap()[0].weight = Some(0);
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("weight"), "got: {}", err);
    }

    #[test]
    fn test_validate_accepts_positive_weight() {
        let mut config = minimal_config();
        config.virtual_models.get_mut("vm").unwrap()[0].weight = Some(3);
        config.validate().unwrap();
    }

    #[test]
    fn test_new_server_fields_default_to_current_behaviour() {
        let config = minimal_config();
        let server = config.server;
        assert_eq!(server.shutdown_timeout_secs, 30);
        assert!(server.watch_config);
        assert_eq!(server.circuit_failure_threshold, 3);
        assert_eq!(server.circuit_base_cooldown_secs, 60);
        assert_eq!(server.rate_limit_fallback_secs, 30);
        assert_eq!(server.default_model, None);
        assert!(server.excluded_sources.is_empty());
        assert!(server.cross_source_failover);
    }

    #[test]
    fn test_exclusion_and_cross_source_knobs_parse() {
        let config: Config = toml::from_str(
            r#"
[server]
host = "127.0.0.1"
port = 8080
excluded_sources = ["author-vendor"]
cross_source_failover = false

[[providers]]
name = "p"
enabled = true
base_url = "http://127.0.0.1:9/v1/"
api_key = "k"
models = ["m"]

[virtual_models]
vm = [{ provider = "p", model = "m" }]
"#,
        )
        .unwrap();
        assert_eq!(config.server.excluded_sources, ["author-vendor"]);
        assert!(!config.server.cross_source_failover);
        config.validate().unwrap();
    }

    #[test]
    fn test_provider_api_defaults_to_openai() {
        let config = minimal_config();
        assert_eq!(config.providers[0].api, ApiFormat::Openai);
        config.validate().unwrap();
    }

    #[test]
    fn test_provider_api_anthropic_parses() {
        let config: Config = toml::from_str(
            r#"
[server]
host = "127.0.0.1"
port = 8080

[[providers]]
name = "claude"
enabled = true
base_url = "http://127.0.0.1:9/v1/"
api_key = "k"
models = ["m"]
api = "anthropic"

[virtual_models]
vm = [{ provider = "claude", model = "m" }]
"#,
        )
        .unwrap();
        assert_eq!(config.providers[0].api, ApiFormat::Anthropic);
        assert_eq!(config.providers[0].api.as_str(), "anthropic");
        config.validate().unwrap();
    }

    #[test]
    fn test_provider_api_rejects_unknown_value() {
        let err = toml::from_str::<Config>(
            r#"
[server]
host = "127.0.0.1"
port = 8080

[[providers]]
name = "p"
enabled = true
base_url = "http://127.0.0.1:9/v1/"
api_key = "k"
models = ["m"]
api = "gemini"

[virtual_models]
vm = [{ provider = "p", model = "m" }]
"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("gemini"), "got: {}", err);
    }

    #[test]
    fn test_provider_tuning_parses_and_defaults_to_none() {
        let config = minimal_config();
        let p = &config.providers[0];
        assert_eq!(p.circuit_failure_threshold, None);
        assert_eq!(p.circuit_base_cooldown_secs, None);
        assert_eq!(p.first_byte_timeout_secs, None);

        let tuned: Config = toml::from_str(
            r#"
[server]
host = "127.0.0.1"
port = 8080

[[providers]]
name = "p"
enabled = true
base_url = "http://127.0.0.1:9/v1/"
api_key = "k"
models = ["m"]
circuit_failure_threshold = 1
circuit_base_cooldown_secs = 15
first_byte_timeout_secs = 20

[virtual_models]
vm = [{ provider = "p", model = "m" }]
"#,
        )
        .unwrap();
        let p = &tuned.providers[0];
        assert_eq!(p.circuit_failure_threshold, Some(1));
        assert_eq!(p.circuit_base_cooldown_secs, Some(15));
        assert_eq!(p.first_byte_timeout_secs, Some(20));
        tuned.validate().unwrap();
    }

    #[test]
    fn test_validate_rejects_zero_provider_tuning() {
        let mut config = minimal_config();
        config.providers[0].circuit_failure_threshold = Some(0);
        assert!(config
            .validate()
            .unwrap_err()
            .to_string()
            .contains("circuit_failure_threshold"));

        let mut config = minimal_config();
        config.providers[0].first_byte_timeout_secs = Some(0);
        assert!(config
            .validate()
            .unwrap_err()
            .to_string()
            .contains("first_byte_timeout_secs"));
    }

    #[test]
    fn test_validate_auth_header() {
        let mut config = minimal_config();
        assert_eq!(config.providers[0].auth_header, None);
        config.providers[0].auth_header = Some("X-Api-Key".into());
        config.validate().unwrap();

        config.providers[0].auth_header = Some("bad header".into());
        assert!(config
            .validate()
            .unwrap_err()
            .to_string()
            .contains("not a valid HTTP header name"));

        config.providers[0].auth_header = Some("X-Api-Key".into());
        config.providers[0].api = ApiFormat::Anthropic;
        assert!(config
            .validate()
            .unwrap_err()
            .to_string()
            .contains("only to api"));
    }

    fn nested_config(vms: &[(&str, &str)]) -> Config {
        let mut toml = String::from(
            r#"
[server]
host = "127.0.0.1"
port = 8080
"#,
        );
        for p in ["p1", "p2", "p3", "p4"] {
            toml.push_str(&format!(
                "\n[[providers]]\nname = \"{p}\"\nenabled = true\nbase_url = \"http://127.0.0.1:9/v1/\"\napi_key = \"k\"\nmodels = [\"m\"]\n"
            ));
        }
        toml.push_str("\n[virtual_models]\n");
        for (name, body) in vms {
            toml.push_str(&format!("{name} = [{body}]\n"));
        }
        toml::from_str(&toml).unwrap()
    }

    fn leaf(p: &str) -> String {
        format!("{{ provider = \"{p}\", model = \"m\" }}")
    }
    fn refer(v: &str) -> String {
        format!("{{ virtual = \"{v}\" }}")
    }
    fn flat_names(config: &Config, vm: &str) -> Vec<String> {
        config.flatten_virtual_models().unwrap()[vm]
            .iter()
            .map(|t| t.provider.clone())
            .collect()
    }

    #[test]
    fn test_nested_rejects_self_reference() {
        let c = nested_config(&[("a", &refer("a"))]);
        let err = c.validate().unwrap_err().to_string();
        assert!(err.contains("a -> a"), "got: {err}");
    }

    #[test]
    fn test_nested_rejects_two_cycle_naming_the_path() {
        let c = nested_config(&[("a", &refer("b")), ("b", &refer("a"))]);
        let err = c.validate().unwrap_err().to_string();
        assert!(err.contains("a -> b -> a"), "got: {err}");
    }

    #[test]
    fn test_nested_rejects_long_cycle_naming_the_full_path() {
        let c = nested_config(&[("a", &refer("b")), ("b", &refer("c")), ("c", &refer("a"))]);
        let err = c.validate().unwrap_err().to_string();
        assert!(err.contains("a -> b -> c -> a"), "got: {err}");
    }

    #[test]
    fn test_nested_cycle_path_excludes_the_entry_chain() {
        let c = nested_config(&[
            ("root", &refer("a")),
            ("a", &refer("b")),
            ("b", &format!("{}, {}", leaf("p1"), refer("a"))),
        ]);
        let err = c.validate().unwrap_err().to_string();
        assert!(err.contains("a -> b -> a"), "got: {err}");
        assert!(!err.contains("root"), "got: {err}");
    }

    #[test]
    fn test_nested_accepts_diamond() {
        let c = nested_config(&[
            ("a", &format!("{}, {}", refer("b"), refer("c"))),
            ("b", &refer("d")),
            ("c", &refer("d")),
            ("d", &leaf("p1")),
        ]);
        c.validate().unwrap();

        assert_eq!(flat_names(&c, "a"), ["p1"]);
    }

    #[test]
    fn test_nested_rejects_undefined_reference() {
        let c = nested_config(&[("a", &refer("ghost"))]);
        let err = c.validate().unwrap_err().to_string();
        assert!(
            err.contains("undefined virtual model 'ghost'"),
            "got: {err}"
        );
    }

    #[test]
    fn test_nested_rejects_excess_depth_without_overflow() {
        let n = MAX_VIRTUAL_MODEL_DEPTH + 5;
        let mut vms: Vec<(String, String)> = (0..n)
            .map(|i| (format!("v{i}"), refer(&format!("v{}", i + 1))))
            .collect();
        vms.push((format!("v{n}"), leaf("p1")));
        let refs: Vec<(&str, &str)> = vms.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let err = nested_config(&refs).validate().unwrap_err().to_string();
        assert!(err.contains("nest deeper than"), "got: {err}");

        let n = MAX_VIRTUAL_MODEL_DEPTH - 1;
        let mut vms: Vec<(String, String)> = (0..n)
            .map(|i| (format!("v{i}"), refer(&format!("v{}", i + 1))))
            .collect();
        vms.push((format!("v{n}"), leaf("p1")));
        let refs: Vec<(&str, &str)> = vms.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        nested_config(&refs).validate().unwrap();
    }

    #[test]
    fn test_flatten_is_cycle_safe_without_validate() {
        let c = nested_config(&[("a", &refer("b")), ("b", &refer("a"))]);

        assert!(c.flatten_virtual_models().is_err());
    }

    #[test]
    fn test_flatten_preserves_group_order_and_dedups() {
        let c = nested_config(&[
            (
                "general",
                &format!("{}, {}, {}", refer("gemma"), refer("granite"), leaf("p4")),
            ),
            ("gemma", &format!("{}, {}", leaf("p1"), leaf("p2"))),
            ("granite", &format!("{}, {}", leaf("p3"), leaf("p2"))),
        ]);
        c.validate().unwrap();
        assert_eq!(flat_names(&c, "general"), ["p1", "p2", "p3", "p4"]);

        assert_eq!(flat_names(&c, "gemma"), ["p1", "p2"]);
    }

    #[test]
    fn test_flatten_applies_reference_priority_to_whole_group() {
        let c = nested_config(&[
            (
                "x",
                &format!(
                    "{}, {}",
                    "{ virtual = \"late\", priority = 2 }", "{ virtual = \"early\", priority = 1 }"
                ),
            ),
            ("late", &format!("{}, {}", leaf("p1"), leaf("p2"))),
            ("early", &format!("{}, {}", leaf("p3"), leaf("p4"))),
        ]);
        c.validate().unwrap();
        assert_eq!(flat_names(&c, "x"), ["p3", "p4", "p1", "p2"]);
    }

    #[test]
    fn test_nested_rejects_weight_on_reference_and_mixed_target() {
        let c = nested_config(&[("a", "{ virtual = \"b\", weight = 2 }"), ("b", &leaf("p1"))]);
        assert!(c.validate().unwrap_err().to_string().contains("weight"));
        let c = nested_config(&[
            ("a", "{ virtual = \"b\", provider = \"p1\", model = \"m\" }"),
            ("b", &leaf("p1")),
        ]);
        assert!(c
            .validate()
            .unwrap_err()
            .to_string()
            .contains("use one or the other"));
        let c = nested_config(&[("a", "{ priority = 1 }")]);
        assert!(c.validate().is_err());
    }

    #[test]
    fn test_flat_configs_flatten_to_themselves() {
        let c = nested_config(&[("a", &format!("{}, {}", leaf("p2"), leaf("p1")))]);
        assert_eq!(flat_names(&c, "a"), ["p2", "p1"]);
    }
}
